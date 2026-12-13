//! Transparent `dxgi.dll` proxy with chain-loading + `game_base` detector
//! (`game_scarlett_master.exe` 1.0.2.1) + `E8` hook on `main_tick` + live hot reload
//! of `coopStuff\coop_core.dll` (F6 key).
//!
//! Designed for ZERO conflict with Streamline (DLSS FG), Reflex, Menyoo-DX12,
//! OptiScaler and ReShade: forwards the 20 exports of `dxgi.dll` through pure
//! x64 tail-jumps without touching the DXGI/SwapChain vtables.

mod dxgi_chain;
mod game_hook;
mod loader;

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};

const DLL_PROCESS_ATTACH: u32 = 1;
const DLL_PROCESS_DETACH: u32 = 0;

static STARTED: AtomicBool = AtomicBool::new(false);

unsafe extern "system" {
    fn DisableThreadLibraryCalls(hlibmodule: *mut c_void) -> i32;
}

/// Marker used by installers to recognise our proxy DLL.
#[unsafe(no_mangle)]
pub static COOP_DXGI_PROXY_MARKER: [u8; 24] = *b"GTA6CoopDXGIProxyV1_000\0";

/// Win32 entry point of the proxy DLL.
///
/// # Safety
/// Called by the Windows loader with a valid `hinst`.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn DllMain(
    hinst: *mut c_void,
    reason: u32,
    _reserved: *mut c_void,
) -> i32 {
    match reason {
        DLL_PROCESS_ATTACH => {
            // SAFETY: hinst is the valid HMODULE handed over by the Windows loader.
            unsafe {
                DisableThreadLibraryCalls(hinst);
            }
            if !STARTED.swap(true, Ordering::SeqCst) {
                loader::spawn_loader_thread(hinst as usize);
            }
        }
        DLL_PROCESS_DETACH => {
            loader::shutdown();
        }
        _ => {}
    }
    1
}
