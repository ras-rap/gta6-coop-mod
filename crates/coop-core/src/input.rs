//! Unified, safe controller reading (Xbox / PlayStation through XInput) + Win32 keyboard,
//! with transparent game input blocking through the `larp.exe` IAT while the `F5` menu is open
//! (the character does not open the phone, does not jump, does not shoot and does not walk while you browse the menu!).

use std::ffi::{CStr, c_char, c_void};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

pub const XINPUT_GAMEPAD_DPAD_UP: u16 = 0x0001;
pub const XINPUT_GAMEPAD_DPAD_DOWN: u16 = 0x0002;
pub const XINPUT_GAMEPAD_DPAD_LEFT: u16 = 0x0004;
pub const XINPUT_GAMEPAD_DPAD_RIGHT: u16 = 0x0008;
pub const XINPUT_GAMEPAD_START: u16 = 0x0010;
pub const XINPUT_GAMEPAD_BACK: u16 = 0x0020;
pub const XINPUT_GAMEPAD_LEFT_THUMB: u16 = 0x0040;
pub const XINPUT_GAMEPAD_RIGHT_THUMB: u16 = 0x0080;
pub const XINPUT_GAMEPAD_LEFT_SHOULDER: u16 = 0x0100;
pub const XINPUT_GAMEPAD_RIGHT_SHOULDER: u16 = 0x0200;
pub const XINPUT_GAMEPAD_A: u16 = 0x1000;
pub const XINPUT_GAMEPAD_B: u16 = 0x2000;
pub const XINPUT_GAMEPAD_X: u16 = 0x4000;
pub const XINPUT_GAMEPAD_Y: u16 = 0x8000;

