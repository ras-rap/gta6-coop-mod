//! Cinematic transition camera in the sky (GTA V / GTA Online Switch Cam style):
//!
//! Installs a lightweight `E8 rel32` hook at `cam_update_callsite (0x0a81_960)` -> calls the
//! original target `cam_update_orig_target (0x0548_9f0)` and, only while an incoming room
//! transition is active, overwrites `g_RenderedCamFrame` (`cam_mat_base: 0x0a02_cf40`) with:
//! 1. A climb in 3 jumps ("Zoom Out": +35m -> +115m -> +290m looking down)
//! 2. A smooth flight through the clouds to the Host coordinates while syncing protagonist,
//!    time, weather, stars, NPCs and streaming of the Host area (without closing the game!)
//! 3. A descent in 3 dives ("Zoom In": +290m -> +115m -> +32m -> normal camera!)
//!
//! Zero cost when inactive and a full restore of the original bytes in `uninstall()`
//! for total hot reload compatibility.

use crate::engine::pack_sector_pos;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

const PAGE_EXECUTE_READ: u32 = 0x20;
const PAGE_EXECUTE_READWRITE: u32 = 0x40;
const MEM_COMMIT: u32 = 0x1000;
const MEM_RESERVE: u32 = 0x2000;

unsafe extern "system" {
    fn VirtualAlloc(addr: *mut c_void, size: usize, alloc_type: u32, protect: u32) -> *mut c_void;
    fn VirtualProtect(addr: *mut c_void, size: usize, new_prot: u32, old_prot: *mut u32) -> i32;
    fn FlushInstructionCache(proc_h: *mut c_void, base: *const c_void, size: usize) -> i32;
    fn GetCurrentProcess() -> *mut c_void;
}

const CAM_UPDATE_CALLSITE: usize = 0x00a8_1960;
const CAM_UPDATE_ORIG_TARGET: usize = 0x0054_89f0;
const CAM_MAT_BASE: usize = 0x0a02_cf40;

static CALLSITE_ADDR: AtomicUsize = AtomicUsize::new(0);
static ORIG_REL32: AtomicI32 = AtomicI32::new(0);
static CAM_MAT_ADDR: AtomicUsize = AtomicUsize::new(0);

static SKY_ACTIVE: AtomicBool = AtomicBool::new(false);
static SKY_POS_X: AtomicU32 = AtomicU32::new(0);
static SKY_POS_Y: AtomicU32 = AtomicU32::new(0);
static SKY_POS_Z: AtomicU32 = AtomicU32::new(0);

/// Installs the post-update hook of the 3D camera on build 1.0.2.1.
pub fn install(game_base: usize) -> bool {
    if game_base == 0 || CALLSITE_ADDR.load(Ordering::Acquire) != 0 {
        return CALLSITE_ADDR.load(Ordering::Acquire) != 0;
    }
    let callsite = game_base + CAM_UPDATE_CALLSITE;
    let orig_target = game_base + CAM_UPDATE_ORIG_TARGET;

    // SAFETY: checks the 0xE8 opcode and the exact target before modifying.
    let orig_rel = unsafe {
        if *(callsite as *const u8) != 0xE8 {
            return false;
        }
        let rel = std::ptr::read_unaligned((callsite + 1) as *const i32);
        let actual = ((callsite + 5) as isize + rel as isize) as usize;
        if actual != orig_target {
            return false;
        }
        rel
    };

    let Some(stub_addr) = alloc_near(callsite, 4096) else {
        return false;
    };
    let stub = build_post_call_stub(orig_target, sky_cam_post_update as *const () as usize);
    let new_rel = (stub_addr as isize) - ((callsite + 5) as isize);
    let Ok(new_rel32) = i32::try_from(new_rel) else {
        return false;
    };

    CAM_MAT_ADDR.store(game_base + CAM_MAT_BASE, Ordering::Release);
    ORIG_REL32.store(orig_rel, Ordering::Release);

    // SAFETY: writes the executable stub and redirects only the CALL rel32.
    unsafe {
        std::ptr::copy_nonoverlapping(stub.as_ptr(), stub_addr as *mut u8, stub.len());
        let mut old = 0u32;
        if VirtualProtect(stub_addr as *mut c_void, 4096, PAGE_EXECUTE_READ, &mut old) == 0 {
            return false;
        }
        FlushInstructionCache(GetCurrentProcess(), stub_addr as *const c_void, stub.len());

        let mut old_cs = 0u32;
        if VirtualProtect(callsite as *mut c_void, 8, PAGE_EXECUTE_READWRITE, &mut old_cs) == 0 {
            return false;
        }
        std::ptr::write_unaligned((callsite + 1) as *mut i32, new_rel32);
        let mut _dummy = 0u32;
        VirtualProtect(callsite as *mut c_void, 8, old_cs, &mut _dummy);
        FlushInstructionCache(GetCurrentProcess(), callsite as *const c_void, 8);
        CALLSITE_ADDR.store(callsite, Ordering::Release);
    }
    true
}

