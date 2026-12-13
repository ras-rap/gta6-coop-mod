//! Crash log: a *vectored exception handler* writes into `coop_core.log` the exception code,
//! the module + offset where it happened and the last Co-op step in execution
//! (on the main thread and on the script thread). It handles nothing: it only records and moves on.

use std::ffi::c_void;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicPtr, AtomicU32, AtomicUsize, Ordering};

#[repr(C)]
struct ExceptionRecord {
    code: u32,
    flags: u32,
    record: *mut ExceptionRecord,
    address: *mut c_void,
    n_params: u32,
    info: [usize; 15],
}

#[repr(C)]
struct ExceptionPointers {
    record: *mut ExceptionRecord,
    context: *mut c_void,
}

type Handler = unsafe extern "system" fn(*mut ExceptionPointers) -> i32;

unsafe extern "system" {
    fn AddVectoredExceptionHandler(first: u32, handler: Handler) -> *mut c_void;
    fn RemoveVectoredExceptionHandler(handle: *mut c_void) -> u32;
    fn GetModuleHandleExW(flags: u32, addr: *const c_void, module: *mut *mut c_void) -> i32;
    fn GetModuleFileNameW(module: *mut c_void, buf: *mut u16, len: u32) -> u32;
    fn GetCurrentThreadId() -> u32;
}

const FROM_ADDRESS: u32 = 0x4;
const UNCHANGED_REFCOUNT: u32 = 0x2;
const CONTINUE_SEARCH: i32 = 0;
const MAX_LINES: u32 = 6;

static LOG_PATH: OnceLock<PathBuf> = OnceLock::new();
static HANDLE: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static COUNT: AtomicU32 = AtomicU32::new(0);
static MAIN_P: AtomicPtr<u8> = AtomicPtr::new(std::ptr::null_mut());
static MAIN_L: AtomicUsize = AtomicUsize::new(0);
static SCRIPT_P: AtomicPtr<u8> = AtomicPtr::new(std::ptr::null_mut());
static SCRIPT_L: AtomicUsize = AtomicUsize::new(0);

/// Current step of the Co-op main thread (session).
pub fn crumb(step: &'static str) {
    MAIN_L.store(step.len(), Ordering::Relaxed);
    MAIN_P.store(step.as_ptr().cast_mut(), Ordering::Release);
}

/// Current step of the script thread (natives and puppets).
pub fn crumb_script(step: &'static str) {
    SCRIPT_L.store(step.len(), Ordering::Relaxed);
    SCRIPT_P.store(step.as_ptr().cast_mut(), Ordering::Release);
}

fn read_crumb(p: &AtomicPtr<u8>, l: &AtomicUsize) -> &'static str {
    let ptr = p.load(Ordering::Acquire);
    if ptr.is_null() {
        return "-";
    }
    // SAFETY: only receives `&'static str` (pointer and length of the same literal; a race
    // between the two stores at most truncates the name, which is ASCII).
    let bytes = unsafe { std::slice::from_raw_parts(ptr, l.load(Ordering::Relaxed)) };
    std::str::from_utf8(bytes).unwrap_or("?")
}

fn is_fatal(code: u32) -> bool {
    matches!(
        code,
        0xC000_0005 // acesso invalido a memoria
            | 0xC000_001D // instrucao ilegal
            | 0xC000_0094 // divisao por zero
            | 0xC000_00FD // estouro de pilha
            | 0xC000_0409 // falha de seguranca da pilha
            | 0xC000_041D // excecao num callback
    )
}

fn module_of(addr: usize) -> (String, usize) {
    let mut module: *mut c_void = std::ptr::null_mut();
    // SAFETY: queries the module that owns the address without touching the reference count.
    unsafe {
        if GetModuleHandleExW(
            FROM_ADDRESS | UNCHANGED_REFCOUNT,
            addr as *const c_void,
            &mut module,
        ) == 0
            || module.is_null()
        {
            return ("?".into(), addr);
        }
        let mut buf = [0u16; 260];
        let n = GetModuleFileNameW(module, buf.as_mut_ptr(), buf.len() as u32) as usize;
        let full = String::from_utf16_lossy(&buf[..n.min(buf.len())]);
        let name = full.rsplit(['\\', '/']).next().unwrap_or(&full).to_string();
        (name, addr.wrapping_sub(module as usize))
    }
}

unsafe extern "system" fn on_exception(ep: *mut ExceptionPointers) -> i32 {
    // SAFETY: pointers handed to the handler by Windows.
    let Some(rec) = (unsafe { ep.as_ref().and_then(|e| e.record.as_ref()) }) else {
        return CONTINUE_SEARCH;
    };
    if !is_fatal(rec.code) || COUNT.fetch_add(1, Ordering::Relaxed) >= MAX_LINES {
        return CONTINUE_SEARCH;
    }
    let Some(path) = LOG_PATH.get() else {
        return CONTINUE_SEARCH;
    };
    let (module, off) = module_of(rec.address as usize);
    let access = if rec.code == 0xC000_0005 && rec.n_params >= 2 {
        let kind = match rec.info[0] {
            0 => "lendo",
            1 => "gravando",
            _ => "executando",
        };
        format!(" ({kind} 0x{:x})", rec.info[1])
    } else {
        String::new()
    };
    // SAFETY: no side effects.
    let tid = unsafe { GetCurrentThreadId() };
    let line = format!(
        "[coop-core] [CRASH?] excecao 0x{:08X} em {module}+0x{off:x}{access} thread={tid} \
         etapa='{}' script='{}'",
        rec.code,
        read_crumb(&MAIN_P, &MAIN_L),
        read_crumb(&SCRIPT_P, &SCRIPT_L),
    );
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "{line}");
    }
    CONTINUE_SEARCH
}

pub fn install(stuff_dir: &Path) -> bool {
    let _ = LOG_PATH.set(stuff_dir.join("coop_core.log"));
    if !HANDLE.load(Ordering::Acquire).is_null() {
        return true;
    }
    // SAFETY: registers the handler; removed in `uninstall` before the DLL leaves memory.
    let h = unsafe { AddVectoredExceptionHandler(1, on_exception) };
    HANDLE.store(h, Ordering::Release);
    !h.is_null()
}

pub fn uninstall() {
    let h = HANDLE.swap(std::ptr::null_mut(), Ordering::AcqRel);
    if !h.is_null() {
        // SAFETY: handle returned by `AddVectoredExceptionHandler`.
        unsafe {
            RemoveVectoredExceptionHandler(h);
        }
    }
}