const STICK_DEADZONE: i16 = 16_000;
const REPEAT_INITIAL: Duration = Duration::from_millis(320);
const REPEAT_STEP: Duration = Duration::from_millis(115);
const PAGE_READWRITE: u32 = 0x04;

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct XInputGamepad {
    pub buttons: u16,
    pub left_trigger: u8,
    pub right_trigger: u8,
    pub thumb_lx: i16,
    pub thumb_ly: i16,
    pub thumb_rx: i16,
    pub thumb_ry: i16,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct XInputState {
    packet_number: u32,
    gamepad: XInputGamepad,
}

type XInputGetStateFn = unsafe extern "system" fn(u32, *mut XInputState) -> u32;
type GetAsyncKeyStateFn = unsafe extern "system" fn(i32) -> i16;

unsafe extern "system" {
    fn LoadLibraryA(name: *const c_char) -> *mut c_void;
    fn GetProcAddress(module: *mut c_void, name: *const c_char) -> *mut c_void;
    fn GetModuleHandleW(name: *const u16) -> *mut c_void;
    fn VirtualProtect(addr: *mut c_void, size: usize, new_prot: u32, old_prot: *mut u32) -> i32;
}

static XINPUT_FN: OnceLock<Option<XInputGetStateFn>> = OnceLock::new();
static MENU_BLOCK_INPUT: AtomicBool = AtomicBool::new(false);

// Original `larp.exe` IAT slots for a clean restore in `uninstall_hooks()` (hot reload)
static IAT_XINPUT_SLOT: AtomicUsize = AtomicUsize::new(0);
static ORIG_XINPUT_FN: AtomicUsize = AtomicUsize::new(0);
static IAT_KEY_SLOT: AtomicUsize = AtomicUsize::new(0);
static ORIG_KEY_FN: AtomicUsize = AtomicUsize::new(0);

/// Turns character control blocking on or off (enabled while the `F5` menu is open).
pub fn set_menu_blocking_input(block: bool) {
    MENU_BLOCK_INPUT.store(block, Ordering::Release);
}

fn xinput_get_state() -> Option<XInputGetStateFn> {
    let orig = ORIG_XINPUT_FN.load(Ordering::Acquire);
    if orig != 0 {
        // SAFETY: real pointer saved from the `larp.exe` IAT.
        return Some(unsafe { std::mem::transmute::<usize, XInputGetStateFn>(orig) });
    }
    *XINPUT_FN.get_or_init(|| {
        const DLLS: [&CStr; 3] = [c"xinput1_4.dll", c"xinput9_1_0.dll", c"xinput1_3.dll"];
        for dll in DLLS {
            // SAFETY: loads a standard Windows system DLL for read-only gamepad reads.
            unsafe {
                let h = LoadLibraryA(dll.as_ptr());
                if h.is_null() {
                    continue;
                }
                let proc_ptr = GetProcAddress(h, c"XInputGetState".as_ptr());
                if !proc_ptr.is_null() {
                    return Some(std::mem::transmute::<*mut c_void, XInputGetStateFn>(
                        proc_ptr,
                    ));
                }
            }
        }
        None
    })
}

unsafe extern "system" fn hooked_xinput_get_state(slot: u32, out: *mut XInputState) -> u32 {
    let orig = ORIG_XINPUT_FN.load(Ordering::Acquire);
    if orig == 0 || out.is_null() {
        return 1167; // ERROR_DEVICE_NOT_CONNECTED
    }
    // SAFETY: forwards to the real `XInputGetState` function.
    let real: XInputGetStateFn = unsafe { std::mem::transmute(orig) };
    let res = unsafe { real(slot, out) };
    if res == 0 && MENU_BLOCK_INPUT.load(Ordering::Acquire) {
        // Keeps the controller "connected" but zeroes every button/analog value for the game!
        // SAFETY: `out` is valid and is filled by the real call above.
        unsafe {
            (*out).gamepad = XInputGamepad::default();
        }
    }
    res
}

unsafe extern "system" fn hooked_get_async_key_state(vkey: i32) -> i16 {
    if MENU_BLOCK_INPUT.load(Ordering::Acquire) {
        let block_key = matches!(
            vkey,
            0x08 // Backspace
                | 0x0D // Enter
                | 0x20 // Space
                | 0x25
                ..=0x28 // Setas
                | 0x41 | 0x44 | 0x45 | 0x46 | 0x53 | 0x57 // A, D, E, F, S, W
                | 0x74 // F5
        );
        if block_key {
            return 0;
        }
    }
    let orig = ORIG_KEY_FN.load(Ordering::Acquire);
    if orig == 0 {
        return 0;
    }
    // SAFETY: forwards to the original `user32!GetAsyncKeyState`.
    let real: GetAsyncKeyStateFn = unsafe { std::mem::transmute(orig) };
    unsafe { real(vkey) }
}

// ---------------------------------------------------------------------------------------------
// PlayStation controller (DualSense / DualShock 4) read by `larp.exe` itself over HID:
// `ReadFile(h, buf, len, NULL, &ov)` + `GetOverlappedResultEx(h, &ov, &n, 500, 0)` (the only ReadFile
// in the exe, at 0x685255). The hooks translate the report for the menu and, with the menu open,
// hand the game a resting controller.
// ---------------------------------------------------------------------------------------------

type ReadFileFn =
    unsafe extern "system" fn(*mut c_void, *mut u8, u32, *mut u32, *mut c_void) -> i32;
type GetOverlappedResultExFn =
    unsafe extern "system" fn(*mut c_void, *mut c_void, *mut u32, u32, i32) -> i32;
type HidDGetAttributesFn = unsafe extern "system" fn(*mut c_void, *mut HiddAttributes) -> u8;

#[repr(C)]
#[derive(Default)]
struct HiddAttributes {
    size: u32,
    vendor_id: u16,
    product_id: u16,
    version: u16,
}

const SONY_VID: u16 = 0x054C;
const PS_FRESH: Duration = Duration::from_millis(300);

static ORIG_READFILE_FN: AtomicUsize = AtomicUsize::new(0);
static ORIG_GORE_FN: AtomicUsize = AtomicUsize::new(0);
static EXTRA_IAT_SLOTS: Mutex<Vec<(usize, usize)>> = Mutex::new(Vec::new());
static HOOKS_IN_FLIGHT: AtomicUsize = AtomicUsize::new(0);

#[derive(Clone, Copy)]
struct PendingRead {
    ov: usize,
    buf: usize,
    len: usize,
    handle: usize,
}

static PENDING_READS: Mutex<Vec<PendingRead>> = Mutex::new(Vec::new());
/// `(handle, product_id)`; `product_id == 0` = not Sony.
static PAD_KINDS: Mutex<Vec<(usize, u16)>> = Mutex::new(Vec::new());
static PS_STATE: Mutex<Option<(Instant, XInputGamepad)>> = Mutex::new(None);

#[derive(Clone, Copy, PartialEq, Eq)]
enum PsLayout {
    /// DualSense: USB `0x01` (data at +1) and Bluetooth `0x31` (data at +2).
    DualSense(usize),
    /// DualShock 4 USB/BT `0x11` and the simple `0x01` report of the DualSense over Bluetooth.
    Ds4(usize),
}

fn hid_get_attributes() -> Option<HidDGetAttributesFn> {
    static F: OnceLock<Option<HidDGetAttributesFn>> = OnceLock::new();
    *F.get_or_init(|| {
        // SAFETY: hid.dll is a system DLL already loaded by `larp.exe`.
        unsafe {
            let h = LoadLibraryA(c"hid.dll".as_ptr());
            if h.is_null() {
                return None;
            }
            let p = GetProcAddress(h, c"HidD_GetAttributes".as_ptr());
            (!p.is_null()).then(|| std::mem::transmute::<*mut c_void, HidDGetAttributesFn>(p))
        }
    })
}

fn sony_product_id(handle: usize) -> u16 {
    if let Ok(kinds) = PAD_KINDS.lock()
        && let Some(&(_, pid)) = kinds.iter().find(|(h, _)| *h == handle)
    {
        return pid;
    }
    let mut attrs = HiddAttributes {
        size: std::mem::size_of::<HiddAttributes>() as u32,
        ..Default::default()
    };
    let pid = match hid_get_attributes() {
        // SAFETY: the same call `larp.exe` makes on this handle right after opening it.
        Some(f)
            if unsafe { f(handle as *mut c_void, &mut attrs) } != 0
                && attrs.vendor_id == SONY_VID =>
        {
            attrs.product_id
        }
        _ => 0,
    };
    if let Ok(mut kinds) = PAD_KINDS.lock() {
        if kinds.len() >= 16 {
            kinds.remove(0);
        }
        kinds.push((handle, pid));
    }
    pid
}

fn ps_layout(pid: u16, report: &[u8]) -> Option<PsLayout> {
    let dualsense = matches!(pid, 0x0CE6 | 0x0DF2);
    match (report.first()?, report.len()) {
        (0x31, n) if n >= 12 => Some(PsLayout::DualSense(2)),
        (0x11, n) if n >= 12 => Some(PsLayout::Ds4(3)),
        (0x01, n) if dualsense && n >= 12 => Some(PsLayout::DualSense(1)),
        (0x01, n) if n >= 10 => Some(PsLayout::Ds4(1)),
        _ => None,
    }
}

fn dpad_bits(dpad: u8) -> u16 {
    match dpad & 0x0F {
        0 => XINPUT_GAMEPAD_DPAD_UP,
        1 => XINPUT_GAMEPAD_DPAD_UP | XINPUT_GAMEPAD_DPAD_RIGHT,
        2 => XINPUT_GAMEPAD_DPAD_RIGHT,
        3 => XINPUT_GAMEPAD_DPAD_DOWN | XINPUT_GAMEPAD_DPAD_RIGHT,
        4 => XINPUT_GAMEPAD_DPAD_DOWN,
        5 => XINPUT_GAMEPAD_DPAD_DOWN | XINPUT_GAMEPAD_DPAD_LEFT,
        6 => XINPUT_GAMEPAD_DPAD_LEFT,
        7 => XINPUT_GAMEPAD_DPAD_UP | XINPUT_GAMEPAD_DPAD_LEFT,
        _ => 0,
    }
}

fn axis(v: u8, invert: bool) -> i16 {
    let c = (i32::from(v) - 128) * 256;
    let c = if invert { -c } else { c };
    c.clamp(-32768, 32767) as i16
}

/// Translates the HID report into the XInput layout used by the menu (Cross = A, Circle = B, ...).
fn parse_ps_report(layout: PsLayout, r: &[u8]) -> XInputGamepad {
    let (o, face, shoulders, lt, rt) = match layout {
        PsLayout::DualSense(o) => (o, r[o + 7], r[o + 8], r[o + 4], r[o + 5]),
        PsLayout::Ds4(o) => (o, r[o + 4], r[o + 5], r[o + 7], r[o + 8]),
    };
    let mut b = dpad_bits(face);
    for (bit, x) in [
        (0x10, XINPUT_GAMEPAD_X),
        (0x20, XINPUT_GAMEPAD_A),
        (0x40, XINPUT_GAMEPAD_B),
        (0x80, XINPUT_GAMEPAD_Y),
    ] {
        if face & bit != 0 {
            b |= x;
        }
    }
    for (bit, x) in [
        (0x01, XINPUT_GAMEPAD_LEFT_SHOULDER),
        (0x02, XINPUT_GAMEPAD_RIGHT_SHOULDER),
        (0x10, XINPUT_GAMEPAD_BACK),
        (0x20, XINPUT_GAMEPAD_START),
        (0x40, XINPUT_GAMEPAD_LEFT_THUMB),
        (0x80, XINPUT_GAMEPAD_RIGHT_THUMB),
    ] {
        if shoulders & bit != 0 {
            b |= x;
        }
    }
    XInputGamepad {
        buttons: b,
        left_trigger: lt,
        right_trigger: rt,
        thumb_lx: axis(r[o], false),
        thumb_ly: axis(r[o + 1], true),
        thumb_rx: axis(r[o + 2], false),
        thumb_ry: axis(r[o + 3], true),
    }
}

/// Resting controller: sticks centered, triggers released, no buttons (everything else unchanged).
fn neutralize_ps_report(layout: PsLayout, r: &mut [u8]) {
    match layout {
        PsLayout::DualSense(o) => {
            r[o..o + 4].fill(0x80);
            r[o + 4] = 0;
            r[o + 5] = 0;
            r[o + 7] = 0x08;
            r[o + 8] = 0;
            r[o + 9] = 0;
        }
        PsLayout::Ds4(o) => {
            r[o..o + 4].fill(0x80);
            r[o + 4] = 0x08;
            r[o + 5] = 0;
            r[o + 6] &= 0xFC;
            r[o + 7] = 0;
            r[o + 8] = 0;
        }
    }
}

fn handle_ps_report(handle: usize, report: &mut [u8]) {
    let pid = sony_product_id(handle);
    if pid == 0 {
        return;
    }
    let Some(layout) = ps_layout(pid, report) else {
        return;
    };
    let pad = parse_ps_report(layout, report);
    if let Ok(mut st) = PS_STATE.try_lock() {
        *st = Some((Instant::now(), pad));
    }
    if MENU_BLOCK_INPUT.load(Ordering::Acquire) {
        neutralize_ps_report(layout, report);
    }
}

unsafe extern "system" fn hooked_read_file(
    h: *mut c_void,
    buf: *mut u8,
    len: u32,
    read: *mut u32,
    ov: *mut c_void,
) -> i32 {
    HOOKS_IN_FLIGHT.fetch_add(1, Ordering::AcqRel);
    let orig = ORIG_READFILE_FN.load(Ordering::Acquire);
    // SAFETY: forwards to the original `kernel32!ReadFile` saved from the IAT.
    let res = unsafe { std::mem::transmute::<usize, ReadFileFn>(orig)(h, buf, len, read, ov) };
    if !ov.is_null()
        && !buf.is_null()
        && let Ok(mut p) = PENDING_READS.lock()
    {
        let entry = PendingRead {
            ov: ov as usize,
            buf: buf as usize,
            len: len as usize,
            handle: h as usize,
        };
        if let Some(e) = p.iter_mut().find(|e| e.ov == entry.ov) {
            *e = entry;
        } else {
            if p.len() >= 8 {
                p.remove(0);
            }
            p.push(entry);
        }
    }
    HOOKS_IN_FLIGHT.fetch_sub(1, Ordering::AcqRel);
    res
}

unsafe extern "system" fn hooked_get_overlapped_result_ex(
    h: *mut c_void,
    ov: *mut c_void,
    transferred: *mut u32,
    ms: u32,
    alertable: i32,
) -> i32 {
    HOOKS_IN_FLIGHT.fetch_add(1, Ordering::AcqRel);
    let orig = ORIG_GORE_FN.load(Ordering::Acquire);
    // SAFETY: forwards to the original `kernel32!GetOverlappedResultEx` saved from the IAT.
    let res = unsafe {
        std::mem::transmute::<usize, GetOverlappedResultExFn>(orig)(
            h,
            ov,
            transferred,
            ms,
            alertable,
        )
    };
    if res != 0 && !transferred.is_null() {
        let pending = PENDING_READS.lock().ok().and_then(|p| {
            p.iter()
                .find(|e| e.ov == ov as usize && e.handle == h as usize)
                .copied()
        });
        if let Some(pr) = pending {
            // SAFETY: `transferred` was filled by the real call above.
            let n = (unsafe { *transferred } as usize).min(pr.len);
            if n > 0 {
                // SAFETY: `ReadFile`'s own buffer, which just completed with `n` bytes.
                let report = unsafe { std::slice::from_raw_parts_mut(pr.buf as *mut u8, n) };
                handle_ps_report(pr.handle, report);
            }
        }
    }
    HOOKS_IN_FLIGHT.fetch_sub(1, Ordering::AcqRel);
    res
}

fn latest_ps_state() -> Option<XInputGamepad> {
    let st = PS_STATE.lock().ok()?;
    st.filter(|(t, _)| t.elapsed() < PS_FRESH).map(|(_, p)| p)
}

/// Installs clean hooks in the main executable IAT (`larp.exe`) on `XInputGetState` and `GetAsyncKeyState`.
pub fn install_hooks() {
    // SAFETY: read-only scan of the PE headers of the main executable loaded in memory.
    unsafe {
        let base = GetModuleHandleW(std::ptr::null()) as usize;
        if base == 0 {
            return;
        }
        if *(base as *const u16) != 0x5A4D {
            return;
        }
        let e_lfanew = *((base + 0x3C) as *const u32) as usize;
        let nt = base + e_lfanew;
        if *(nt as *const u32) != 0x0000_4550 {
            return;
        }
        // Import Directory RVA (PE32+: OptionalHeader @ nt+0x18, DataDirectory[1] @ nt+0x90)
        let imp_rva = *((nt + 0x90) as *const u32) as usize;
        if imp_rva == 0 {
            return;
        }
        let mut desc = base + imp_rva;
        loop {
            let orig_first_thunk = *(desc as *const u32) as usize;
            let name_rva = *((desc + 12) as *const u32) as usize;
            let first_thunk = *((desc + 16) as *const u32) as usize;
            if name_rva == 0 || first_thunk == 0 {
                break;
            }
            let dll_name = CStr::from_ptr((base + name_rva) as *const c_char)
                .to_string_lossy()
                .to_ascii_lowercase();
            let is_xinput = dll_name.starts_with("xinput");
            let is_user32 = dll_name == "user32.dll";
            let is_kernel32 = dll_name == "kernel32.dll";
            if is_xinput || is_user32 || is_kernel32 {
                let mut ilt = base
                    + if orig_first_thunk != 0 {
                        orig_first_thunk
                    } else {
                        first_thunk
                    };
                let mut iat = base + first_thunk;
                loop {
                    let entry = *(ilt as *const u64);
                    if entry == 0 {
                        break;
                    }
                    // Skips imports by ordinal (bit 63 = 1)
                    if (entry & (1u64 << 63)) == 0 {
                        let fn_name = CStr::from_ptr((base + entry as usize + 2) as *const c_char)
                            .to_string_lossy();
                        if is_xinput
                            && fn_name == "XInputGetState"
                            && IAT_XINPUT_SLOT.load(Ordering::Acquire) == 0
                        {
                            patch_iat_slot(
                                iat,
                                hooked_xinput_get_state as *const () as usize,
                                &IAT_XINPUT_SLOT,
                                &ORIG_XINPUT_FN,
                            );
                        } else if is_user32
                            && fn_name == "GetAsyncKeyState"
                            && IAT_KEY_SLOT.load(Ordering::Acquire) == 0
                        {
                            patch_iat_slot(
                                iat,
                                hooked_get_async_key_state as *const () as usize,
                                &IAT_KEY_SLOT,
                                &ORIG_KEY_FN,
                            );
                        } else if is_kernel32 && fn_name == "ReadFile" {
                            patch_extra_iat_slot(
                                iat,
                                hooked_read_file as *const () as usize,
                                &ORIG_READFILE_FN,
                            );
                        } else if is_kernel32 && fn_name == "GetOverlappedResultEx" {
                            patch_extra_iat_slot(
                                iat,
                                hooked_get_overlapped_result_ex as *const () as usize,
                                &ORIG_GORE_FN,
                            );
                        }
                    }
                    ilt += 8;
                    iat += 8;
                }
            }
            desc += 20;
        }
    }
}

unsafe fn patch_iat_slot(
    slot_addr: usize,
    replacement: usize,
    saved_slot: &AtomicUsize,
    saved_orig: &AtomicUsize,
) {
    // SAFETY: temporarily changes the protection of the IAT entry to store the hook pointer.
    unsafe {
        let mut old_prot = 0u32;
        if VirtualProtect(
            slot_addr as *mut c_void,
            std::mem::size_of::<usize>(),
            PAGE_READWRITE,
            &mut old_prot,
        ) != 0
        {
            let orig = *(slot_addr as *const usize);
            saved_orig.store(orig, Ordering::Release);
            saved_slot.store(slot_addr, Ordering::Release);
            *(slot_addr as *mut usize) = replacement;
            let mut _dummy = 0u32;
            VirtualProtect(
                slot_addr as *mut c_void,
                std::mem::size_of::<usize>(),
                old_prot,
                &mut _dummy,
            );
        }
    }
}

unsafe fn write_iat(slot_addr: usize, value: usize) -> bool {
    // SAFETY: temporarily changes the protection of an IAT entry of `larp.exe`.
    unsafe {
        let mut old_prot = 0u32;
        if VirtualProtect(
            slot_addr as *mut c_void,
            std::mem::size_of::<usize>(),
            PAGE_READWRITE,
            &mut old_prot,
        ) == 0
        {
            return false;
        }
        *(slot_addr as *mut usize) = value;
        let mut _dummy = 0u32;
        VirtualProtect(
            slot_addr as *mut c_void,
            std::mem::size_of::<usize>(),
            old_prot,
            &mut _dummy,
        );
        true
    }
}

unsafe fn patch_extra_iat_slot(slot_addr: usize, replacement: usize, saved_orig: &AtomicUsize) {
    // SAFETY: reads and swaps the IAT entry; the original stays saved for `uninstall_hooks()`.
    unsafe {
        let orig = *(slot_addr as *const usize);
        if orig == replacement {
            return;
        }
        if saved_orig.load(Ordering::Acquire) == 0 {
            saved_orig.store(orig, Ordering::Release);
        }
        if write_iat(slot_addr, replacement)
            && let Ok(mut slots) = EXTRA_IAT_SLOTS.lock()
        {
            slots.push((slot_addr, orig));
        }
    }
}

/// Restores the original `larp.exe` IAT pointers before unloading `coop_core.dll`.
pub fn uninstall_hooks() {
    MENU_BLOCK_INPUT.store(false, Ordering::Release);
    if let Ok(mut slots) = EXTRA_IAT_SLOTS.lock() {
        for (slot, orig) in slots.drain(..) {
            // SAFETY: puts back the original entry saved in `patch_extra_iat_slot`.
            unsafe {
                write_iat(slot, orig);
            }
        }
    }
    // The controller thread waits up to 500 ms inside the GetOverlappedResultEx hook:
    // the DLL is only unloaded after that wait ends, otherwise the return lands in freed code.
    let start = Instant::now();
    while HOOKS_IN_FLIGHT.load(Ordering::Acquire) != 0
        && start.elapsed() < Duration::from_millis(1500)
    {
        std::thread::sleep(Duration::from_millis(5));
    }
    for (slot_atom, orig_atom) in [
        (&IAT_XINPUT_SLOT, &ORIG_XINPUT_FN),
        (&IAT_KEY_SLOT, &ORIG_KEY_FN),
    ] {
        let slot = slot_atom.swap(0, Ordering::AcqRel);
        let orig = orig_atom.load(Ordering::Acquire);
        if slot != 0 && orig != 0 {
            // SAFETY: restores the original IAT pointer saved in `install_hooks`.
            unsafe {
                let mut old_prot = 0u32;
                if VirtualProtect(
                    slot as *mut c_void,
                    std::mem::size_of::<usize>(),
                    PAGE_READWRITE,
                    &mut old_prot,
                ) != 0
                {
                    *(slot as *mut usize) = orig;
                    let mut _dummy = 0u32;
                    VirtualProtect(
                        slot as *mut c_void,
                        std::mem::size_of::<usize>(),
                        old_prot,
                        &mut _dummy,
                    );
                }
            }
        }
    }
}

/// Reads the full controller state (buttons + sticks + triggers): Xbox through XInput
/// and/or PlayStation over HID (whichever `larp.exe` read last).
pub fn read_gamepad_state() -> XInputGamepad {
    let mut xpad = None;
    if let Some(get_state) = xinput_get_state() {
        for idx in 0..4u32 {
            let mut st = XInputState::default();
            // SAFETY: `XInputGetState` fills our local struct.
            if unsafe { get_state(idx, &mut st) } == 0 {
                xpad = Some(st.gamepad);
                break;
            }
        }
    }
    match (xpad, latest_ps_state()) {
        (Some(x), Some(p)) => merge_pads(x, p),
        (Some(x), None) => x,
        (None, Some(p)) => p,
        (None, None) => XInputGamepad::default(),
    }
}

fn merge_pads(a: XInputGamepad, b: XInputGamepad) -> XInputGamepad {
    let stick = |x: i16, y: i16| {
        if x.unsigned_abs() >= y.unsigned_abs() {
            x
        } else {
            y
        }
    };
    XInputGamepad {
        buttons: a.buttons | b.buttons,
        left_trigger: a.left_trigger.max(b.left_trigger),
        right_trigger: a.right_trigger.max(b.right_trigger),
        thumb_lx: stick(a.thumb_lx, b.thumb_lx),
        thumb_ly: stick(a.thumb_ly, b.thumb_ly),
        thumb_rx: stick(a.thumb_rx, b.thumb_rx),
        thumb_ry: stick(a.thumb_ry, b.thumb_ry),
    }
}

#[derive(Default)]
struct RepeatAxis {
    held_since: Option<Instant>,
    last_fire: Option<Instant>,
}

impl RepeatAxis {
    fn step(&mut self, active: bool, now: Instant) -> bool {
        if !active {
            self.held_since = None;
            self.last_fire = None;
            return false;
        }
        match self.held_since {
            None => {
                self.held_since = Some(now);
                self.last_fire = Some(now);
                true
            }
            Some(since) => {
                if now.duration_since(since) >= REPEAT_INITIAL
                    && self
                        .last_fire
                        .is_none_or(|t| now.duration_since(t) >= REPEAT_STEP)
                {
                    self.last_fire = Some(now);
                    true
                } else {
                    false
                }
            }
        }
    }
}

#[derive(Default)]
pub struct GamepadTracker {
    prev: XInputGamepad,
    curr: XInputGamepad,
    rep_up: RepeatAxis,
    rep_dn: RepeatAxis,
    rep_lt: RepeatAxis,
    rep_rt: RepeatAxis,
}

impl GamepadTracker {
    pub fn poll(&mut self) {
        self.prev = self.curr;
        self.curr = read_gamepad_state();
    }

    #[inline]
    pub fn is_down(&self, mask: u16) -> bool {
        (self.curr.buttons & mask) == mask
    }

    #[inline]
    pub fn just_pressed(&self, mask: u16) -> bool {
        (self.curr.buttons & mask) == mask && (self.prev.buttons & mask) != mask
    }

    /// Navigation up (D-Pad up or left stick up) with smooth auto-repeat.
    pub fn nav_up(&mut self, now: Instant) -> bool {
        let active = self.is_down(XINPUT_GAMEPAD_DPAD_UP) || self.curr.thumb_ly > STICK_DEADZONE;
        self.rep_up.step(active, now)
    }

    /// Navigation down (D-Pad down or left stick down) with smooth auto-repeat.
    pub fn nav_down(&mut self, now: Instant) -> bool {
        let active = self.is_down(XINPUT_GAMEPAD_DPAD_DOWN) || self.curr.thumb_ly < -STICK_DEADZONE;
        self.rep_dn.step(active, now)
    }

    /// Navigation left (D-Pad left or left stick left) with smooth auto-repeat.
    pub fn nav_left(&mut self, now: Instant) -> bool {
        let active = self.is_down(XINPUT_GAMEPAD_DPAD_LEFT) || self.curr.thumb_lx < -STICK_DEADZONE;
        self.rep_lt.step(active, now)
    }

    /// Navigation right (D-Pad right or left stick right) with smooth auto-repeat.
    pub fn nav_right(&mut self, now: Instant) -> bool {
        let active = self.is_down(XINPUT_GAMEPAD_DPAD_RIGHT) || self.curr.thumb_lx > STICK_DEADZONE;
        self.rep_rt.step(active, now)
    }

    /// Controller shortcut to hide/show the whole overlay: `LB + View/Back`.
    pub fn overlay_hide_pressed(&self) -> bool {
        self.is_down(XINPUT_GAMEPAD_LEFT_SHOULDER) && self.just_pressed(XINPUT_GAMEPAD_BACK)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ds5_usb() -> Vec<u8> {
        let mut r = vec![0u8; 64];
        r[0] = 0x01;
        r[1..5].copy_from_slice(&[0x80, 0x00, 0x80, 0x80]); // LX centro, LY todo pra cima
        r[8] = 0x20 | 0x04; // Cruz + D-Pad baixo
        r[9] = 0x02; // R1
        r
    }

    #[test]
    fn dualsense_usb_vira_xinput() {
        let r = ds5_usb();
        let layout = ps_layout(0x0CE6, &r).unwrap();
        assert!(layout == PsLayout::DualSense(1));
        let p = parse_ps_report(layout, &r);
        assert_eq!(
            p.buttons,
            XINPUT_GAMEPAD_A | XINPUT_GAMEPAD_DPAD_DOWN | XINPUT_GAMEPAD_RIGHT_SHOULDER
        );
        assert!(p.thumb_ly > STICK_DEADZONE);
        assert_eq!(p.thumb_lx, 0);
    }

    #[test]
    fn dualsense_bluetooth_desloca_um_byte() {
        let usb = ds5_usb();
        let mut bt = vec![0u8; 78];
        bt[0] = 0x31;
        bt[2..12].copy_from_slice(&usb[1..11]);
        let layout = ps_layout(0x0CE6, &bt).unwrap();
        assert_eq!(
            parse_ps_report(layout, &bt).buttons,
            parse_ps_report(PsLayout::DualSense(1), &usb).buttons
        );
    }

    #[test]
    fn neutralizar_zera_botoes_e_centraliza() {
        let mut r = ds5_usb();
        let layout = ps_layout(0x0CE6, &r).unwrap();
        neutralize_ps_report(layout, &mut r);
        let p = parse_ps_report(layout, &r);
        assert_eq!(p.buttons, 0);
        assert_eq!((p.thumb_lx, p.thumb_ly), (0, 0));
    }

    #[test]
    fn ds4_usb_bola_e_l1() {
        let mut r = vec![0u8; 64];
        r[0] = 0x01;
        r[1..5].fill(0x80);
        r[5] = 0x40 | 0x08; // Bola, D-Pad solto
        r[6] = 0x01; // L1
        let layout = ps_layout(0x09CC, &r).unwrap();
        assert!(layout == PsLayout::Ds4(1));
        assert_eq!(
            parse_ps_report(layout, &r).buttons,
            XINPUT_GAMEPAD_B | XINPUT_GAMEPAD_LEFT_SHOULDER
        );
    }
}
