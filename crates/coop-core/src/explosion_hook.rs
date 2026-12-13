//! Clean, reversible hook on `add_explosion (0x0251_8fe0)` of build `1.0.2.1`
//! (`game_scarlett_master.exe`) to capture EVERY real explosion in the world:
//! - Gas stations blowing up
//! - Cars blowing up
//! - Grenades, C4 / Sticky Bombs, RPGs, Molotovs, explosive barrels
//!
//! The verified prologue is 8 clean bytes with no relative offsets:
//! `41 57 41 56 41 55 41 54` (`push r15; push r14; push r13; push r12`).
//! Restores exactly the original 8 bytes in `uninstall()` so hot reload stays safe.

use std::ffi::c_void;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

const PAGE_EXECUTE_READ: u32 = 0x20;
const PAGE_EXECUTE_READWRITE: u32 = 0x40;
const MEM_COMMIT: u32 = 0x1000;
const MEM_RESERVE: u32 = 0x2000;

const ADD_EXPLOSION_RVA: usize = 0x0251_8fe0;
const ADD_EXPLOSION_PROLOGUE: [u8; 8] = [0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54];

unsafe extern "system" {
    fn VirtualAlloc(addr: *mut c_void, size: usize, alloc_type: u32, protect: u32) -> *mut c_void;
    fn VirtualProtect(addr: *mut c_void, size: usize, new_prot: u32, old_prot: *mut u32) -> i32;
    fn FlushInstructionCache(proc_h: *mut c_void, base: *const c_void, size: usize) -> i32;
    fn GetCurrentProcess() -> *mut c_void;
}

#[repr(C)]
struct Regs {
    r11: u64,
    r10: u64,
    r9: u64,
    r8: u64,
    rdx: u64,
    rcx: u64,
    rax: u64,
    flags: u64,
    ret: u64,
}

static HOOK_SITE: AtomicUsize = AtomicUsize::new(0);
static ACTIVE: AtomicBool = AtomicBool::new(false);
static BUSY: AtomicBool = AtomicBool::new(false);
static REPLAYING_REMOTE: AtomicBool = AtomicBool::new(false);

struct OutboxState {
    queue: Vec<(i32, [f32; 3])>,
    recent: Vec<(Instant, [f32; 3])>,
    remote: Vec<(Instant, [f32; 3])>,
}

static OUTBOX: Mutex<OutboxState> = Mutex::new(OutboxState {
    queue: Vec::new(),
    recent: Vec::new(),
    remote: Vec::new(),
});

// The native queues the explosion (0x1c581a0), so a replay can reach the hook after the lock.
const REMOTE_SUPPRESS: Duration = Duration::from_millis(2000);
const REMOTE_SUPPRESS_D2: f32 = 3.0 * 3.0;

/// Replays an explosion that came from the network without sending it back (avoids echo between the PCs).
pub fn replay_remote(pos: [f32; 3], spawn: impl FnOnce()) {
    if let Ok(mut st) = OUTBOX.lock() {
        let now = Instant::now();
        st.remote
            .retain(|(t, _)| now.duration_since(*t) < REMOTE_SUPPRESS);
        st.remote.push((now, pos));
    }
    REPLAYING_REMOTE.store(true, Ordering::Release);
    spawn();
    REPLAYING_REMOTE.store(false, Ordering::Release);
}

/// Drains captured local explosions so they can be sent through `CoopEvent::Explosion`.
pub fn drain_outbox() -> Vec<(i32, [f32; 3])> {
    let Ok(mut st) = OUTBOX.try_lock() else {
        return Vec::new();
    };
    std::mem::take(&mut st.queue)
}

