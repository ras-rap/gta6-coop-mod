//! Safe detection of `game_base` (`game_scarlett_master.exe` 1.0.2.1) and
//! installation of the `E8` hook at `main_tick_callsite` with a ±2 GiB relay-stub and
//! automatic chaining (coexistence with other mods).

use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};

pub const MAIN_TICK_CALLSITE: usize = 0x00b0_c9bd;
pub const MAIN_TICK_ORIG_TARGET: usize = 0x0237_0f50;
pub const PAUSE_TICK_CALLSITE: usize = 0x00b0_bed4;
pub const PAUSE_TICK_ORIG_TARGET: usize = 0x00b0_c990;
pub const EXPECTED_PE_TIMESTAMP: u32 = 1_794_606_036;

const MEM_COMMIT: u32 = 0x1000;
const MEM_RESERVE: u32 = 0x2000;
const PAGE_NOACCESS: u32 = 0x01;
const PAGE_GUARD: u32 = 0x100;
const PAGE_EXECUTE_READWRITE: u32 = 0x40;

#[repr(C)]
#[derive(Default)]
struct MemoryBasicInformation {
    base_address: *mut c_void,
    allocation_base: *mut c_void,
    allocation_protect: u32,
    partition_id: u16,
    _pad0: u16,
    region_size: usize,
    state: u32,
    protect: u32,
    mem_type: u32,
    _pad1: u32,
}

unsafe extern "system" {
    fn GetCurrentProcess() -> *mut c_void;
    fn VirtualQuery(
        lp_address: *const c_void,
        lp_buffer: *mut MemoryBasicInformation,
        dw_length: usize,
    ) -> usize;
    fn ReadProcessMemory(
        h_process: *mut c_void,
        lp_base_address: *const c_void,
        lp_buffer: *mut c_void,
        n_size: usize,
        lp_number_of_bytes_read: *mut usize,
    ) -> i32;
    fn VirtualProtect(
        lp_address: *mut c_void,
        dw_size: usize,
        fl_new_protect: u32,
        lpfl_old_protect: *mut u32,
    ) -> i32;
    fn VirtualAlloc(
        lp_address: *mut c_void,
        dw_size: usize,
        fl_allocation_type: u32,
        fl_protect: u32,
    ) -> *mut c_void;
    fn FlushInstructionCache(
        h_process: *mut c_void,
        lp_base_address: *const c_void,
        dw_size: usize,
    ) -> i32;
}

static ORIG_MAIN_TICK_FN: AtomicUsize = AtomicUsize::new(0);
static CORE_TICK_CB: AtomicUsize = AtomicUsize::new(0);
static HOOKED_BASE: AtomicUsize = AtomicUsize::new(0);

pub type CoreTickFn = extern "C" fn(game_base: usize);

pub fn set_core_tick_callback(cb: Option<CoreTickFn>) {
    let ptr = cb.map(|f| f as usize).unwrap_or(0);
    CORE_TICK_CB.store(ptr, Ordering::Release);
}

fn read_mem(addr: usize, buf: &mut [u8]) -> bool {
    let mut read = 0usize;
    // SAFETY: ReadProcessMemory validates inaccessible pages without raising an access violation.
    let ok = unsafe {
        ReadProcessMemory(
            GetCurrentProcess(),
            addr as *const c_void,
            buf.as_mut_ptr() as *mut c_void,
            buf.len(),
            &mut read,
        )
    };
    ok != 0 && read == buf.len()
}

fn read_call_target(callsite: usize) -> Option<usize> {
    let mut bytes = [0u8; 5];
    if !read_mem(callsite, &mut bytes) || bytes[0] != 0xE8 {
        return None;
    }
    let rel = i32::from_le_bytes(bytes[1..5].try_into().unwrap()) as isize;
    let next = (callsite + 5) as isize;
    usize::try_from(next.checked_add(rel)?).ok()
}

fn verify_candidate_base(base: usize) -> bool {
    let mut dos = [0u8; 64];
    if !read_mem(base, &mut dos) || dos[0] != b'M' || dos[1] != b'Z' {
        return false;
    }
    let pe_off = u32::from_le_bytes(dos[0x3C..0x40].try_into().unwrap()) as usize;
    if !(0x40..0x1000).contains(&pe_off) {
        return false;
    }
    let mut pe = [0u8; 16];
    if !read_mem(base + pe_off, &mut pe) || &pe[0..4] != b"PE\0\0" {
        return false;
    }
    let ts = u32::from_le_bytes(pe[8..12].try_into().unwrap());

    // Primary validation: main_tick_callsite intact OR 1.0.2.1 timestamp + pause_safe_tick intact
    let main_ok = read_call_target(base + MAIN_TICK_CALLSITE) == Some(base + MAIN_TICK_ORIG_TARGET);
    let pause_ok = read_call_target(base + PAUSE_TICK_CALLSITE) == Some(base + PAUSE_TICK_ORIG_TARGET);
    let main_is_e8 = read_call_target(base + MAIN_TICK_CALLSITE).is_some();

    main_ok || (main_is_e8 && (pause_ok || ts == EXPECTED_PE_TIMESTAMP))
}