/// Turns the sky camera off and restores the original `rel32` (hot reload safe).
pub fn uninstall() {
    SKY_ACTIVE.store(false, Ordering::Release);
    let callsite = CALLSITE_ADDR.swap(0, Ordering::AcqRel);
    if callsite != 0 {
        let orig_rel = ORIG_REL32.load(Ordering::Acquire);
        // SAFETY: restores exactly the original rel32 validated on install.
        unsafe {
            let mut old = 0u32;
            if VirtualProtect(callsite as *mut c_void, 8, PAGE_EXECUTE_READWRITE, &mut old) != 0 {
                std::ptr::write_unaligned((callsite + 1) as *mut i32, orig_rel);
                let mut _dummy = 0u32;
                VirtualProtect(callsite as *mut c_void, 8, old, &mut _dummy);
                FlushInstructionCache(GetCurrentProcess(), callsite as *const c_void, 8);
            }
        }
    }
}

fn set_sky_override(pos: Option<[f32; 3]>) {
    match pos {
        Some(p) if p.iter().all(|v| v.is_finite() && v.abs() < 80_000.0) => {
            SKY_POS_X.store(p[0].to_bits(), Ordering::Relaxed);
            SKY_POS_Y.store(p[1].to_bits(), Ordering::Relaxed);
            SKY_POS_Z.store(p[2].to_bits(), Ordering::Relaxed);
            SKY_ACTIVE.store(true, Ordering::Release);
        }
        _ => {
            SKY_ACTIVE.store(false, Ordering::Release);
        }
    }
}