pub fn install(game_base: usize) -> bool {
    if game_base == 0 || HOOK_SITE.load(Ordering::Acquire) != 0 {
        return HOOK_SITE.load(Ordering::Acquire) != 0;
    }
    let entry = game_base + ADD_EXPLOSION_RVA;
    // SAFETY: checks the exact 8 prologue bytes of build 1.0.2.1 before touching memory.
    let matches = unsafe {
        let slice = std::slice::from_raw_parts(entry as *const u8, ADD_EXPLOSION_PROLOGUE.len());
        slice == ADD_EXPLOSION_PROLOGUE
    };
    if !matches {
        return false;
    }

    let Some(thunk_addr) = alloc_near(entry, 4096) else {
        return false;
    };
    let code = build_before_thunk(
        on_add_explosion as *const () as usize,
        &ADD_EXPLOSION_PROLOGUE,
        entry + ADD_EXPLOSION_PROLOGUE.len(),
    );
    let rel = (thunk_addr as i64) - ((entry + 5) as i64);
    let Ok(rel32) = i32::try_from(rel) else {
        return false;
    };

    // SAFETY: writes the thunk into a nearby RX page and installs jmp rel32 + 3 nops.
    unsafe {
        std::ptr::copy_nonoverlapping(code.as_ptr(), thunk_addr as *mut u8, code.len());
        let mut old = 0u32;
        if VirtualProtect(thunk_addr as *mut c_void, 4096, PAGE_EXECUTE_READ, &mut old) == 0 {
            return false;
        }
        FlushInstructionCache(GetCurrentProcess(), thunk_addr as *const c_void, code.len());

        let mut jmp = [0x90u8; 8];
        jmp[0] = 0xE9;
        jmp[1..5].copy_from_slice(&rel32.to_le_bytes());

        ACTIVE.store(true, Ordering::Release);
        let mut old_entry = 0u32;
        if VirtualProtect(
            entry as *mut c_void,
            jmp.len(),
            PAGE_EXECUTE_READWRITE,
            &mut old_entry,
        ) == 0
        {
            ACTIVE.store(false, Ordering::Release);
            return false;
        }
        std::ptr::copy_nonoverlapping(jmp.as_ptr(), entry as *mut u8, jmp.len());
        let mut _dummy = 0u32;
        VirtualProtect(entry as *mut c_void, jmp.len(), old_entry, &mut _dummy);
        FlushInstructionCache(GetCurrentProcess(), entry as *const c_void, jmp.len());
        HOOK_SITE.store(entry, Ordering::Release);
    }
    true
}

