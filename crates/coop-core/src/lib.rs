//! C-ABI entry point of `coop_core.dll` v1.4.10 (hot reloadable through `dxgi.dll`).

mod config;
mod crash_log;
mod engine;
mod explosion_hook;
mod heist;
mod input;
mod net;
mod overlay;
mod rvas;
mod script_bridge;
mod session;
mod sky_cam;

use crate::config::{CoopConfig, log_core};
use crate::rvas::Rvas;
use crate::session::CoopSession;
use std::path::PathBuf;
use std::sync::Mutex;

static SESSION: Mutex<Option<CoopSession>> = Mutex::new(None);

/// Initializes the Co-op core with the game memory base and the `coopStuff` directory.
///
/// # Safety
/// `stuff_dir_utf8` must point to `stuff_dir_len` valid, readable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn coop_core_init(
    game_base: usize,
    stuff_dir_utf8: *const u8,
    stuff_dir_len: usize,
) -> i32 {
    if game_base == 0 || stuff_dir_utf8.is_null() || stuff_dir_len == 0 {
        return -1;
    }
    // SAFETY: valid UTF-8 slice handed over by `coop-proxy`.
    let dir_bytes = unsafe { std::slice::from_raw_parts(stuff_dir_utf8, stuff_dir_len) };
    let stuff_dir = PathBuf::from(String::from_utf8_lossy(dir_bytes).into_owned());
    let cfg = CoopConfig::load(&stuff_dir);
    let rvas = Rvas::load_with_overrides(&stuff_dir);

    let crash_ok = crash_log::install(&stuff_dir);
    input::install_hooks();
    let script_ok = script_bridge::install(game_base);
    let sky_ok = sky_cam::install(game_base);
    let expl_ok = explosion_hook::install(game_base);
    log_core(
        &stuff_dir,
        &format!(
            "coop_core v1.4.10 inicializado (game_base={game_base:#x}, script_bridge={script_ok}, sky_cam={sky_ok}, explosion_hook={expl_ok}, crash_log={crash_ok}, anti_slowmo={}, sync_npcs={}, revive={})",
            cfg.anti_slowmo, cfg.sync_npcs, cfg.revive_enabled
        ),
    );

    let sess = CoopSession::new(game_base, cfg, rvas);
    let mut guard = SESSION.lock().unwrap_or_else(|e| e.into_inner());
    *guard = Some(sess);
    0
}

#[unsafe(no_mangle)]
pub extern "C" fn coop_core_tick(_game_base: usize) {
    let Ok(mut guard) = SESSION.try_lock() else {
        return;
    };
    if let Some(sess) = guard.as_mut() {
        sess.tick();
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn coop_core_shutdown() {
    explosion_hook::uninstall();
    input::uninstall_hooks();
    sky_cam::uninstall();
    script_bridge::uninstall();
    let mut guard = SESSION.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(sess) = guard.take() {
        sess.shutdown();
    }
    drop(guard);
    // Last of all: the handler points into the code of this DLL, which leaves memory on reload.
    crash_log::uninstall();
}
