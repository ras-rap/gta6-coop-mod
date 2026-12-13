//! Bootstrap and hot reload thread for `coopStuff\coop_core.dll`.
//!
//! - Copies `coop_core.dll` to `.coop_core_live_<gen>.dll` before `LoadLibraryW`
//!   so the original file on disk is never locked (allows rebuilding with the game open).
//! - Pressing `F6` reloads `coop_core.dll` live without closing GTA VI.

use crate::game_hook::{self, CoreTickFn};
use std::ffi::c_void;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

const VK_INSERT: i32 = 0x2D;

unsafe extern "system" {
    fn LoadLibraryW(lp_lib_file_name: *const u16) -> *mut c_void;
    fn FreeLibrary(h_lib_module: *mut c_void) -> i32;
    fn GetProcAddress(hmodule: *mut c_void, lp_proc_name: *const u8) -> *const c_void;
    fn GetModuleFileNameW(hmodule: *mut c_void, lp_filename: *mut u16, n_size: u32) -> u32;
}

#[link(name = "user32")]
unsafe extern "system" {
    fn GetAsyncKeyState(vkey: i32) -> i16;
}

type CoreInitFn = extern "C" fn(game_base: usize, stuff_dir_utf8: *const u8, stuff_dir_len: usize) -> i32;
type CoreShutdownFn = extern "C" fn();

static STOP: AtomicBool = AtomicBool::new(false);

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn module_dir(hinst: usize) -> PathBuf {
    let mut buf = [0u16; 1024];
    // SAFETY: hinst is the HMODULE handed over in DllMain.
    let len = unsafe { GetModuleFileNameW(hinst as *mut c_void, buf.as_mut_ptr(), buf.len() as u32) } as usize;
    if len > 0 && len < buf.len() {
        let p = PathBuf::from(String::from_utf16_lossy(&buf[..len]));
        if let Some(parent) = p.parent() {
            return parent.to_path_buf();
        }
    }
    PathBuf::from(".")
}

fn log_line(stuff_dir: &Path, msg: &str) {
    let _ = fs::create_dir_all(stuff_dir);
    if let Ok(mut f) = OpenOptions::new()
        .create(true)
        .append(true)
        .open(stuff_dir.join("coop_proxy.log"))
    {
        let _ = writeln!(f, "[coop-proxy] {msg}");
    }
}

struct LoadedCore {
    hmod: *mut c_void,
    shutdown: Option<CoreShutdownFn>,
    live_copy: PathBuf,
}

impl LoadedCore {
    fn load(stuff_dir: &Path, game_base: usize, rev: u32) -> Result<Self, String> {
        let src = stuff_dir.join("coop_core.dll");
        if !src.is_file() {
            return Err(format!("not found: {}", src.display()));
        }
        let live_copy = stuff_dir.join(format!(".coop_core_live_{rev}.dll"));
        fs::copy(&src, &live_copy).map_err(|e| format!("failed to copy core: {e}"))?;

        let wide = to_wide(&live_copy.to_string_lossy());
        // SAFETY: nul-terminated UTF-16 path to the freshly copied DLL.
        let hmod = unsafe { LoadLibraryW(wide.as_ptr()) };
        if hmod.is_null() {
            return Err(format!("LoadLibraryW failed on {}", live_copy.display()));
        }

        // SAFETY: valid hmod; resolves the 3 C-ABI exports of coop_core.dll.
        let (init_ptr, tick_ptr, shut_ptr) = unsafe {
            (
                GetProcAddress(hmod, c"coop_core_init".as_ptr().cast()),
                GetProcAddress(hmod, c"coop_core_tick".as_ptr().cast()),
                GetProcAddress(hmod, c"coop_core_shutdown".as_ptr().cast()),
            )
        };
        if init_ptr.is_null() || tick_ptr.is_null() {
            // SAFETY: releases the invalid module.
            unsafe { FreeLibrary(hmod); }
            return Err("coop_core.dll does not export coop_core_init/coop_core_tick".to_string());
        }

        // SAFETY: C-ABI signatures matching the exports of `crates/coop-core`.
        let init_fn: CoreInitFn = unsafe { std::mem::transmute::<*const c_void, CoreInitFn>(init_ptr) };
        let tick_fn: CoreTickFn = unsafe { std::mem::transmute::<*const c_void, CoreTickFn>(tick_ptr) };
        let shutdown_fn: Option<CoreShutdownFn> = if shut_ptr.is_null() {
            None
        } else {
            Some(unsafe { std::mem::transmute::<*const c_void, CoreShutdownFn>(shut_ptr) })
        };

        let dir_str = stuff_dir.to_string_lossy();
        let rc = init_fn(game_base, dir_str.as_ptr(), dir_str.len());
        if rc != 0 {
            // SAFETY: shuts down the module whose init returned an error.
            unsafe { FreeLibrary(hmod); }
            return Err(format!("coop_core_init returned error {rc}"));
        }

        game_hook::set_core_tick_callback(Some(tick_fn));
        Ok(Self {
            hmod,
            shutdown: shutdown_fn,
            live_copy,
        })
    }