pub fn uninstall() {
    ACTIVE.store(false, Ordering::Release);
    REPLAYING_REMOTE.store(false, Ordering::Release);
    let entry = HOOK_SITE.swap(0, Ordering::AcqRel);
    if entry != 0 {
        // SAFETY: restores exactly the original 8 prologue bytes.
        unsafe {
            let mut old = 0u32;
            if VirtualProtect(
                entry as *mut c_void,
                ADD_EXPLOSION_PROLOGUE.len(),
                PAGE_EXECUTE_READWRITE,
                &mut old,
            ) != 0
            {
                std::ptr::copy_nonoverlapping(
                    ADD_EXPLOSION_PROLOGUE.as_ptr(),
                    entry as *mut u8,
                    ADD_EXPLOSION_PROLOGUE.len(),
                );
                let mut _dummy = 0u32;
                VirtualProtect(
                    entry as *mut c_void,
                    ADD_EXPLOSION_PROLOGUE.len(),
                    old,
                    &mut _dummy,
                );
                FlushInstructionCache(
                    GetCurrentProcess(),
                    entry as *const c_void,
                    ADD_EXPLOSION_PROLOGUE.len(),
                );
            }
        }
        for _ in 0..50 {
            if !BUSY.load(Ordering::Acquire) {
                break;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    if let Ok(mut st) = OUTBOX.lock() {
        st.queue.clear();
        st.recent.clear();
        st.remote.clear();
    }
}

unsafe extern "C" fn on_add_explosion(regs: *mut Regs) {
    if !ACTIVE.load(Ordering::Acquire) || REPLAYING_REMOTE.load(Ordering::Acquire) {
        return;
    }
    if BUSY
        .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
        .is_err()
    {
        return;
    }
    // SAFETY: `rcx` is `CExplosionArgs*` (`+0x00 = tag: i32`, `+0x10..+0x1C = pos: [f32; 3]`).
    unsafe {
        let args = (*regs).rcx as usize;
        if (0x1_0000..0x0000_7FFF_FFFF_0000).contains(&args) && (args & 7) == 0 {
            let tag = (args as *const i32).read_unaligned();
            let px = ((args + 0x10) as *const f32).read_unaligned();
            let py = ((args + 0x14) as *const f32).read_unaligned();
            let pz = ((args + 0x18) as *const f32).read_unaligned();
            if px.is_finite()
                && py.is_finite()
                && pz.is_finite()
                && px.abs() < 50_000.0
                && py.abs() < 50_000.0
                && pz.abs() < 10_000.0
                && (0..=128).contains(&tag)
            {
                let pos = [px, py, pz];
                let now = Instant::now();
                if let Ok(mut st) = OUTBOX.try_lock() {
                    st.recent
                        .retain(|(t, _)| now.duration_since(*t) < Duration::from_millis(250));
                    st.remote
                        .retain(|(t, _)| now.duration_since(*t) < REMOTE_SUPPRESS);
                    let near = |p: &[f32; 3], r2: f32| {
                        let dx = p[0] - pos[0];
                        let dy = p[1] - pos[1];
                        let dz = p[2] - pos[2];
                        dx * dx + dy * dy + dz * dz < r2
                    };
                    let dup = st.recent.iter().any(|(_, p)| near(p, 4.0))
                        || st.remote.iter().any(|(_, p)| near(p, REMOTE_SUPPRESS_D2));
                    if !dup && st.queue.len() < 16 {
                        st.recent.push((now, pos));
                        st.queue.push((tag, pos));
                    }
                }
            }
        }
    }
    BUSY.store(false, Ordering::Release);
}

fn alloc_near(target: usize, size: usize) -> Option<usize> {
    const STEP: usize = 0x10000;
    const MAX_DIST: usize = 0x7000_0000;
    let aligned = target & !(STEP - 1);
    for i in 1..(MAX_DIST / STEP) {
        let delta = i * STEP;
        for cand in [aligned.wrapping_sub(delta), aligned.wrapping_add(delta)] {
            if cand < 0x10000 {
                continue;
            }
            // SAFETY: reserves nearby memory for the jmp rel32.
            let p = unsafe {
                VirtualAlloc(
                    cand as *mut c_void,
                    size,
                    MEM_COMMIT | MEM_RESERVE,
                    PAGE_EXECUTE_READWRITE,
                )
            };
            if !p.is_null() {
                return Some(p as usize);
            }
        }
    }
    None
}

fn build_before_thunk(before: usize, replaced: &[u8], resume: usize) -> Vec<u8> {
    let mut c = vec![
        0x9C, 0x50, 0x51, 0x52, 0x41, 0x50, 0x41, 0x51, 0x41, 0x52, 0x41, 0x53,
    ];
    c.extend([0x48, 0x81, 0xEC, 0x88, 0, 0, 0]); // sub rsp, 0x88
    for x in 0..6u8 {
        c.extend([0xF3, 0x0F, 0x7F, 0x44 | (x << 3), 0x24, 0x20 + 0x10 * x]);
    }
    c.extend([0x48, 0x8D, 0x8C, 0x24, 0x88, 0, 0, 0]); // lea rcx, [rsp+0x88]
    c.extend([0x48, 0xB8]);
    c.extend((before as u64).to_le_bytes());
    c.extend([0xFF, 0xD0]); // call rax
    for x in 0..6u8 {
        c.extend([0xF3, 0x0F, 0x6F, 0x44 | (x << 3), 0x24, 0x20 + 0x10 * x]);
    }
    c.extend([0x48, 0x81, 0xC4, 0x88, 0, 0, 0]); // add rsp, 0x88
    c.extend([
        0x41, 0x5B, 0x41, 0x5A, 0x41, 0x59, 0x41, 0x58, 0x5A, 0x59, 0x58, 0x9D,
    ]);
    c.extend(replaced);
    c.extend([0xFF, 0x25, 0, 0, 0, 0]); // jmp [rip]
    c.extend((resume as u64).to_le_bytes());
    c
}