/// Lock-free callback executed right after the 3D engine camera update.
extern "system" fn sky_cam_post_update() {
    if !SKY_ACTIVE.load(Ordering::Acquire) {
        return;
    }
    let cam_mat = CAM_MAT_ADDR.load(Ordering::Acquire);
    if cam_mat <= 0x10000 {
        return;
    }
    let pos = [
        f32::from_bits(SKY_POS_X.load(Ordering::Relaxed)),
        f32::from_bits(SKY_POS_Y.load(Ordering::Relaxed)),
        f32::from_bits(SKY_POS_Z.load(Ordering::Relaxed)),
    ];
    if !pos.iter().all(|v| v.is_finite() && v.abs() < 80_000.0) {
        return;
    }
    // Orthonormal basis looking straight down (GTA Switch Cam style: pitch ~ -82 degrees)
    let right = [1.0f32, 0.0, 0.0, 0.0];
    let forward = [0.0f32, 0.14, -0.990_15, 0.0];
    let up = [0.0f32, 0.990_15, 0.14, 0.0];
    let packed = pack_sector_pos(pos);
    // SAFETY: `cam_mat` is `g_RenderedCamFrame`, validated on build 1.0.2.1.
    unsafe {
        std::ptr::write_volatile(cam_mat as *mut [f32; 4], right);
        std::ptr::write_volatile((cam_mat + 0x10) as *mut [f32; 4], forward);
        std::ptr::write_volatile((cam_mat + 0x20) as *mut [f32; 4], up);
        std::ptr::write_volatile((cam_mat + 0x30) as *mut [u32; 4], packed);
    }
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
            // SAFETY: reserves an executable page near the callsite for the rel32.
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

/// x86-64 stub: calls `orig_fn`, preserves `rax`, calls `post_fn` and returns.
fn build_post_call_stub(orig_fn: usize, post_fn: usize) -> Vec<u8> {
    let mut c = Vec::with_capacity(64);
    // sub rsp, 0x28
    c.extend([0x48, 0x83, 0xEC, 0x28]);
    // mov rax, orig_fn; call rax
    c.extend([0x48, 0xB8]);
    c.extend((orig_fn as u64).to_le_bytes());
    c.extend([0xFF, 0xD0]);
    // push rax; sub rsp, 0x20 (aligns the stack to 16 bytes keeping the shadow space)
    c.push(0x50);
    c.extend([0x48, 0x83, 0xEC, 0x20]);
    // mov rax, post_fn; call rax
    c.extend([0x48, 0xB8]);
    c.extend((post_fn as u64).to_le_bytes());
    c.extend([0xFF, 0xD0]);
    // add rsp, 0x20; pop rax; add rsp, 0x28; ret
    c.extend([0x48, 0x83, 0xC4, 0x20]);
    c.push(0x58);
    c.extend([0x48, 0x83, 0xC4, 0x28]);
    c.push(0xC3);
    c
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkyPhase {
    Ascending,
    WaitingHost,
    FlyingToHost,
    SettlingWorld,
    Descending,
}

/// State machine for the sky swap animation when entering a Co-op room.
pub struct SkyTransition {
    pub phase: SkyPhase,
    pub room_label: String,
    pub start_pos: [f32; 3],
    pub target_pos: Option<[f32; 3]>,
    pub phase_started: Instant,
    pub started_at: Instant,
    pub world_synced: bool,
}

impl SkyTransition {
    pub fn start(start_pos: [f32; 3], room_label: String, now: Instant) -> Self {
        set_sky_override(Some([start_pos[0], start_pos[1], start_pos[2] + 35.0]));
        Self {
            phase: SkyPhase::Ascending,
            room_label,
            start_pos,
            target_pos: None,
            phase_started: now,
            started_at: now,
            world_synced: false,
        }
    }

    pub fn banner_text(&self) -> String {
        match self.phase {
            SkyPhase::Ascending => format!("RISING TO THE SKY... JOINING [{}]", self.room_label),
            SkyPhase::WaitingHost => format!(
                "CONNECTED TO [{}]; WAITING FOR HOST SIGNAL...",
                self.room_label
            ),
            SkyPhase::FlyingToHost => {
                format!("FLYING TO HOST IN [{}]; SYNCING WORLD...", self.room_label)
            }
            SkyPhase::SettlingWorld => {
                format!("LOADING AREA AND CHARACTER IN [{}]...", self.room_label)
            }
            SkyPhase::Descending => format!("DESCENDING TO [{}] WORLD!", self.room_label),
        }
    }

    /// Updates the cinematic camera. Returns `true` when the transition finished (may be removed).
    pub fn tick(
        &mut self,
        now: Instant,
        host_pos: Option<[f32; 3]>,
        world_synced: bool,
    ) -> bool {
        if let Some(hp) = host_pos {
            self.target_pos = Some(hp);
        }
        if world_synced {
            self.world_synced = true;
        }

        let elapsed_phase = now.duration_since(self.phase_started).as_secs_f32();

        match self.phase {
            SkyPhase::Ascending => {
                // 3 classic climb steps ("Zoom Out"): +35m -> +115m -> +290m
                let alt = if elapsed_phase < 0.45 {
                    35.0
                } else if elapsed_phase < 0.90 {
                    115.0
                } else {
                    290.0
                };
                set_sky_override(Some([
                    self.start_pos[0],
                    self.start_pos[1],
                    self.start_pos[2] + alt,
                ]));
                if elapsed_phase >= 1.40 {
                    self.phase = if self.target_pos.is_some() {
                        SkyPhase::FlyingToHost
                    } else {
                        SkyPhase::WaitingHost
                    };
                    self.phase_started = now;
                }
                false
            }
            SkyPhase::WaitingHost => {
                // Floats smoothly in the clouds (+290m) waiting for a Host packet (safe timeout: 12s)
                let sway = (elapsed_phase * 0.6).sin() * 4.0;
                set_sky_override(Some([
                    self.start_pos[0] + sway,
                    self.start_pos[1],
                    self.start_pos[2] + 290.0,
                ]));
                if self.target_pos.is_some() {
                    self.phase = SkyPhase::FlyingToHost;
                    self.phase_started = now;
                } else if now.duration_since(self.started_at) >= Duration::from_secs(12) {
                    // Safe timeout: descends back without ever getting stuck in the sky
                    self.target_pos = Some(self.start_pos);
                    self.phase = SkyPhase::Descending;
                    self.phase_started = now;
                }
                false
            }
            SkyPhase::FlyingToHost => {
                let dst = self.target_pos.unwrap_or(self.start_pos);
                let dur = 1.6f32;
                let t = (elapsed_phase / dur).clamp(0.0, 1.0);
                // Gentle smoothstep through the clouds
                let s = t * t * (3.0 - 2.0 * t);
                let x = self.start_pos[0] + (dst[0] - self.start_pos[0]) * s;
                let y = self.start_pos[1] + (dst[1] - self.start_pos[1]) * s;
                let z = self.start_pos[2] + (dst[2] - self.start_pos[2]) * s + 290.0;
                set_sky_override(Some([x, y, z]));
                if t >= 1.0 {
                    self.phase = SkyPhase::SettlingWorld;
                    self.phase_started = now;
                }
                false
            }
            SkyPhase::SettlingWorld => {
                // Holds 1.2s above the Host so texture/building streaming and the swap finish
                let dst = self.target_pos.unwrap_or(self.start_pos);
                set_sky_override(Some([dst[0], dst[1], dst[2] + 290.0]));
                if (self.world_synced && elapsed_phase >= 1.2) || elapsed_phase >= 3.5 {
                    self.phase = SkyPhase::Descending;
                    self.phase_started = now;
                }
                false
            }
            SkyPhase::Descending => {
                // 3 classic dives ("Zoom In"): +290m -> +115m -> +32m -> releases the camera!
                let dst = self.target_pos.unwrap_or(self.start_pos);
                if elapsed_phase < 0.45 {
                    set_sky_override(Some([dst[0], dst[1], dst[2] + 115.0]));
                    false
                } else if elapsed_phase < 0.90 {
                    set_sky_override(Some([dst[0], dst[1], dst[2] + 32.0]));
                    false
                } else if elapsed_phase < 1.25 {
                    let frac = (elapsed_phase - 0.90) / 0.35;
                    let alt = 32.0 * (1.0 - frac) + 3.0 * frac;
                    set_sky_override(Some([dst[0], dst[1], dst[2] + alt]));
                    false
                } else {
                    set_sky_override(None);
                    true
                }
            }
        }
    }

    pub fn cancel() {
        set_sky_override(None);
    }
}