/// Scans the virtual address space of the process (including dynamic LarpCity mappings)
/// and returns the base address of `game_scarlett_master.exe` 1.0.2.1.
pub fn find_game_base() -> Option<usize> {
    // O(1) probe at the preferred base
    if verify_candidate_base(0x1_4000_0000) {
        return Some(0x1_4000_0000);
    }

    let mut addr: usize = 0x1_0000;
    let mut mbi = MemoryBasicInformation::default();
    let max_addr: usize = 0x0000_7FFF_FFFF_0000;

    while addr < max_addr {
        // SAFETY: mbi is valid and has the exact size of MEMORY_BASIC_INFORMATION.
        let ret = unsafe {
            VirtualQuery(
                addr as *const c_void,
                &mut mbi,
                std::mem::size_of::<MemoryBasicInformation>(),
            )
        };
        if ret == 0 || mbi.region_size == 0 {
            break;
        }
        let next = addr.saturating_add(mbi.region_size);
        let readable = mbi.state == MEM_COMMIT
            && (mbi.protect & (PAGE_NOACCESS | PAGE_GUARD)) == 0
            && std::ptr::eq(mbi.allocation_base, mbi.base_address);
        if readable && verify_candidate_base(mbi.base_address as usize) {
            return Some(mbi.base_address as usize);
        }
        if next <= addr {
            break;
        }
        addr = next;
    }
    None
}

/// Allocates a 14 byte stub (`jmp qword ptr [rip+0]; <abs64>`) within ±1.5 GiB of `near`.
fn alloc_near_relay_stub(near: usize, abs_target: usize) -> Option<usize> {
    let step: usize = 0x1_0000; // 64 KiB
    let max_dist: usize = 0x5000_0000; // 1.25 GiB (bem dentro do rel32 de ±2 GiB)
    for mult in 1..=(max_dist / step) {
        let delta = mult * step;
        for cand in [near.saturating_sub(delta), near.saturating_add(delta)] {
            if !(0x1000_0000..0x0000_7FFF_F000_0000).contains(&cand) {
                continue;
            }
            // SAFETY: requests a free executable page; fails cleanly if it is taken.
            let p = unsafe {
                VirtualAlloc(
                    cand as *mut c_void,
                    64,
                    MEM_COMMIT | MEM_RESERVE,
                    PAGE_EXECUTE_READWRITE,
                )
            };
            if !p.is_null() {
                let stub = p as *mut u8;
                let dist = (p as isize) - (near as isize);
                if dist.abs() < 0x7000_0000 {
                    // SAFETY: page just allocated as 64 bytes of RWX.
                    unsafe {
                        // ff 25 00 00 00 00 = jmp qword ptr [rip + 0]
                        *stub.add(0) = 0xFF;
                        *stub.add(1) = 0x25;
                        *stub.add(2) = 0x00;
                        *stub.add(3) = 0x00;
                        *stub.add(4) = 0x00;
                        *stub.add(5) = 0x00;
                        std::ptr::copy_nonoverlapping(
                            abs_target.to_le_bytes().as_ptr(),
                            stub.add(6),
                            8,
                        );
                        FlushInstructionCache(GetCurrentProcess(), p, 16);
                    }
                    return Some(p as usize);
                }
            }
        }
    }
    None
}

/// Trampoline run on the game main thread on every tick (preserves the original return).
extern "C" fn main_tick_trampoline(a1: usize, a2: usize, a3: usize, a4: usize) -> usize {
    let orig = ORIG_MAIN_TICK_FN.load(Ordering::Acquire);
    let ret = if orig != 0 {
        // SAFETY: calls the original game function (or the previously chained hook).
        let f: extern "C" fn(usize, usize, usize, usize) -> usize =
            unsafe { std::mem::transmute(orig) };
        f(a1, a2, a3, a4)
    } else {
        0
    };

    let cb = CORE_TICK_CB.load(Ordering::Acquire);
    let base = HOOKED_BASE.load(Ordering::Acquire);
    if cb != 0 && base != 0 {
        // SAFETY: `cb` is a valid pointer registered by `loader.rs` while `coop_core.dll` is loaded.
        let f: CoreTickFn = unsafe { std::mem::transmute(cb) };
        f(base);
    }
    ret
}

/// Installs the `E8` hook at the game `main_tick_callsite`.
pub fn install_main_tick_hook(game_base: usize) -> Result<usize, &'static str> {
    let callsite = game_base + MAIN_TICK_CALLSITE;
    let prev_target = read_call_target(callsite).ok_or("callsite does not contain opcode 0xE8")?;
    let relay = alloc_near_relay_stub(callsite, main_tick_trampoline as *const () as usize)
        .ok_or("failed to allocate stub within +/-2 GiB")?;

    let rel = (relay as isize) - ((callsite + 5) as isize);
    let rel32 = i32::try_from(rel).map_err(|_| "distancia do stub excede rel32")?;

    ORIG_MAIN_TICK_FN.store(prev_target, Ordering::Release);
    HOOKED_BASE.store(game_base, Ordering::Release);

    let mut old_prot = 0u32;
    // SAFETY: changes the protection of only the 5 bytes of the CALL rel32 instruction, rewrites and restores.
    unsafe {
        if VirtualProtect(callsite as *mut c_void, 5, PAGE_EXECUTE_READWRITE, &mut old_prot) == 0 {
            return Err("VirtualProtect failed at callsite");
        }
        let dst = callsite as *mut u8;
        *dst = 0xE8;
        std::ptr::copy_nonoverlapping(rel32.to_le_bytes().as_ptr(), dst.add(1), 4);
        let mut dummy = 0u32;
        VirtualProtect(callsite as *mut c_void, 5, old_prot, &mut dummy);
        FlushInstructionCache(GetCurrentProcess(), callsite as *const c_void, 5);
    }
    Ok(prev_target)
}