    fn unload(self) {
        game_hook::set_core_tick_callback(None);
        // Brief pause to make sure the main thread left coop_core_tick.
        std::thread::sleep(Duration::from_millis(60));
        if let Some(s) = self.shutdown {
            s();
        }
        // SAFETY: no thread uses DLL code any more after clearing the callback + 60 ms.
        unsafe {
            FreeLibrary(self.hmod);
        }
        let _ = fs::remove_file(&self.live_copy);
    }
}

pub fn spawn_loader_thread(hinst: usize) {
    let _ = std::thread::Builder::new()
        .name("coop-proxy-loader".into())
        .spawn(move || run_loader(hinst));
}

pub fn shutdown() {
    STOP.store(true, Ordering::SeqCst);
    game_hook::set_core_tick_callback(None);
}

fn cleanup_stale_copies(stuff_dir: &Path) {
    if let Ok(rd) = fs::read_dir(stuff_dir) {
        for entry in rd.flatten() {
            if let Some(name) = entry.file_name().to_str()
                && name.starts_with(".coop_core_live_")
                && name.ends_with(".dll")
            {
                let _ = fs::remove_file(entry.path());
            }
        }
    }
}

fn run_loader(hinst: usize) {
    let base_dir = module_dir(hinst);
    let stuff_dir = base_dir.join("coopStuff");
    cleanup_stale_copies(&stuff_dir);
    log_line(&stuff_dir, "GTA6 Co-op dxgi.dll proxy started; waiting for game_scarlett_master.exe 1.0.2.1...");

    let mut game_base = None;
    for _ in 0..600 {
        if STOP.load(Ordering::Relaxed) {
            return;
        }
        if let Some(b) = game_hook::find_game_base() {
            game_base = Some(b);
            break;
        }
        std::thread::sleep(Duration::from_millis(250));
    }

    let Some(game_base) = game_base else {
        log_line(&stuff_dir, "Timeout waiting for game_scarlett_master.exe in memory.");
        return;
    };
    log_line(&stuff_dir, &format!("game_base detectado em {game_base:#x}"));

    match game_hook::install_main_tick_hook(game_base) {
        Ok(prev) => log_line(&stuff_dir, &format!("hook main_tick instalado (prev={prev:#x})")),
        Err(e) => {
            log_line(&stuff_dir, &format!("ERROR installing main_tick hook: {e}"));
            return;
        }
    }

    let mut rev = 1u32;
    let mut active = match LoadedCore::load(&stuff_dir, game_base, rev) {
        Ok(c) => {
            log_line(&stuff_dir, "coop_core.dll loaded successfully (Insert = Hot-Reload).");
            Some(c)
        }
        Err(e) => {
            log_line(&stuff_dir, &format!("Aviso ao carregar coop_core.dll: {e}"));
            None
        }
    };

    let core_src = stuff_dir.join("coop_core.dll");
    let mut last_mtime = fs::metadata(&core_src).and_then(|m| m.modified()).ok();
    let mut ins_was_down = false;
    while !STOP.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(200));
        // SAFETY: Win32 key state read.
        let down = unsafe { (GetAsyncKeyState(VK_INSERT) as u16 & 0x8000) != 0 };
        let cur_mtime = fs::metadata(&core_src).and_then(|m| m.modified()).ok();
        let file_changed = cur_mtime.is_some() && cur_mtime != last_mtime;
        if (down && !ins_was_down) || file_changed {
            last_mtime = cur_mtime;
            if file_changed {
                // Brief wait to make sure the copy to disk finished
                std::thread::sleep(Duration::from_millis(150));
                log_line(&stuff_dir, "coop_core.dll updated on disk: running Auto-Reload...");
            } else {
                log_line(&stuff_dir, "Insert pressionado: executando Hot-Reload de coop_core.dll...");
            }
            if let Some(old) = active.take() {
                old.unload();
            }
            rev = rev.wrapping_add(1);
            match LoadedCore::load(&stuff_dir, game_base, rev) {
                Ok(c) => {
                    log_line(&stuff_dir, &format!("Hot-Reload rev={rev} done!"));
                    active = Some(c);
                }
                Err(e) => log_line(&stuff_dir, &format!("Hot-Reload failed: {e}")),
            }
        }
        ins_was_down = down;
    }

    if let Some(old) = active.take() {
        old.unload();
    }
}
