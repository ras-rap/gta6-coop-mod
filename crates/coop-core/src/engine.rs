//! Safe access layer to memory and native functions of build `1.0.2.1`
//! (`game_scarlett_master.exe`), with every ABI verified (sector-packed pos,
//! `CEntity::SetMatrix` vtable+0x170, `PedCreationParams` 0x180, `is_model_loaded_by_id`, etc.).

use crate::rvas::Rvas;
use coop_proto::{EntitySnap, Protag, eflags, ekind, speech_cat};
use std::ffi::c_void;
use std::time::{Duration, Instant};

const MIN_USER_PTR: usize = 0x0000_0000_0001_0000;
const MAX_USER_PTR: usize = 0x0000_7FFF_FFFF_0000;
const INVALID_MODEL_ID: u32 = 0x003F_FFFF;

#[repr(C, align(16))]
#[derive(Clone, Copy)]
struct Vec4A([f32; 4]);

/// Script handle aligned to 16 bytes (`[u64; 2]`) required by `vmovdqa` in the Task natives.
#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, Default)]
pub struct ScriptHandle(pub [u64; 2]);

impl ScriptHandle {
    #[inline]
    pub fn is_valid(self) -> bool {
        self.0[0] != 0 || self.0[1] != 0
    }
}

const _: () = assert!(std::mem::align_of::<ScriptHandle>() == 16);

#[derive(Debug, Clone, Copy)]
pub struct EntityBasis {
    pub right: [f32; 3],
    pub fwd: [f32; 3],
    pub up: [f32; 3],
    pub pos: [f32; 3],
}

#[derive(Debug, Clone, Copy)]
pub struct LocoState {
    pub issued_at: Instant,
    pub last_goal: [f32; 3],
    pub last_mbr: f32,
    pub stuck_since: Option<Instant>,
}

#[repr(C, align(16))]
#[derive(Clone, Copy)]
struct Mat44([f32; 16]);

#[repr(C, align(16))]
#[derive(Clone, Copy)]
struct Mat34V {
    right: [f32; 4],
    forward: [f32; 4],
    up: [f32; 4],
    pos_packed: [u32; 4],
}

#[repr(C, align(16))]
#[derive(Clone, Copy)]
struct PedCreationParams {
    raw: [u8; 0x180],
}

#[repr(C, align(16))]
#[derive(Clone, Copy)]
struct ObjectCreationParams {
    raw: [u8; 0x100],
}

impl Default for ObjectCreationParams {
    fn default() -> Self {
        Self { raw: [0u8; 0x100] }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct MetaPedOutfitHandle {
    outfit_hash: u32,
    metaped_key: u32,
    flags: u32,
}

#[repr(C, align(16))]
#[derive(Clone, Copy, Default)]
struct AlignedZero32([u64; 4]);

impl Default for PedCreationParams {
    fn default() -> Self {
        Self { raw: [0u8; 0x180] }
    }
}

#[inline]
pub fn is_valid_ptr(p: usize) -> bool {
    (MIN_USER_PTR..MAX_USER_PTR).contains(&p) && (p & 0x7) == 0
}

#[inline]
unsafe fn rd<T: Copy>(addr: usize) -> T {
    // SAFETY: the caller guarantees a valid pointer inside the game address space.
    unsafe { std::ptr::read_unaligned(addr as *const T) }
}

unsafe extern "system" {
    fn ReadProcessMemory(
        proc_h: *mut c_void,
        base: *const c_void,
        buf: *mut c_void,
        size: usize,
        read: *mut usize,
    ) -> i32;
    fn GetCurrentProcess() -> *mut c_void;
}

/// Read that fails instead of crashing the game (used only in vehicle diagnostics).
fn read_guarded(addr: usize, len: usize) -> Option<Vec<u8>> {
    if !(MIN_USER_PTR..MAX_USER_PTR).contains(&addr) {
        return None;
    }
    let mut buf = vec![0u8; len];
    let mut got = 0usize;
    // SAFETY: ReadProcessMemory on our own process returns an error on an invalid page.
    let ok = unsafe {
        ReadProcessMemory(
            GetCurrentProcess(),
            addr as *const c_void,
            buf.as_mut_ptr().cast(),
            len,
            &mut got,
        )
    };
    (ok != 0 && got == len).then_some(buf)
}

fn read_guarded_u64(addr: usize) -> Option<u64> {
    read_guarded(addr, 8).map(|b| u64::from_le_bytes(b.try_into().unwrap()))
}

#[inline]
unsafe fn wr<T: Copy>(addr: usize, val: T) {
    // SAFETY: the caller guarantees a writable address on the main thread.
    unsafe { std::ptr::write_unaligned(addr as *mut T, val) }
}

/// Decodes the 32m sector position format of RAGE 9 (`[lx, ly, z, sec_x|sec_y<<16]`).
#[inline]
pub fn unpack_sector_pos(raw: [u32; 4]) -> [f32; 3] {
    let lx = f32::from_bits(raw[0]);
    let ly = f32::from_bits(raw[1]);
    let z = f32::from_bits(raw[2]);
    let sec_x = (raw[3] & 0xFFFF) as u16 as i16;
    let sec_y = ((raw[3] >> 16) & 0xFFFF) as u16 as i16;
    [
        lx + f32::from(sec_x) * 32.0,
        ly + f32::from(sec_y) * 32.0,
        z,
    ]
}

/// Encodes `[world_x, world_y, world_z]` into the 32m sector format of RAGE 9.
#[inline]
pub fn pack_sector_pos(world: [f32; 3]) -> [u32; 4] {
    let sec_x = (world[0] / 32.0).floor().clamp(-32000.0, 32000.0) as i16;
    let sec_y = (world[1] / 32.0).floor().clamp(-32000.0, 32000.0) as i16;
    let lx = world[0] - f32::from(sec_x) * 32.0;
    let ly = world[1] - f32::from(sec_y) * 32.0;
    let packed_sec = u32::from(sec_x as u16) | (u32::from(sec_y as u16) << 16);
    [lx.to_bits(), ly.to_bits(), world[2].to_bits(), packed_sec]
}

#[derive(Debug, Clone, Copy, Default)]
pub struct LocalSnapshot {
    pub ped_ptr: usize,
    pub veh_ptr: usize,
    pub pos: [f32; 3],
    pub heading: f32,
    pub hp: f32,
    pub max_hp: f32,
    pub wanted: u8,
    pub weapon_hash: u32,
    pub veh_model: u64,
    pub veh_pos: [f32; 3],
    pub veh_heading: f32,
    pub siren_on: bool,
    pub clock_hour: u8,
    pub clock_min: u8,
    pub weather_hash: u32,
    pub time_scale: f32,
    pub in_mission: bool,
    pub protag: Protag,
}

pub struct GameEngine {
    pub base: usize,
    pub rvas: Rvas,
    saved_ped_density: Option<[f32; 6]>,
    saved_veh_density: Option<[f32; 2]>,
    stream_token_buf: [u32; 8],
}

impl GameEngine {
    pub fn new(base: usize, rvas: Rvas) -> Self {
        Self {
            base,
            rvas,
            saved_ped_density: None,
            saved_veh_density: None,
            stream_token_buf: [0; 8],
        }
    }

    #[inline]
    pub fn is_paused(&self) -> bool {
        // SAFETY: boolean/u32 global of build 1.0.2.1.
        unsafe { rd::<u8>(self.base + self.rvas.g_is_game_paused) != 0 }
    }

    #[inline]
    pub fn local_player_ped(&self) -> usize {
        // SAFETY: pointer global of the local CPed.
        let p = unsafe { rd::<usize>(self.base + self.rvas.local_player_ped) };
        if is_valid_ptr(p) { p } else { 0 }
    }

    #[inline]
    pub fn current_vehicle(&self) -> usize {
        // SAFETY: pointer global of the current CVehicle.
        let p = unsafe { rd::<usize>(self.base + self.rvas.current_vehicle) };
        if is_valid_ptr(p) { p } else { 0 }
    }

    /// Checks in O(1) whether the pointer is still alive in `ped_pool` or `vehicle_pool`.
    pub fn is_entity_live_in_pool(&self, pool_rva: usize, target: usize) -> bool {
        if !is_valid_ptr(target) {
            return false;
        }
        // SAFETY: read of the fwBasePool header.
        unsafe {
            let pool = rd::<usize>(self.base + pool_rva);
            if !is_valid_ptr(pool) {
                return false;
            }
            let storage = rd::<usize>(pool + self.rvas.pool_storage);
            let elem_size = rd::<u32>(pool + self.rvas.pool_elem_size) as usize;
            let max_count = rd::<u32>(pool + self.rvas.pool_max_count) as usize;
            let flags_ptr = rd::<usize>(pool + self.rvas.pool_flags);
            if !is_valid_ptr(storage)
                || !is_valid_ptr(flags_ptr)
                || !(64..=32_768).contains(&elem_size)
                || max_count == 0
                || max_count > 32_768
            {
                return false;
            }
            if target < storage {
                return false;
            }
            let off = target - storage;
            if !off.is_multiple_of(elem_size) {
                return false;
            }
            let idx = off / elem_size;
            if idx >= max_count {
                return false;
            }
            let valid_mask = rd::<u32>(pool + 0x30);
            let fl = rd::<u32>(flags_ptr + idx * 4);
            if valid_mask != 0 {
                (fl & valid_mask) == valid_mask
            } else {
                fl != 0
            }
        }
    }

    pub fn is_ped_live(&self, ped: usize) -> bool {
        self.is_entity_live_in_pool(self.rvas.ped_pool, ped)
    }

    pub fn is_vehicle_live(&self, veh: usize) -> bool {
        self.is_entity_live_in_pool(self.rvas.vehicle_pool, veh)
    }

    pub fn is_object_live(&self, obj: usize) -> bool {
        self.is_entity_live_in_pool(self.rvas.object_pool, obj)
    }

    pub fn entity_pos_heading(&self, ent: usize) -> Option<([f32; 3], f32)> {
        if !is_valid_ptr(ent) {
            return None;
        }
        // SAFETY: offsets validated in rvas.json (ped_pos_packed=0x70, ped_forward_vec=0x50).
        unsafe {
            let raw_pos = [
                rd::<u32>(ent + self.rvas.ped_pos_packed),
                rd::<u32>(ent + self.rvas.ped_pos_packed + 4),
                rd::<u32>(ent + self.rvas.ped_pos_packed + 8),
                rd::<u32>(ent + self.rvas.ped_pos_packed + 12),
            ];
            let pos = unpack_sector_pos(raw_pos);
            if !pos.iter().all(|v| v.is_finite()) {
                return None;
            }
            let fx = rd::<f32>(ent + self.rvas.ped_forward_vec);
            let fy = rd::<f32>(ent + self.rvas.ped_forward_vec + 4);
            let h = (-fx).atan2(fy);
            Some((pos, if h.is_finite() { h } else { 0.0 }))
        }
    }

    /// Reads the orthonormal vectors `(right, forward, up, pos)` of any `CEntity*`.
    pub fn entity_basis_and_pos(&self, ent: usize) -> Option<EntityBasis> {
        if !is_valid_ptr(ent) {
            return None;
        }
        // SAFETY: verified offsets (`ped_right_vec=0x40`, `ped_forward_vec=0x50`, `ped_up_vec=0x60`, `ped_pos_packed=0x70`).
        unsafe {
            let right = [
                rd::<f32>(ent + self.rvas.ped_right_vec),
                rd::<f32>(ent + self.rvas.ped_right_vec + 4),
                rd::<f32>(ent + self.rvas.ped_right_vec + 8),
            ];
            let fwd = [
                rd::<f32>(ent + self.rvas.ped_forward_vec),
                rd::<f32>(ent + self.rvas.ped_forward_vec + 4),
                rd::<f32>(ent + self.rvas.ped_forward_vec + 8),
            ];
            let up = [
                rd::<f32>(ent + self.rvas.ped_up_vec),
                rd::<f32>(ent + self.rvas.ped_up_vec + 4),
                rd::<f32>(ent + self.rvas.ped_up_vec + 8),
            ];
            let raw_pos = [
                rd::<u32>(ent + self.rvas.ped_pos_packed),
                rd::<u32>(ent + self.rvas.ped_pos_packed + 4),
                rd::<u32>(ent + self.rvas.ped_pos_packed + 8),
                rd::<u32>(ent + self.rvas.ped_pos_packed + 12),
            ];
            let pos = unpack_sector_pos(raw_pos);
            if !right.iter().all(|v| v.is_finite())
                || !fwd.iter().all(|v| v.is_finite())
                || !up.iter().all(|v| v.is_finite())
                || !pos.iter().all(|v| v.is_finite())
            {
                return None;
            }
            Some(EntityBasis {
                right,
                fwd,
                up,
                pos,
            })
        }
    }

    /// Resolves the 16-byte aligned `ScriptHandle` for Task calls on the main thread.
    pub fn get_script_handle(&self, ent: usize) -> Option<ScriptHandle> {
        if !is_valid_ptr(ent) || self.rvas.get_script_handle_for_entity == 0 {
            return None;
        }
        let mut handle = ScriptHandle::default();
        // SAFETY: verified ABI `GetScriptHandleForEntity(CEntity*, *mut ScriptHandle, mode=2)`.
        unsafe {
            let f: extern "system" fn(u64, *mut ScriptHandle, u32) =
                std::mem::transmute(self.base + self.rvas.get_script_handle_for_entity);
            f(ent as u64, &mut handle, 2);
        }
        handle.is_valid().then_some(handle)
    }

    /// Issues `TASK_FOLLOW_TO_OFFSET_OF_ENTITY` on the main thread: the RAGE 9 engine animates
    /// walking (`1.0`), trotting (`2.0`) and running (`3.0`) with real leg physics and avoidance!
    pub fn issue_task_follow_offset(
        &self,
        ped: usize,
        leader: usize,
        offset_local: [f32; 3],
        move_blend_ratio: f32,
        stop_range: f32,
    ) -> bool {
        if self.rvas.task_follow_to_offset == 0
            || ped == leader
            || !self.is_ped_live(ped)
            || !self.is_ped_live(leader)
            || !offset_local.iter().all(|v| v.is_finite())
        {
            return false;
        }
        let (Some(ped_h), Some(ldr_h)) =
            (self.get_script_handle(ped), self.get_script_handle(leader))
        else {
            return false;
        };
        let off_v = Vec4A([offset_local[0], offset_local[1], offset_local[2], 0.0]);
        let mbr = move_blend_ratio.clamp(1.0, 3.0);
        let sr = stop_range.clamp(0.3, 4.0);
        // SAFETY: verified 8-arg ABI `TASK_FOLLOW_TO_OFFSET_OF_ENTITY(&ped_h, &ldr_h, &Vec4A, mbr, -1, stop_range, 1, 0)`.
        unsafe {
            let f: extern "system" fn(
                *const ScriptHandle,
                *const ScriptHandle,
                *const Vec4A,
                f32,
                i32,
                f32,
                u8,
                u8,
            ) = std::mem::transmute(self.base + self.rvas.task_follow_to_offset);
            f(&ped_h, &ldr_h, &off_v, mbr, -1, sr, 1, 0);
        }
        true
    }

    /// Issues `TASK_COMBAT_PED` on the main thread so guards/enemies chase and fight.
    pub fn issue_task_combat_ped(&self, ped: usize, target: usize) -> bool {
        if self.rvas.task_combat_ped == 0
            || ped == target
            || !self.is_ped_live(ped)
            || !self.is_ped_live(target)
        {
            return false;
        }
        let (Some(ped_h), Some(tgt_h)) =
            (self.get_script_handle(ped), self.get_script_handle(target))
        else {
            return false;
        };
        // SAFETY: verified 6-arg ABI `TASK_COMBAT_PED(&ped_h, &tgt_h, 0, 16, 120000, 0)`.
        unsafe {
            let f: extern "system" fn(
                *const ScriptHandle,
                *const ScriptHandle,
                u32,
                u32,
                i32,
                u32,
            ) = std::mem::transmute(self.base + self.rvas.task_combat_ped);
            f(&ped_h, &tgt_h, 0, 16, 120_000, 0);
        }
        true
    }

    #[allow(dead_code)]
    pub fn clear_ped_tasks_native(&self, ped: usize) {
        if !self.is_ped_live(ped) || self.rvas.clear_ped_tasks == 0 {
            return;
        }
        // SAFETY: verified ABI `clear_ped_tasks(ped: u64)`.
        unsafe {
            let f: extern "system" fn(u64) =
                std::mem::transmute(self.base + self.rvas.clear_ped_tasks);
            f(ped as u64);
        }
    }

    /// Drives any remote ped or replicated NPC to `target_pos` using native locomotion
    /// (`TASK_FOLLOW_TO_OFFSET_OF_ENTITY` projected into the local space of `anchor_ped`),
    /// removing the "drag/slide" effect and animating real steps/trot/run!
    #[allow(clippy::too_many_arguments)]
    pub fn drive_ped_to_world_pos(
        &self,
        ped: usize,
        anchor_ped: usize,
        target_pos: [f32; 3],
        vel: [f32; 3],
        heading: f32,
        loco: &mut Option<LocoState>,
        now: Instant,
    ) {
        if !self.is_ped_live(ped) {
            return;
        }
        let Some((cur_pos, _)) = self.entity_pos_heading(ped) else {
            self.move_ped(ped, target_pos, [0.0; 3], heading, true);
            *loco = None;
            return;
        };

        let dx = target_pos[0] - cur_pos[0];
        let dy = target_pos[1] - cur_pos[1];
        let dz = target_pos[2] - cur_pos[2];
        let err_xy = dx.hypot(dy);
        let err_3d = (dx * dx + dy * dy + dz * dz).sqrt();

        // Recovery teleport only for long jumps (> 18 m) or height drops (> 6 m)
        if err_3d > 18.0 || dz.abs() > 6.0 {
            let grounded = self.snap_ped_pos_to_ground(target_pos);
            self.move_ped(ped, grounded, [0.0; 3], heading, true);
            *loco = None;
            return;
        }

        // Anti-stuck recovery (e.g.: pinned behind a wall > 6 m for more than 3.5 s)
        if let Some(st) = loco.as_mut() {
            if err_xy > 6.0 {
                let stuck_t = st.stuck_since.get_or_insert(now);
                if now.duration_since(*stuck_t) > Duration::from_millis(3500) {
                    let grounded = self.snap_ped_pos_to_ground(target_pos);
                    self.move_ped(ped, grounded, [0.0; 3], heading, true);
                    *loco = None;
                    return;
                }
            } else {
                st.stuck_since = None;
            }
        }

        let speed = vel[0].hypot(vel[1]);
        // Already at the destination and the target is standing still -> let the ped stop naturally on foot
        if err_xy < 0.75 && speed < 0.35 {
            return;
        }

        // Projects the destination (with a light "carrot" lead so it does not brake) into the local space of anchor_ped
        let Some(EntityBasis {
            right,
            fwd,
            up,
            pos: apos,
        }) = self.entity_basis_and_pos(anchor_ped)
        else {
            return;
        };
        let lead_s = if speed > 0.6 { 0.45 } else { 0.0 };
        let lead_x = (vel[0] * lead_s).clamp(-3.0, 3.0);
        let lead_y = (vel[1] * lead_s).clamp(-3.0, 3.0);
        let goal = [
            target_pos[0] + lead_x,
            target_pos[1] + lead_y,
            target_pos[2],
        ];

        let mbr = if err_xy > 4.5 || speed >= 4.2 {
            3.0
        } else if err_xy > 2.0 || speed >= 1.9 {
            2.1
        } else {
            1.2
        };

        let should_issue = match loco {
            None => true,
            Some(st) => {
                let elapsed = now.duration_since(st.issued_at);
                let goal_shift = dist_sq(goal, st.last_goal).sqrt();
                elapsed >= Duration::from_millis(320)
                    || goal_shift > 1.2
                    || (mbr - st.last_mbr).abs() > 0.6
            }
        };

        if should_issue {
            let d = [goal[0] - apos[0], goal[1] - apos[1], goal[2] - apos[2]];
            let off_local = [
                d[0] * right[0] + d[1] * right[1] + d[2] * right[2],
                d[0] * fwd[0] + d[1] * fwd[1] + d[2] * fwd[2],
                d[0] * up[0] + d[1] * up[1] + d[2] * up[2],
            ];
            if self.issue_task_follow_offset(ped, anchor_ped, off_local, mbr, 0.55) {
                let prev_stuck = loco.and_then(|s| s.stuck_since);
                *loco = Some(LocoState {
                    issued_at: now,
                    last_goal: goal,
                    last_mbr: mbr,
                    stuck_since: prev_stuck,
                });
            }
        }
    }

    pub fn entity_model_hash64(&self, ent: usize) -> u64 {
        if !is_valid_ptr(ent) {
            return 0;
        }
        // SAFETY: entity_model_info_off=0x20 -> model_info_hash64_off=0x60.
        unsafe {
            let mi = rd::<usize>(ent + self.rvas.entity_model_info_off);
            if !is_valid_ptr(mi) {
                return 0;
            }
            rd::<u64>(mi + self.rvas.model_info_hash64_off)
        }
    }

    pub fn ped_health(&self, ped: usize) -> (f32, f32) {
        if !is_valid_ptr(ped) {
            return (0.0, 100.0);
        }
        // SAFETY: verified ABI `get_ped_health_comp(ped: u64, create: u8) -> u64`.
        unsafe {
            let f: extern "system" fn(u64, u8) -> u64 =
                std::mem::transmute(self.base + self.rvas.get_ped_health_comp);
            let comp = f(ped as u64, 0) as usize;
            if !is_valid_ptr(comp) {
                return (100.0, 100.0);
            }
            let cur = rd::<f32>(comp + self.rvas.health_comp_cur_off);
            let max = rd::<f32>(comp + self.rvas.health_comp_max_off);
            (
                if cur.is_finite() { cur } else { 100.0 },
                if max.is_finite() && max > 1.0 {
                    max
                } else {
                    100.0
                },
            )
        }
    }

    pub fn set_ped_health(&self, ped: usize, hp: f32) {
        if !self.is_ped_live(ped) {
            return;
        }
        // SAFETY: verified ABI `get_ped_health_comp(ped, 0)` + `health_comp_set_health(hc, hp, 0)`.
        unsafe {
            let get_comp: extern "system" fn(u64, u8) -> u64 =
                std::mem::transmute(self.base + self.rvas.get_ped_health_comp);
            let comp = get_comp(ped as u64, 0) as usize;
            if is_valid_ptr(comp) {
                let set_hp: extern "system" fn(u64, f32, u32) =
                    std::mem::transmute(self.base + self.rvas.health_comp_set_health);
                set_hp(comp as u64, hp.max(0.0), 0);
            }
        }
    }

    pub fn ped_current_weapon(&self, _ped: usize) -> u32 {
        crate::script_bridge::local_status().weapon
    }

    /// Gives and equips a real weapon in the hand of any `CPed*` directly on the main thread
    /// (`give_weapon_inner` + `equip_ped_weapon`, without depending on `scrThread`).
    pub fn give_and_equip_weapon(&self, ped: usize, weapon_hash: u32) {
        if weapon_hash == 0 || !self.is_ped_live(ped) {
            return;
        }
        // SAFETY: ABIs verified on build 1.0.2.1 (`arm_ped_with_weapon`).
        unsafe {
            if self.rvas.give_weapon_inner != 0 {
                let mut out_tx: u32 = 0;
                let cb1 = [0u64; 8];
                let cb2 = [0u64; 8];
                let give_inner: extern "system" fn(
                    *mut u32,
                    u64,
                    u32,
                    u32,
                    u8,
                    *const [u64; 8],
                    *const [u64; 8],
                ) = std::mem::transmute(self.base + self.rvas.give_weapon_inner);
                give_inner(
                    &mut out_tx,
                    ped as u64,
                    weapon_hash,
                    self.rvas.weapon_add_reason,
                    0,
                    &cb1,
                    &cb2,
                );
            }
            if self.rvas.equip_ped_weapon != 0 {
                let equip: extern "system" fn(u64, u32, u8, u8, u8, u8, u8) =
                    std::mem::transmute(self.base + self.rvas.equip_ped_weapon);
                equip(ped as u64, weapon_hash, 1, 0, 1, 1, 0);
            }
        }
    }

    /// Checks live whether the `ped` is talking (ambient speech active).
    pub fn is_ped_speaking(&self, ped: usize) -> bool {
        if !self.is_ped_live(ped) || self.rvas.audio_is_ambient_speech_playing == 0 {
            return false;
        }
        // SAFETY: verified ABI `audio_is_ambient_speech_playing(ped: u64) -> u8`.
        unsafe {
            let f: extern "system" fn(u64) -> u8 =
                std::mem::transmute(self.base + self.rvas.audio_is_ambient_speech_playing);
            f(ped as u64) != 0
        }
    }

    /// Plays real RAGE 9 engine voice/speech on any `CPed*` (Jason, Lucia or any NPC!):
    /// greet, taunt, curse, insult, celebrate, scared, thank, say goodbye.
    pub fn play_ped_speech(&self, ped: usize, category: u8) -> bool {
        if !self.is_ped_live(ped)
            || self.rvas.speech_req_init == 0
            || self.rvas.speech_play_ped_direct == 0
        {
            return false;
        }
        let speech_hash = match category {
            speech_cat::GREET => self.rvas.speech_hash_greet,
            speech_cat::FRIENDLY => self.rvas.speech_hash_greet_friendly,
            speech_cat::TAUNT => self.rvas.speech_hash_taunt,
            speech_cat::CURSE => self.rvas.speech_hash_curse,
            speech_cat::CHEER => self.rvas.speech_hash_cheer,
            speech_cat::THANKS => self.rvas.speech_hash_thanks,
            speech_cat::SHOCKED => self.rvas.speech_hash_shocked,
            speech_cat::INSULT => self.rvas.speech_hash_insult,
            speech_cat::BYE => self.rvas.speech_hash_bye,
            _ => self.rvas.speech_hash_greet,
        };
        if speech_hash == 0 {
            return false;
        }
        #[repr(C, align(16))]
        struct SpeechReqBuf([u8; 0x1e0]);
        let mut req = SpeechReqBuf([0u8; 0x1e0]);
        // SAFETY: ABI verified on 1.0.2.1 (`play_ped_ambient_speech_real` with dtor + heap_free).
        unsafe {
            let init_fn: extern "system" fn(*mut u8) =
                std::mem::transmute(self.base + self.rvas.speech_req_init);
            init_fn(req.0.as_mut_ptr());

            let params_hash = if self.rvas.speech_params_force != 0 {
                self.rvas.speech_params_force
            } else {
                self.rvas.speech_params_standard
            };
            if params_hash != 0 && self.rvas.speech_req_set_params != 0 {
                let set_params: extern "system" fn(*mut u8, u32) =
                    std::mem::transmute(self.base + self.rvas.speech_req_set_params);
                set_params(req.0.as_mut_ptr(), params_hash);
            }
            req.0[0x130..0x134].copy_from_slice(&speech_hash.to_le_bytes());

            let play_fn: extern "system" fn(u64, *const u8) =
                std::mem::transmute(self.base + self.rvas.speech_play_ped_direct);
            play_fn(ped as u64, req.0.as_ptr());

            if self.rvas.speech_req_dtor_inner != 0 {
                let dtor_inner: extern "system" fn(*mut u8) =
                    std::mem::transmute(self.base + self.rvas.speech_req_dtor_inner);
                dtor_inner(req.0.as_mut_ptr().add(0x120));
            }
            let heap_cap = u16::from_le_bytes([req.0[0xe2], req.0[0xe3]]);
            let heap_ptr = u64::from_le_bytes([
                req.0[0xd8],
                req.0[0xd9],
                req.0[0xda],
                req.0[0xdb],
                req.0[0xdc],
                req.0[0xdd],
                req.0[0xde],
                req.0[0xdf],
            ]);
            if heap_cap != 0 && heap_ptr > 0x10000 && self.rvas.speech_req_heap_free != 0 {
                let free_fn: extern "system" fn(u64) =
                    std::mem::transmute(self.base + self.rvas.speech_req_heap_free);
                free_fn(heap_ptr);
            }
        }
        true
    }

    /// Finds the closest living NPC (up to `max_dist` meters) to react by talking back
    /// when the player curses, taunts or greets!
    pub fn find_nearest_npc_around(
        &self,
        origin: [f32; 3],
        max_dist: f32,
        exclude: &[usize],
    ) -> Option<usize> {
        let mut best: Option<(usize, f32)> = None;
        let max_d2 = max_dist * max_dist;
        self.iter_pool(self.rvas.ped_pool, |ent| {
            if exclude.contains(&ent) {
                return;
            }
            let Some((pos, _)) = self.entity_pos_heading(ent) else {
                return;
            };
            let d2 = dist_sq(origin, pos);
            if d2 > max_d2 {
                return;
            }
            let (hp, _) = self.ped_health(ent);
            if hp <= 0.5 {
                return;
            }
            if best.is_none_or(|(_, bd)| d2 < bd) {
                best = Some((ent, d2));
            }
        });
        best.map(|(ent, _)| ent)
    }

    pub fn set_damage_proof(&self, ent: usize, proof: bool) {
        if !is_valid_ptr(ent) {
            return;
        }
        const GOD_PROOF_FLAGS: [u32; 6] = [0, 1, 2, 3, 5, 6];
        // SAFETY: verified ABI `set_entity_damage_proof(entity: u64, flag: u32, enable: u8)`.
        unsafe {
            let f: extern "system" fn(u64, u32, u8) =
                std::mem::transmute(self.base + self.rvas.set_entity_damage_proof);
            for flag in GOD_PROOF_FLAGS {
                f(ent as u64, flag, u8::from(proof));
            }
        }
    }

    pub fn ped_wanted_level(&self, ped: usize) -> u8 {
        if !is_valid_ptr(ped) {
            return 0;
        }
        // SAFETY: get_wanted_component(ped) -> wanted_level_off (0x5f2c).
        unsafe {
            let f: extern "system" fn(u64) -> u64 =
                std::mem::transmute(self.base + self.rvas.get_wanted_component);
            let comp = f(ped as u64) as usize;
            if !is_valid_ptr(comp) {
                return 0;
            }
            rd::<i32>(comp + self.rvas.wanted_level_off).clamp(0, 6) as u8
        }
    }

    pub fn set_wanted_level(&self, ped: usize, stars: u8) {
        if !is_valid_ptr(ped) {
            return;
        }
        // SAFETY: verified ABI `set_wanted_level(ped: u64, stars: i32, 1, 1, 1)`.
        unsafe {
            let f: extern "system" fn(u64, i32, u8, u8, u8) =
                std::mem::transmute(self.base + self.rvas.set_wanted_level);
            f(ped as u64, stars.min(6) as i32, 1, 1, 1);
        }
    }

    pub fn set_vehicle_siren(&self, veh: usize, on: bool) {
        if !self.is_vehicle_live(veh) {
            return;
        }
        // SAFETY: veh_set_siren(veh, on) on the main thread.
        unsafe {
            let f: extern "system" fn(u64, u8) =
                std::mem::transmute(self.base + self.rvas.veh_set_siren);
            f(veh as u64, u8::from(on));
        }
    }

    pub fn warp_ped_into_vehicle(&self, ped: usize, veh: usize, seat: i32) {
        if !self.is_ped_live(ped) || !self.is_vehicle_live(veh) {
            return;
        }
        self.unlock_vehicle_for_coop(veh);
        // SAFETY: verified ABI `get_ped_seat_warp_comp(ped)` + `warp_ped_into_vehicle(comp, veh, seat, 0x10, -1.0)`.
        unsafe {
            let get_comp: extern "system" fn(u64) -> u64 =
                std::mem::transmute(self.base + self.rvas.get_ped_seat_warp_comp);
            let comp = get_comp(ped as u64) as usize;
            if is_valid_ptr(comp) {
                let warp: extern "system" fn(u64, u64, i32, u64, f32) =
                    std::mem::transmute(self.base + self.rvas.warp_ped_into_vehicle);
                warp(comp as u64, veh as u64, seat, 0x10u64, -1.0);
            }
        }
    }

    /// Checks in which `CVehicle*` the `ped` is currently sitting (via component `0x47`).
    pub fn read_ped_vehicle_ptr(&self, ped: usize) -> Option<usize> {
        if !self.is_ped_live(ped) || self.rvas.get_ped_seat_warp_comp == 0 {
            return None;
        }
        // SAFETY: verified ABI `get_ped_seat_warp_comp(ped)` -> `flags@+0x10 & 0x20`, `veh@+0x898`.
        unsafe {
            let get_comp: extern "system" fn(u64) -> u64 =
                std::mem::transmute(self.base + self.rvas.get_ped_seat_warp_comp);
            let comp = get_comp(ped as u64) as usize;
            if !is_valid_ptr(comp) {
                return None;
            }
            let flags = rd::<u8>(comp + 0x10);
            if (flags & 0x20) == 0 {
                return None;
            }
            let veh = rd::<usize>(comp + 0x898);
            self.is_vehicle_live(veh).then_some(veh)
        }
    }

    /// Resolves the real driver seat index (cars, bikes, boats, helicopters).
    pub fn resolve_driver_seat_idx(&self, veh: usize) -> i32 {
        if !self.is_vehicle_live(veh) || self.rvas.get_veh_seat_mgr == 0 {
            return 0;
        }
        // SAFETY: verified ABI `get_veh_seat_mgr(ent_id) + 0x40 = driver_seat: i8`.
        unsafe {
            let ent_id = rd::<u32>(veh + self.rvas.ped_entity_id);
            if ent_id == 0 {
                return 0;
            }
            let get_sm: extern "system" fn(u32) -> u64 =
                std::mem::transmute(self.base + self.rvas.get_veh_seat_mgr);
            let sm = get_sm(ent_id) as usize;
            if is_valid_ptr(sm) {
                let ds = rd::<i8>(sm + 0x40);
                if (0..=16).contains(&ds) {
                    return i32::from(ds);
                }
            }
        }
        0
    }

    /// Finds the first free PASSENGER seat in the vehicle (skipping the driver and occupied seats).
    pub fn find_free_passenger_seat(&self, veh: usize) -> Option<i32> {
        if !self.is_vehicle_live(veh)
            || self.rvas.get_veh_seat_comp == 0
            || self.rvas.get_num_seats == 0
            || self.rvas.get_ped_in_seat == 0
        {
            return None;
        }
        // SAFETY: ABIs verified on build 1.0.2.1 (`get_veh_seat_comp`, `get_num_seats`, `get_ped_in_seat`).
        unsafe {
            let veh_handle = rd::<u32>(veh + self.rvas.ped_entity_id);
            if (veh_handle & 0x003e_0000) != 0x0004_0000 {
                return None;
            }
            let get_sc: extern "C" fn(u32) -> *mut u8 =
                std::mem::transmute(self.base + self.rvas.get_veh_seat_comp);
            let sc = get_sc(veh_handle);
            if !is_valid_ptr(sc as usize) {
                return None;
            }
            let owner_tagged = (sc.add(0x08) as *const *mut c_void).read_unaligned();
            if owner_tagged.is_null() {
                return None;
            }
            let get_num: extern "C" fn(*mut c_void) -> u8 =
                std::mem::transmute(self.base + self.rvas.get_num_seats);
            let get_ped: extern "C" fn(*mut u8, u32) -> *mut c_void =
                std::mem::transmute(self.base + self.rvas.get_ped_in_seat);
            let num_seats = usize::from(get_num(owner_tagged)).min(16);
            let seat_mgr = sc.add(0x40);
            let driver_seat = i32::from(seat_mgr.cast::<i8>().read_unaligned());
            for seat in 0..num_seats {
                if seat as i32 == driver_seat {
                    continue;
                }
                if get_ped(seat_mgr, seat as u32).is_null() {
                    return Some(seat as i32);
                }
            }
            None
        }
    }

    /// Unlocks the vehicle doors and keeps the engine ready for a ride along in Co-op.
    pub fn unlock_vehicle_for_coop(&self, veh: usize) {
        if !self.is_vehicle_live(veh) {
            return;
        }
        let Some(vh) = self.get_script_handle(veh) else {
            return;
        };
        // SAFETY: `veh_set_lock_flag` flips the bool (`1` = unlocked); `veh_set_engine_bit_220(vh, 1)`.
        unsafe {
            if self.rvas.veh_set_lock_flag != 0 {
                let unlock: extern "system" fn(*const ScriptHandle, u32) =
                    std::mem::transmute(self.base + self.rvas.veh_set_lock_flag);
                unlock(&vh, 1);
            }
            if self.rvas.veh_set_engine_bit_220 != 0 {
                let eng_on: extern "system" fn(*const ScriptHandle, u8) =
                    std::mem::transmute(self.base + self.rvas.veh_set_engine_bit_220);
                eng_on(&vh, 1);
            }
        }
    }

    /// Puts a ped in the DRIVER seat using `set_ped_into_vehicle_direct (0x04c0_3280)`.
    pub fn seat_ped_as_driver(&self, ped: usize, veh: usize) -> bool {
        if !self.is_ped_live(ped) || !self.is_vehicle_live(veh) {
            return false;
        }
        self.unlock_vehicle_for_coop(veh);
        let driver_seat = self.resolve_driver_seat_idx(veh);
        if self.rvas.set_ped_into_vehicle_direct != 0 {
            // SAFETY: verified ABI `set_ped_into_vehicle_direct(ped, veh, find_any_pass=0, seat)`.
            unsafe {
                let set_in: extern "system" fn(u64, u64, u8, i32) =
                    std::mem::transmute(self.base + self.rvas.set_ped_into_vehicle_direct);
                set_in(ped as u64, veh as u64, 0, driver_seat);
            }
            if self.read_ped_vehicle_ptr(ped) == Some(veh) {
                return true;
            }
        }
        self.warp_ped_into_vehicle(ped, veh, driver_seat);
        self.read_ped_vehicle_ptr(ped) == Some(veh)
    }

    /// Puts a ped in the first free PASSENGER seat (never pulls the driver out!).
    /// Returns `Some(seat_idx)` if the ped sat down successfully.
    pub fn seat_ped_in_passenger_seat(&self, ped: usize, veh: usize) -> Option<i32> {
        if !self.is_ped_live(ped) || !self.is_vehicle_live(veh) {
            return None;
        }
        self.unlock_vehicle_for_coop(veh);
        let free_seat = self.find_free_passenger_seat(veh);
        if self.rvas.set_ped_into_vehicle_direct != 0 {
            // SAFETY: `find_any_pass=1` skips the driver seat and picks the first free passenger!
            unsafe {
                let set_in: extern "system" fn(u64, u64, u8, i32) =
                    std::mem::transmute(self.base + self.rvas.set_ped_into_vehicle_direct);
                set_in(ped as u64, veh as u64, 1, 0);
            }
            if self.read_ped_vehicle_ptr(ped) == Some(veh) {
                return Some(free_seat.unwrap_or(1));
            }
        }
        if let Some(seat) = free_seat {
            self.warp_ped_into_vehicle(ped, veh, seat);
            if self.read_ped_vehicle_ptr(ped) == Some(veh) {
                return Some(seat);
            }
        }
        None
    }

    /// Removes the ped from the vehicle using the correct ABI `(comp47, 0x0000_0004_0000_0038)`.
    pub fn detach_ped_from_vehicle(&self, ped: usize) {
        if !self.is_ped_live(ped) {
            return;
        }
        // SAFETY: verified ABI `get_ped_seat_warp_comp(ped)` + `ped_detach_from_vehicle(comp, flags)`.
        unsafe {
            if self.rvas.get_ped_seat_warp_comp != 0 && self.rvas.ped_detach_from_vehicle != 0 {
                let get_comp: extern "system" fn(u64) -> u64 =
                    std::mem::transmute(self.base + self.rvas.get_ped_seat_warp_comp);
                let comp = get_comp(ped as u64) as usize;
                if is_valid_ptr(comp) {
                    let flags10 = rd::<u32>(comp + 0x10);
                    if (flags10 & 0x20) != 0 {
                        let detach: extern "system" fn(u64, u64) =
                            std::mem::transmute(self.base + self.rvas.ped_detach_from_vehicle);
                        detach(comp as u64, 0x0000_0004_0000_0038u64);
                    }
                }
            }
        }
    }

    /// Synchronous raycast on the world physics (`worldprobe_raycast_sync 0x0129_52e0`)
    /// to compute the exact impact point of the player shots.
    #[allow(dead_code)]
    pub fn worldprobe_raycast(
        &self,
        exclude_ent: usize,
        origin: [f32; 3],
        end: [f32; 3],
    ) -> Option<[f32; 3]> {
        if self.rvas.worldprobe_raycast_sync == 0
            || !origin.iter().chain(end.iter()).all(|v| v.is_finite())
        {
            return None;
        }
        #[repr(C, align(16))]
        struct RaySeg {
            start: [f32; 4],
            end: [f32; 4],
        }
        #[repr(C, align(16))]
        struct RayRes {
            hit_pos: [f32; 4],
            hit_normal: [f32; 4],
            hit_inst: u64,
            flags_u16: u16,
            _pad: [u8; 22],
        }
        let seg = RaySeg {
            start: [origin[0], origin[1], origin[2], 0.0],
            end: [end[0], end[1], end[2], 0.0],
        };
        let mut out = RayRes {
            hit_pos: [0.0; 4],
            hit_normal: [0.0, 0.0, 1.0, 0.0],
            hit_inst: 0xFFFF_FFFF_0000_0000,
            flags_u16: 0xFFFF,
            _pad: [0u8; 22],
        };
        // SAFETY: verified 5-arg ABI `worldprobe_raycast_sync` (main thread).
        unsafe {
            let cast: extern "system" fn(*const RaySeg, *mut RayRes, *const u8, u32, u64) -> i32 =
                std::mem::transmute(self.base + self.rvas.worldprobe_raycast_sync);
            let hit = cast(&seg, &mut out, exclude_ent as *const u8, 0x1FF, 0);
            if hit != 0 && out.hit_pos[0..3].iter().all(|v| v.is_finite()) {
                Some([out.hit_pos[0], out.hit_pos[1], out.hit_pos[2]])
            } else {
                None
            }
        }
    }

    /// Knocks the ped down into a real ragdoll (used when the player enters the `DOWNED` state waiting for Revive).
    pub fn set_ped_downed_ragdoll(&self, ped: usize, downed: bool) {
        if !self.is_ped_live(ped) {
            return;
        }
        // SAFETY: `set_ped_can_ragdoll` + `give_ped_nm_message` verified on 1.0.2.1.
        unsafe {
            if self.rvas.set_ped_can_ragdoll != 0 {
                let f: extern "system" fn(u64, u8) =
                    std::mem::transmute(self.base + self.rvas.set_ped_can_ragdoll);
                f(ped as u64, u8::from(downed));
            }
            if downed && self.rvas.give_ped_nm_message != 0 {
                let nm: extern "system" fn(u64, i32, i32) =
                    std::mem::transmute(self.base + self.rvas.give_ped_nm_message);
                nm(ped as u64, 1, 0);
            }
        }
    }

    /// Checks whether the other story protagonist (Lucia or Jason) already exists alive near you
    /// (avoids duplicating two identical Lucias in the same scene during campaign missions!).
    pub fn find_story_partner_ped(
        &self,
        local_ped: usize,
        local_pos: [f32; 3],
        want_protag: Protag,
    ) -> Option<usize> {
        let want_model = match want_protag {
            Protag::Jason => self.rvas.protag_model_hash_0,
            Protag::Lucia => self.rvas.protag_model_hash_1,
            Protag::Custom => return None,
        };
        let mut best: Option<(usize, f32)> = None;
        let max_d2 = 75.0 * 75.0;
        self.iter_pool(self.rvas.ped_pool, |ent| {
            if ent == local_ped {
                return;
            }
            if self.entity_model_hash64(ent) != want_model {
                return;
            }
            let Some((p, _)) = self.entity_pos_heading(ent) else {
                return;
            };
            let d2 = dist_sq(local_pos, p);
            if d2 <= max_d2 {
                let (hp, _) = self.ped_health(ent);
                if hp > 1.0 && best.is_none_or(|(_, bd)| d2 < bd) {
                    best = Some((ent, d2));
                }
            }
        });
        best.map(|(ent, _)| ent)
    }

    /// Applies remote shot damage (`CoopEvent::Shot`) to the NPC closest to the impact point.
    /// Finds the first living NPC along the shot line (camera -> impact) of the partner.
    /// The Client raycast usually passes through the replicated NPC and hits the wall behind it,
    /// so searching only near the impact misses the target.
    pub fn apply_shot_along_ray(
        &self,
        origin: [f32; 3],
        target: [f32; 3],
        damage: i32,
        exclude_ptrs: &[usize],
    ) -> bool {
        const HIT_RADIUS: f32 = 1.4;
        const IMPACT_RADIUS: f32 = 2.5;
        const MAX_RANGE: f32 = 150.0;
        let dir = [
            target[0] - origin[0],
            target[1] - origin[1],
            target[2] - origin[2],
        ];
        let len = (dir[0] * dir[0] + dir[1] * dir[1] + dir[2] * dir[2]).sqrt();
        if !len.is_finite() || len < 0.5 {
            return false;
        }
        let u = [dir[0] / len, dir[1] / len, dir[2] / len];
        let reach = len.min(MAX_RANGE) + 1.0;

        let mut best: Option<(usize, f32)> = None;
        self.iter_pool(self.rvas.ped_pool, |ent| {
            if exclude_ptrs.contains(&ent) {
                return;
            }
            let Some((p, _)) = self.entity_pos_heading(ent) else {
                return;
            };
            let rel = [p[0] - origin[0], p[1] - origin[1], p[2] - origin[2]];
            let t = rel[0] * u[0] + rel[1] * u[1] + rel[2] * u[2];
            let score = if (0.5..=reach).contains(&t) {
                let perp = [rel[0] - u[0] * t, rel[1] - u[1] * t, rel[2] - u[2] * t];
                let d2 = perp[0] * perp[0] + perp[1] * perp[1] + perp[2] * perp[2];
                if d2 > HIT_RADIUS * HIT_RADIUS {
                    return;
                }
                t
            } else if dist_sq(p, target) <= IMPACT_RADIUS * IMPACT_RADIUS {
                len
            } else {
                return;
            };
            if self.ped_health(ent).0 <= 0.5 {
                return;
            }
            if best.is_none_or(|(_, bt)| score < bt) {
                best = Some((ent, score));
            }
        });
        let Some((victim, _)) = best else {
            return false;
        };
        let (cur, _) = self.ped_health(victim);
        let next = (cur - damage as f32).max(0.0);
        self.damage_ped(victim, cur, next);
        next <= 0.5
    }

    /// Takes the ped from `cur` to `next` health: through the damage native (normal death) when the script
    /// thread is active; otherwise straight on the health component.
    pub fn damage_ped(&self, ped: usize, cur: f32, next: f32) {
        let amount = if next <= 0.5 { cur + 100.0 } else { cur - next };
        let queued = self.get_script_handle(ped).is_some_and(|h| {
            crate::script_bridge::queue_ped_damage(h.0, amount.ceil().max(1.0) as i32)
        });
        if !queued {
            self.set_ped_health(ped, next);
        }
    }

    pub fn detect_protag(&self, ped: usize) -> Protag {
        if !is_valid_ptr(ped) {
            return Protag::Custom;
        }
        let m = self.entity_model_hash64(ped);
        if m == self.rvas.protag_model_hash_0 {
            return Protag::Jason;
        }
        if m == self.rvas.protag_model_hash_1 {
            return Protag::Lucia;
        }
        // SAFETY: is_ped_protag_male / female receive a valid CPed*.
        unsafe {
            let is_m: extern "system" fn(u64) -> u8 =
                std::mem::transmute(self.base + self.rvas.is_ped_protag_male);
            if is_m(ped as u64) != 0 {
                return Protag::Jason;
            }
            let is_f: extern "system" fn(u64) -> u8 =
                std::mem::transmute(self.base + self.rvas.is_ped_protag_female);
            if is_f(ped as u64) != 0 {
                return Protag::Lucia;
            }
        }
        Protag::Custom
    }

    /// Resolves `model_hash64` to `fwModelId` (trying flag 0 and then bypass flag 1).
    pub fn resolve_model_id(&self, hash64: u64) -> u32 {
        if hash64 == 0 {
            return INVALID_MODEL_ID;
        }
        // SAFETY: verified ABI `get_model_id_from_hash64(hash64: u64, out: *mut u32, flag: u32)`.
        unsafe {
            let get_id: extern "system" fn(u64, *mut u32, u32) =
                std::mem::transmute(self.base + self.rvas.get_model_id_from_hash64);
            let mut mid = INVALID_MODEL_ID;
            get_id(hash64, &mut mid, 0);
            if (mid & INVALID_MODEL_ID) == INVALID_MODEL_ID {
                get_id(hash64, &mut mid, 1);
            }
            mid
        }
    }

    /// Checks whether the model is loaded via `is_model_loaded_by_id (0x005f_30e0)`;
    /// if it is not, requests streaming via `request_model_by_id(&mut token, mid)`.
    pub fn ensure_model_loaded(&mut self, model_hash64: u64) -> Option<u32> {
        let mid = self.resolve_model_id(model_hash64);
        if (mid & INVALID_MODEL_ID) == INVALID_MODEL_ID {
            return None;
        }
        // SAFETY: verified ABI `is_model_loaded_by_id(u32) -> u8` and `request_model_by_id(*mut u32, u32) -> *mut u32`.
        unsafe {
            let is_loaded: extern "system" fn(u32) -> u8 =
                std::mem::transmute(self.base + self.rvas.is_model_loaded_by_id);
            if is_loaded(mid) != 0 {
                return Some(mid);
            }
            let req: extern "system" fn(*mut u32, u32) -> *mut u32 =
                std::mem::transmute(self.base + self.rvas.request_model_by_id);
            req(self.stream_token_buf.as_mut_ptr(), mid);
            None
        }
    }

    /// Creates a ped on the main thread following the exact sequence verified on 1.0.2.1.
    pub fn spawn_ped_direct(
        &self,
        model_id: u32,
        pos: [f32; 3],
        heading: f32,
        _as_companion: bool,
    ) -> Option<usize> {
        // SAFETY: ABIs verified on build 1.0.2.1 (`spawn_coop_peer_ped` / `PedCreationParams`).
        unsafe {
            let (s, c) = heading.sin_cos();
            let mat = Mat44([
                c,
                s,
                0.0,
                0.0,
                -s,
                c,
                0.0,
                0.0,
                0.0,
                0.0,
                1.0,
                0.0,
                pos[0],
                pos[1],
                pos[2] + 0.05,
                0.0,
            ]);
            let mut params = PedCreationParams::default();
            let ctor: extern "system" fn(
                *mut PedCreationParams,
                *const u32,
                *const Mat44,
            ) -> *mut u8 = std::mem::transmute(self.base + self.rvas.ped_params_ctor);
            let _ = ctor(&mut params, &model_id, &mat);
            params.raw[0x00..0x02].copy_from_slice(&1u16.to_le_bytes());
            params.raw[0x04..0x08].copy_from_slice(&7u32.to_le_bytes());
            params.raw[0x08..0x0a].copy_from_slice(&6u16.to_le_bytes());
            params.raw[0x60] = 0;
            params.raw[0x64] = 1;
            params.raw[0x69] = 1;

            let create: extern "system" fn(*mut PedCreationParams) -> u64 =
                std::mem::transmute(self.base + self.rvas.create_ped_direct);
            let new_ped = create(&mut params) as usize;
            if !is_valid_ptr(new_ped) {
                return None;
            }

            let rand_var: extern "system" fn(u64, u32, u32) =
                std::mem::transmute(self.base + self.rvas.set_ped_random_variation);
            rand_var(new_ped as u64, 0, 0);

            let add_world: extern "system" fn(u64, u32, u32, u32, u64, u8) =
                std::mem::transmute(self.base + self.rvas.add_ped_to_world);
            add_world(new_ped as u64, 0, 0, 0, 0, 0);

            let reset_alpha: extern "system" fn(u64) =
                std::mem::transmute(self.base + self.rvas.reset_entity_alpha);
            reset_alpha(new_ped as u64);

            // Dresses MetaPeds (Jason, Lucia, NPCs) so they NEVER spawn invisible!
            self.dress_metaped(new_ped, 0);

            let set_own: extern "system" fn(u64, u32) =
                std::mem::transmute(self.base + self.rvas.ped_set_mission_owner);
            set_own(new_ped as u64, 6);

            let clr: extern "system" fn(u64) =
                std::mem::transmute(self.base + self.rvas.clear_ped_tasks);
            clr(new_ped as u64);

            Some(new_ped)
        }
    }

    /// Looks for the first valid outfit for `metaped_key` (`model_info + 0x21c`)
    /// inside `meta_ped_outfit_store (0x78a9640)`, essential for Jason and Lucia.
    fn first_metaped_outfit_for_key(&self, metaped_key: u32) -> Option<u32> {
        if metaped_key == 0 || self.rvas.meta_ped_outfit_store == 0 {
            return None;
        }
        // SAFETY: read of the `meta_ped_outfit_store` hash table on build 1.0.2.1.
        unsafe {
            let store = rd::<usize>(self.base + self.rvas.meta_ped_outfit_store);
            if !is_valid_ptr(store) {
                return None;
            }
            let cap = rd::<u32>(store);
            let buckets = rd::<usize>(store + 0x08);
            if cap == 0 || !cap.is_power_of_two() || cap > 65_536 || !is_valid_ptr(buckets) {
                return None;
            }
            let mask = cap - 1;
            let mut idx = metaped_key & mask;
            let mut bucket_addr = None;
            for _ in 0..cap.min(4096) {
                let b = buckets + (idx as usize) * 0x18;
                let k = rd::<u32>(b);
                if k == 0 {
                    break;
                }
                if k == metaped_key {
                    bucket_addr = Some(b);
                    break;
                }
                idx = (idx + 1) & mask;
            }
            let b = bucket_addr?;
            let count = rd::<u32>(b + 0x0c);
            let arr = rd::<usize>(b + 0x10);
            if count == 0 || !is_valid_ptr(arr) {
                return None;
            }
            let mut fallback = None;
            for k in 0..count.min(128) {
                let entry = arr + (k as usize) * 0x20;
                let oh = rd::<u32>(entry);
                if oh == 0 {
                    continue;
                }
                let selectable = rd::<u8>(entry + 0x18) != 0;
                if selectable {
                    return Some(oh);
                }
                if fallback.is_none() {
                    fallback = Some(oh);
                }
            }
            fallback
        }
    }

    /// Applies a HD MetaPed outfit (LOD0) to the freshly created ped so that Jason/Lucia/NPCs
    /// are 100% rendered and dressed (avoids an invisible ghost with an empty stack).
    pub fn dress_metaped(&self, ped: usize, preferred_outfit_hash: u32) -> u32 {
        if !self.is_ped_live(ped) {
            return 0;
        }
        // SAFETY: verified ABIs (`lookup_metaped_outfit`, `pick_random_metaped_outfit`, `stream_and_apply_metaped_outfit`).
        unsafe {
            let mi = rd::<usize>(ped + self.rvas.entity_model_info_off);
            if !is_valid_ptr(mi) {
                return 0;
            }
            let model_id = rd::<u32>(mi + 0x5c);
            let lookup: extern "system" fn(
                *mut MetaPedOutfitHandle,
                u32,
                u32,
            ) -> *mut MetaPedOutfitHandle =
                std::mem::transmute(self.base + self.rvas.lookup_metaped_outfit);
            let mut oh = MetaPedOutfitHandle::default();
            if preferred_outfit_hash != 0 {
                lookup(&mut oh, model_id, preferred_outfit_hash);
            }
            if oh.outfit_hash == 0 {
                let pick: extern "system" fn(
                    *mut MetaPedOutfitHandle,
                    u32,
                    *const u8,
                ) -> *mut MetaPedOutfitHandle =
                    std::mem::transmute(self.base + self.rvas.pick_random_metaped_outfit);
                pick(&mut oh, model_id, std::ptr::null());
            }
            if oh.outfit_hash == 0 {
                let mp_key = rd::<u32>(mi + 0x21c);
                if let Some(store_oh) = self.first_metaped_outfit_for_key(mp_key) {
                    lookup(&mut oh, model_id, store_oh);
                }
            }
            if oh.outfit_hash == 0 {
                return 0;
            }
            // Forces LOD0..LOD3 HD on the MetaPed
            oh.flags = (oh.flags & !0x00FF_0000) | 0x000F_0000;
            let mut out_token = [0u32; 4];
            let zero = AlignedZero32::default();
            let stream_apply: extern "system" fn(
                *mut [u32; 4],
                u64,
                u8,
                *const MetaPedOutfitHandle,
                u8,
                *const AlignedZero32,
            ) = std::mem::transmute(self.base + self.rvas.stream_and_apply_metaped_outfit);
            stream_apply(&mut out_token, ped as u64, 2, &oh, 2, &zero);
            oh.outfit_hash
        }
    }

    pub fn try_switch_protag(&mut self, target: Protag) -> bool {
        let model_hash = match target {
            Protag::Jason => self.rvas.protag_model_hash_0,
            Protag::Lucia => self.rvas.protag_model_hash_1,
            Protag::Custom => return false,
        };
        let Some(model_id) = self.ensure_model_loaded(model_hash) else {
            return false;
        };
        let local = self.local_player_ped();
        let Some((pos, heading)) = self.entity_pos_heading(local) else {
            return false;
        };
        let Some(new_ped) = self.spawn_ped_direct(model_id, pos, heading, false) else {
            return false;
        };
        // SAFETY: verified ABI `change_player_ped_mgr(mgr, new_ped, 0, 1, 0) -> u8`.
        unsafe {
            let get_mgr: extern "system" fn() -> u64 =
                std::mem::transmute(self.base + self.rvas.get_player_swap_mgr);
            let mgr = get_mgr() as usize;
            if is_valid_ptr(mgr) {
                let swap_fn: extern "system" fn(u64, u64, u8, u8, u8) -> u8 =
                    std::mem::transmute(self.base + self.rvas.change_player_ped_mgr);
                if swap_fn(mgr as u64, new_ped as u64, 0, 1, 0) != 0 {
                    let refresh: extern "system" fn(u64) =
                        std::mem::transmute(self.base + self.rvas.ped_refresh_post_swap);
                    refresh(new_ped as u64);
                    return true;
                }
            }
        }
        false
    }

    pub fn set_entity_velocity_native(&self, ent: usize, vel: [f32; 3]) {
        if !is_valid_ptr(ent) || !vel.iter().all(|c| c.is_finite()) {
            return;
        }
        // SAFETY: verified ABI `SetEntityVelocity(ph_inst, ent_id, &Vec4A, 1)`.
        unsafe {
            let ph_inst = rd::<usize>(ent + self.rvas.entity_ph_inst);
            let ent_id = rd::<u32>(ent + self.rvas.ped_entity_id);
            if !is_valid_ptr(ph_inst) {
                return;
            }
            let v = Vec4A([vel[0], vel[1], vel[2], 0.0]);
            let f: extern "system" fn(u64, u32, *const Vec4A, u8) =
                std::mem::transmute(self.base + self.rvas.set_entity_velocity);
            f(ph_inst as u64, ent_id, &v, 1);
        }
    }

    /// Moves any ped via `CEntity::SetMatrix` (`vtable + 0x170`) or `ped_teleport` for long jumps,
    /// preserving `scale_w` and using `pack_sector_pos`.
    pub fn move_ped(&self, ped: usize, pos: [f32; 3], vel: [f32; 3], heading: f32, hard_tp: bool) {
        if !self.is_ped_live(ped) {
            return;
        }
        // SAFETY: verified ABIs (`ped_teleport` 7 args / `vtable+0x170` `SetMatrix` 5 args).
        unsafe {
            if hard_tp {
                let p4 = Vec4A([pos[0], pos[1], pos[2], 0.0]);
                let tp: extern "system" fn(u64, *const Vec4A, f32, u8, u8, u8, u8) =
                    std::mem::transmute(self.base + self.rvas.ped_teleport);
                tp(ped as u64, &p4, heading, 1, 1, 1, 1);
            } else {
                let vtable = rd::<usize>(ped);
                if is_valid_ptr(vtable) {
                    let set_mat_addr = rd::<usize>(vtable + 0x170);
                    if is_valid_ptr(set_mat_addr) {
                        let w0 = rd::<f32>(ped + 0x4c);
                        let w1 = rd::<f32>(ped + 0x5c);
                        let w2 = rd::<f32>(ped + 0x6c);
                        let (s, c) = heading.sin_cos();
                        let mat = Mat34V {
                            right: [c, s, 0.0, if w0.is_finite() { w0 } else { 0.0 }],
                            forward: [-s, c, 0.0, if w1.is_finite() { w1 } else { 0.0 }],
                            up: [0.0, 0.0, 1.0, if w2.is_finite() { w2 } else { 0.0 }],
                            pos_packed: pack_sector_pos(pos),
                        };
                        let set_mat: extern "system" fn(u64, *const Mat34V, u8, u8, u8) =
                            std::mem::transmute(set_mat_addr);
                        set_mat(ped as u64, &mat, 1, 1, 0);
                    }
                }
            }
            self.set_entity_velocity_native(ped, vel);
        }
    }

    pub fn move_vehicle(&self, veh: usize, pos: [f32; 3], vel: [f32; 3], heading: f32) {
        if !self.is_vehicle_live(veh) {
            return;
        }
        // SAFETY: `CEntity::SetMatrix` (`vtable + 0x170`) with `pack_sector_pos`.
        unsafe {
            let vtable = rd::<usize>(veh);
            if is_valid_ptr(vtable) {
                let set_mat_addr = rd::<usize>(vtable + 0x170);
                if is_valid_ptr(set_mat_addr) {
                    let (s, c) = heading.sin_cos();
                    let mat = Mat34V {
                        right: [c, s, 0.0, 0.0],
                        forward: [-s, c, 0.0, 0.0],
                        up: [0.0, 0.0, 1.0, 0.0],
                        pos_packed: pack_sector_pos(pos),
                    };
                    let set_mat: extern "system" fn(u64, *const Mat34V, u8, u8, u8) =
                        std::mem::transmute(set_mat_addr);
                    set_mat(veh as u64, &mat, 1, 1, 0);
                }
            }
            self.set_entity_velocity_native(veh, vel);
        }
    }

    pub fn destroy_ped(&self, ped: usize) {
        if !self.is_ped_live(ped) {
            return;
        }
        // SAFETY: verified ABI `destroy_entity(ent: u64, flag: u8)`.
        unsafe {
            let f: extern "system" fn(u64, u8) =
                std::mem::transmute(self.base + self.rvas.destroy_entity);
            f(ped as u64, 0);
        }
    }

    pub fn destroy_vehicle(&self, veh: usize) {
        if !self.is_vehicle_live(veh) {
            return;
        }
        // SAFETY: verified ABI `destroy_entity(ent: u64, flag: u8)`.
        unsafe {
            let f: extern "system" fn(u64, u8) =
                std::mem::transmute(self.base + self.rvas.destroy_entity);
            f(veh as u64, 0);
        }
    }

    pub fn destroy_object(&self, obj: usize) {
        if !self.is_object_live(obj) {
            return;
        }
        // SAFETY: verified ABI `destroy_entity(ent: u64, flag: u8)`.
        unsafe {
            let f: extern "system" fn(u64, u8) =
                std::mem::transmute(self.base + self.rvas.destroy_entity);
            f(obj as u64, 0);
        }
    }

    pub fn move_object(&self, obj: usize, pos: [f32; 3], heading: f32) {
        if !self.is_object_live(obj) || !pos.iter().all(|v| v.is_finite()) {
            return;
        }
        // SAFETY: `CEntity::SetMatrix` (`vtable + 0x170`) with `pack_sector_pos`.
        unsafe {
            let vtable = rd::<usize>(obj);
            if is_valid_ptr(vtable) {
                let set_mat_addr = rd::<usize>(vtable + 0x170);
                if is_valid_ptr(set_mat_addr) {
                    let (s, c) = heading.sin_cos();
                    let mat = Mat34V {
                        right: [c, s, 0.0, 0.0],
                        forward: [-s, c, 0.0, 0.0],
                        up: [0.0, 0.0, 1.0, 0.0],
                        pos_packed: pack_sector_pos(pos),
                    };
                    let set_mat: extern "system" fn(u64, *const Mat34V, u8, u8, u8) =
                        std::mem::transmute(set_mat_addr);
                    set_mat(obj as u64, &mat, 1, 1, 0);
                }
            }
        }
    }

    /// Scans `object_pool (0x0abb_e2e8)` in a radius around `origin`, returning
    /// `(obj_ptr, model_hash64, pos, heading)` to detect bags/loot/weapons dropped on the ground.
    pub fn scan_objects_near(
        &self,
        origin: [f32; 3],
        radius: f32,
    ) -> Vec<(usize, u64, [f32; 3], f32)> {
        let mut out = Vec::new();
        let max_d2 = radius * radius;
        self.iter_pool(self.rvas.object_pool, |ent| {
            let Some((pos, heading)) = self.entity_pos_heading(ent) else {
                return;
            };
            if dist_sq(origin, pos) > max_d2 {
                return;
            }
            let model = self.entity_model_hash64(ent);
            if model != 0 {
                out.push((ent, model, pos, heading));
            }
        });
        out
    }

    /// Spawns a physical/dynamic object (bag, loot, jewel, weapon, crate) straight on the main thread
    /// via `object_params_init (0x0086_e840)` + `create_object_direct (0x0127_6fa0)` (internal streaming).
    pub fn spawn_object_direct(&self, hash64: u64, pos: [f32; 3], dynamic: bool) -> bool {
        if hash64 == 0
            || self.rvas.object_params_init == 0
            || self.rvas.create_object_direct == 0
            || !pos.iter().all(|v| v.is_finite())
        {
            return false;
        }
        let model_id = self.resolve_model_id(hash64);
        if (model_id & INVALID_MODEL_ID) == INVALID_MODEL_ID {
            return false;
        }
        // SAFETY: ABIs verified on build 1.0.2.1 (`finish_prop_spawn_at`, 100% scrThread-free).
        unsafe {
            let mut params = ObjectCreationParams::default();
            let init_fn: extern "system" fn(*mut ObjectCreationParams, u64, u32) -> *mut u8 =
                std::mem::transmute(self.base + self.rvas.object_params_init);
            let _ = init_fn(&mut params, hash64, 5);

            let one_b = 1.0f32.to_le_bytes();
            params.raw[0x00..0x30].fill(0);
            params.raw[0x00..0x04].copy_from_slice(&one_b);
            params.raw[0x14..0x18].copy_from_slice(&one_b);
            params.raw[0x28..0x2c].copy_from_slice(&one_b);
            params.raw[0x30..0x34].copy_from_slice(&pos[0].to_le_bytes());
            params.raw[0x34..0x38].copy_from_slice(&pos[1].to_le_bytes());
            params.raw[0x38..0x3c].copy_from_slice(&pos[2].to_le_bytes());
            params.raw[0x3c..0x40].copy_from_slice(&0.0f32.to_le_bytes());
            params.raw[0x40] = 2;
            params.raw[0x4c..0x50].copy_from_slice(&model_id.to_le_bytes());
            params.raw[0x6c..0x70].fill(0);
            params.raw[0x91] |= 1;
            let mut b92 = params.raw[0x92] & 0xf6;
            if dynamic {
                b92 |= 1;
            }
            params.raw[0x92] = b92;

            let z0 = [0u64; 4];
            let z1 = [0u64; 4];
            let z2 = [0u64; 4];
            let z3 = [0u64; 4];
            let create_fn: extern "system" fn(
                *mut ObjectCreationParams,
                *const [u64; 4],
                *const [u64; 4],
                *const [u64; 4],
                *const [u64; 4],
            ) -> i32 = std::mem::transmute(self.base + self.rvas.create_object_direct);
            create_fn(&mut params, &z0, &z1, &z2, &z3) != -1
        }
    }

    /// Locates a freshly created `CObject*` in `object_pool` by its `hash64` near `pos`.
    pub fn find_new_object_by_hash(
        &self,
        hash64: u64,
        pos: [f32; 3],
        exclude: &[usize],
    ) -> Option<usize> {
        let mut best: Option<(usize, f32)> = None;
        let max_d2 = 5.0 * 5.0;
        self.iter_pool(self.rvas.object_pool, |ent| {
            if exclude.contains(&ent) {
                return;
            }
            if self.entity_model_hash64(ent) != hash64 {
                return;
            }
            let Some((p, _)) = self.entity_pos_heading(ent) else {
                return;
            };
            let d2 = dist_sq(pos, p);
            if d2 <= max_d2 && best.is_none_or(|(_, bd)| d2 < bd) {
                best = Some((ent, d2));
            }
        });
        best.map(|(e, _)| e)
    }

    /// Delivers money (`currency_cash_hash`) or any real item/loot (Money Bag,
    /// Jewels, Gold, Duffel Bag) straight into the player inventory with an official HUD notification!
    pub fn give_inventory_item_or_cash(&self, ped: usize, item_hash: u32, qty: i64) -> bool {
        if item_hash == 0
            || qty <= 0
            || !self.is_ped_live(ped)
            || self.rvas.inv_add_item_direct_slot == 0
        {
            return false;
        }
        // SAFETY: verified ABIs (`get_ped_inventory`/`get_ped_inv_alt` + `inv_add_item_direct_slot`).
        unsafe {
            let ent_id = rd::<u32>(ped + self.rvas.ped_entity_id);
            if ent_id == 0 {
                return false;
            }
            let invalid_tx = if self.rvas.inv_invalid_tx_id != 0 {
                rd::<u32>(self.base + self.rvas.inv_invalid_tx_id)
            } else {
                0
            };
            let mut notify_flags = [0u8; 16];
            notify_flags[0] = 1;
            let add_direct: extern "system" fn(u64, *mut u32, u32, i64, u32, *const u8) =
                std::mem::transmute(self.base + self.rvas.inv_add_item_direct_slot);

            for fn_inv in [self.rvas.get_ped_inventory, self.rvas.get_ped_inv_alt] {
                if fn_inv == 0 {
                    continue;
                }
                let get_inv: extern "system" fn(u32) -> u64 =
                    std::mem::transmute(self.base + fn_inv);
                let inv = get_inv(ent_id);
                if !is_valid_ptr(inv as usize) {
                    continue;
                }
                for reason in [self.rvas.add_item_reason, self.rvas.weapon_add_reason] {
                    if reason == 0 {
                        continue;
                    }
                    let mut tx_out: u32 = 0;
                    add_direct(
                        inv,
                        &mut tx_out,
                        item_hash,
                        qty,
                        reason,
                        notify_flags.as_ptr(),
                    );
                    if tx_out != 0 && (invalid_tx == 0 || tx_out != invalid_tx) {
                        return true;
                    }
                }
            }
        }
        false
    }

    pub fn give_cash(&self, ped: usize, amount: i64) -> bool {
        self.give_inventory_item_or_cash(ped, self.rvas.currency_cash_hash, amount)
    }

    /// Equips or removes the Heist Bag (3D Duffel Bag) on the back of any `CPed*`.
    pub fn set_ped_duffel_bag(&self, ped: usize, enable: bool) -> bool {
        if !self.is_ped_live(ped) {
            return false;
        }
        if !enable {
            if self.rvas.remove_shop_item_by_cat == 0 {
                return false;
            }
            let Some(ped_h) = self.get_script_handle(ped) else {
                return false;
            };
            // SAFETY: verified ABI `remove_shop_item_by_cat(&ped_h, cat_hash)`.
            unsafe {
                let rem: extern "system" fn(*const ScriptHandle, u32) =
                    std::mem::transmute(self.base + self.rvas.remove_shop_item_by_cat);
                rem(&ped_h, self.rvas.metaped_cat_duffel_bag);
            }
            return true;
        }
        // Equips the real item in the inventory (if applicable) and applies the 3D Duffel Bag mesh in MERGE mode
        let _ = self.give_inventory_item_or_cash(ped, self.rvas.item_hash_duffel_bag, 1);
        if self.rvas.apply_metaped_item_direct == 0 {
            return true;
        }
        // SAFETY: verified ABI `apply_metaped_item_direct(ped, &h12, mode=1 MERGE, null, &zero32, &zero32)`.
        unsafe {
            let mi = rd::<usize>(ped + self.rvas.entity_model_info_off);
            if !is_valid_ptr(mi) {
                return false;
            }
            let model_id = rd::<u32>(mi + 0x5c);
            let lookup: extern "system" fn(
                *mut MetaPedOutfitHandle,
                u32,
                u32,
            ) -> *mut MetaPedOutfitHandle =
                std::mem::transmute(self.base + self.rvas.lookup_metaped_outfit);
            let mut oh = MetaPedOutfitHandle::default();
            lookup(&mut oh, model_id, self.rvas.metaped_bag_body_loot_0);
            if oh.outfit_hash == 0 {
                return false;
            }
            oh.flags = (oh.flags & !0x00FF_0000) | 0x000F_0000;
            let h12: [u8; 12] = std::mem::transmute(oh);
            let zero = AlignedZero32::default();
            let apply_direct: extern "system" fn(
                u64,
                *const [u8; 12],
                u8,
                *const u8,
                *const [u64; 4],
                *const [u64; 4],
            ) -> u8 = std::mem::transmute(self.base + self.rvas.apply_metaped_item_direct);
            apply_direct(
                ped as u64,
                &h12,
                1, // MERGE: does not remove the current clothes!
                std::ptr::null(),
                &zero.0,
                &zero.0,
            ) != 0
        }
    }

    pub fn enforce_realtime_clock(&self) -> f32 {
        // SAFETY: scalar time globals on the main thread.
        unsafe {
            let live = rd::<f32>(self.base + self.rvas.fw_timer_time_scale);
            if live.is_finite() && live < 0.98 && live > 0.01 {
                wr::<u32>(self.base + self.rvas.time_scale_max_mode, 1);
                let set_scale: extern "system" fn(f32) =
                    std::mem::transmute(self.base + self.rvas.world_set_wind_or_scale);
                set_scale(1.0f32);
                return 1.0;
            }
            if live.is_finite() { live } else { 1.0 }
        }
    }

    pub fn apply_shared_timescale(&self, scale: f32) {
        let clamped = scale.clamp(0.15, 1.0);
        // SAFETY: adjusts the combiner and calls SET_TIME_SCALE on the main thread.
        unsafe {
            wr::<u32>(
                self.base + self.rvas.time_scale_max_mode,
                if clamped >= 0.99 { 1 } else { 0 },
            );
            let set_scale: extern "system" fn(f32) =
                std::mem::transmute(self.base + self.rvas.world_set_wind_or_scale);
            set_scale(clamped);
        }
    }

    pub fn set_local_population_suppressed(&mut self, suppress: bool) {
        // SAFETY: RAGE population density floats on the main thread.
        unsafe {
            if suppress {
                if self.saved_ped_density.is_none() {
                    let mut p = [1.0f32; 6];
                    for (i, &rva) in self.rvas.ped_density_mult.iter().enumerate() {
                        p[i] = rd::<f32>(self.base + rva);
                    }
                    self.saved_ped_density = Some(p);
                }
                if self.saved_veh_density.is_none() {
                    let mut v = [1.0f32; 2];
                    for (i, &rva) in self.rvas.veh_density_mult.iter().enumerate() {
                        v[i] = rd::<f32>(self.base + rva);
                    }
                    self.saved_veh_density = Some(v);
                }
                for &rva in &self.rvas.ped_density_mult {
                    wr::<f32>(self.base + rva, 0.0f32);
                }
                for &rva in &self.rvas.veh_density_mult {
                    wr::<f32>(self.base + rva, 0.0f32);
                }
            } else {
                if let Some(p) = self.saved_ped_density.take() {
                    for (i, &rva) in self.rvas.ped_density_mult.iter().enumerate() {
                        wr::<f32>(self.base + rva, p[i]);
                    }
                }
                if let Some(v) = self.saved_veh_density.take() {
                    for (i, &rva) in self.rvas.veh_density_mult.iter().enumerate() {
                        wr::<f32>(self.base + rva, v[i]);
                    }
                }
            }
        }
    }

    pub fn read_local_snapshot(&self) -> Option<LocalSnapshot> {
        let ped = self.local_player_ped();
        if ped == 0 {
            return None;
        }
        let (pos, heading) = self.entity_pos_heading(ped)?;
        let (hp, max_hp) = self.ped_health(ped);
        let wanted = self.ped_wanted_level(ped);
        let weapon_hash = self.ped_current_weapon(ped);
        let protag = self.detect_protag(ped);
        let veh = self.current_vehicle();
        let (veh_model, veh_pos, veh_heading, siren_on) = if veh != 0 && self.is_vehicle_live(veh) {
            let m = self.entity_model_hash64(veh);
            let (vp, vh) = self.entity_pos_heading(veh).unwrap_or((pos, heading));
            // SAFETY: veh_siren_flags offset validated in rvas.json.
            let siren = unsafe { (rd::<u32>(veh + self.rvas.veh_siren_flags) & 1) != 0 };
            (m, vp, vh, siren)
        } else {
            (0, [0.0; 3], 0.0, false)
        };

        // SAFETY: read of clock, weather, time_scale and active mission.
        let (clock_hour, clock_min, weather_hash, time_scale, in_mission) = unsafe {
            let clk = self.base + self.rvas.clock_datetime;
            let h = rd::<i32>(clk + self.rvas.clock_hour).clamp(0, 23) as u8;
            let m = rd::<i32>(clk + self.rvas.clock_minute).clamp(0, 59) as u8;
            let wt = rd::<u32>(self.base + self.rvas.weather_struct + self.rvas.weather_next_type);
            let ts = rd::<f32>(self.base + self.rvas.fw_timer_time_scale);
            let get_miss: extern "system" fn() -> u32 =
                std::mem::transmute(self.base + self.rvas.get_active_mission_hash);
            let mh = get_miss();
            (h, m, wt, if ts.is_finite() { ts } else { 1.0 }, mh != 0)
        };

        Some(LocalSnapshot {
            ped_ptr: ped,
            veh_ptr: veh,
            pos,
            heading,
            hp,
            max_hp,
            wanted,
            weapon_hash,
            veh_model,
            veh_pos,
            veh_heading,
            siren_on,
            clock_hour,
            clock_min,
            weather_hash,
            time_scale,
            in_mission,
            protag,
        })
    }

    pub fn apply_remote_hit_to_npc(
        &self,
        model: u64,
        pos: [f32; 3],
        damage: i32,
        lethal: bool,
        exclude_ptrs: &[usize],
    ) -> bool {
        let mut best: Option<(usize, f32)> = None;
        let max_d2 = 8.0 * 8.0;
        self.iter_pool(self.rvas.ped_pool, |ent| {
            if exclude_ptrs.contains(&ent) {
                return;
            }
            if model != 0 && self.entity_model_hash64(ent) != model {
                return;
            }
            let Some((p, _)) = self.entity_pos_heading(ent) else {
                return;
            };
            let d2 = dist_sq(pos, p);
            if d2 <= max_d2 && best.is_none_or(|(_, bd)| d2 < bd) {
                best = Some((ent, d2));
            }
        });
        let Some((target, _)) = best else {
            return false;
        };
        let (cur, _) = self.ped_health(target);
        if cur <= 0.5 {
            return false;
        }
        let next = if lethal {
            0.0
        } else {
            (cur - damage as f32).max(0.0)
        };
        self.damage_ped(target, cur, next);
        next <= 0.5
    }

    pub fn scan_host_entities(
        &self,
        origin: [f32; 3],
        radius: f32,
        max_count: usize,
        exclude_ptrs: &[usize],
    ) -> Vec<EntitySnap> {
        let mut cands: Vec<(u8, f32, EntitySnap)> = Vec::with_capacity(64);
        let max_d2 = radius * radius;

        self.iter_pool(self.rvas.ped_pool, |ent| {
            if exclude_ptrs.contains(&ent) {
                return;
            }
            // NEVER sends peds sitting inside cars (without the replicated car they floated in the air!)
            if self.read_ped_vehicle_ptr(ent).is_some() {
                return;
            }
            let Some((pos, heading)) = self.entity_pos_heading(ent) else {
                return;
            };
            let d2 = dist_sq(origin, pos);
            if d2 > max_d2 {
                return;
            }
            let model = self.entity_model_hash64(ent);
            if model == 0 {
                return;
            }
            let (hp, _) = self.ped_health(ent);
            let dead = hp <= 0.5;
            let flags = if dead { eflags::DEAD } else { 0 };
            let prio = if dead { 3 } else { 2 };
            cands.push((
                prio,
                d2,
                EntitySnap {
                    kind: ekind::PED,
                    flags,
                    hp: hp.clamp(-100.0, 10000.0) as i16,
                    model,
                    pos,
                    heading,
                    vel: [0.0; 3],
                    weapon: 0,
                },
            ));
        });

        cands.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.total_cmp(&b.1)));
        cands
            .into_iter()
            .take(max_count)
            .map(|(_, _, s)| s)
            .collect()
    }

    /// Adjusts the Z height of a standing ped using a `WorldProbe` raycast to stick the feet to the ground
    /// (avoids replicated NPCs spawning or teleporting while floating in the air).
    pub fn snap_ped_pos_to_ground(&self, pos: [f32; 3]) -> [f32; 3] {
        let start = [pos[0], pos[1], pos[2] + 1.2];
        let end = [pos[0], pos[1], pos[2] - 5.0];
        if let Some(hit) = self.worldprobe_raycast(0, start, end) {
            [pos[0], pos[1], hit[2] + 0.92]
        } else {
            pos
        }
    }

    /// Gradually removes (up to `max_remove` per call) old local ambient pedestrians on the Client
    /// when the Host mirrored mode is active, so the local NPCs do not mix with the Host ones.
    pub fn purge_local_ambient_peds(
        &self,
        origin: [f32; 3],
        radius: f32,
        keep_ptrs: &[usize],
        max_remove: usize,
    ) -> usize {
        let max_d2 = radius * radius;
        let mut victims = Vec::with_capacity(max_remove);
        self.iter_pool(self.rvas.ped_pool, |ent| {
            if victims.len() >= max_remove || keep_ptrs.contains(&ent) {
                return;
            }
            // Preserves peds inside cars so ghost cars are not left running without a driver
            if self.read_ped_vehicle_ptr(ent).is_some() {
                return;
            }
            let Some((pos, _)) = self.entity_pos_heading(ent) else {
                return;
            };
            if dist_sq(origin, pos) <= max_d2 {
                victims.push(ent);
            }
        });
        let n = victims.len();
        for ent in victims {
            self.destroy_ped(ent);
        }
        n
    }

    fn iter_pool<F: FnMut(usize)>(&self, pool_rva: usize, mut cb: F) {
        // SAFETY: read of the standard fwBasePool header.
        unsafe {
            let pool = rd::<usize>(self.base + pool_rva);
            if !is_valid_ptr(pool) {
                return;
            }
            let storage = rd::<usize>(pool + self.rvas.pool_storage);
            let elem_size = rd::<u32>(pool + self.rvas.pool_elem_size) as usize;
            let max_count = rd::<u32>(pool + self.rvas.pool_max_count) as usize;
            let flags_ptr = rd::<usize>(pool + self.rvas.pool_flags);
            if !is_valid_ptr(storage)
                || !is_valid_ptr(flags_ptr)
                || !(64..=32_768).contains(&elem_size)
                || max_count == 0
                || max_count > 32_768
            {
                return;
            }
            let valid_mask = rd::<u32>(pool + 0x30);
            for i in 0..max_count {
                let fl = rd::<u32>(flags_ptr + i * 4);
                let live = if valid_mask != 0 {
                    (fl & valid_mask) == valid_mask
                } else {
                    fl != 0
                };
                if live {
                    let ent = storage + i * elem_size;
                    cb(ent);
                }
            }
        }
    }

    pub fn set_clock(&self, hour: u8, minute: u8) {
        // SAFETY: verified ABI `clock_set_time(h, m, s)`.
        unsafe {
            let f: extern "system" fn(i32, i32, i32) =
                std::mem::transmute(self.base + self.rvas.clock_set_time);
            f(hour as i32, minute as i32, 0);
        }
    }

    pub fn set_weather(&self, weather_idx: u32) {
        if weather_idx == 0 || weather_idx > 32 {
            return;
        }
        // SAFETY: verified ABI `force_weather(prev, next, interp, lock)`.
        unsafe {
            let f: extern "system" fn(i32, i32, f32, u8) =
                std::mem::transmute(self.base + self.rvas.force_weather);
            f(weather_idx as i32, weather_idx as i32, 1.0, 1);
        }
    }

    #[allow(dead_code)]
    pub fn clear_local_mission_if_needed(&self) {
        // SAFETY: prevents the story mission from firing twice on the Client.
        unsafe {
            let mgr = rd::<usize>(self.base + self.rvas.g_mission_mgr);
            if is_valid_ptr(mgr) {
                let clear: extern "system" fn(usize) =
                    std::mem::transmute(self.base + self.rvas.mission_mgr_clear);
                clear(mgr);
            }
        }
    }

    pub fn read_ped_outfit_hash(&self, ped: usize) -> u32 {
        if !self.is_ped_live(ped) {
            return 0;
        }
        // SAFETY: verified ABI `get_ped_metaped_comp(ent_id) -> comp` -> `slot0 + 0x3e0`.
        unsafe {
            let ent_id = rd::<u32>(ped + self.rvas.ped_entity_id);
            if ent_id == 0 {
                return 0;
            }
            let get_mp: extern "system" fn(u32) -> u64 =
                std::mem::transmute(self.base + self.rvas.get_ped_metaped_comp);
            let comp = get_mp(ent_id) as usize;
            if !is_valid_ptr(comp) {
                return 0;
            }
            let active_cnt = rd::<u32>(comp + 0x154);
            let stack_ptr = rd::<usize>(comp + 0x158);
            if active_cnt == 0 || !is_valid_ptr(stack_ptr) {
                return 0;
            }
            let slot0 = rd::<usize>(stack_ptr);
            if !is_valid_ptr(slot0) {
                return 0;
            }
            if (rd::<u8>(slot0 + 0x3e8) & 0x0f) == 3 {
                return 0;
            }
            rd::<u32>(slot0 + 0x3e0)
        }
    }

    /// Finds an existing vehicle of model `hash64` near `pos`, or spawns a new one
    /// (unbinding `cheat_vehicle_handle` first so other cars are not erased) and returns the `CVehicle*`.
    pub fn find_or_spawn_peer_vehicle(
        &mut self,
        hash64: u64,
        pos: [f32; 3],
        exclude_veh: usize,
    ) -> Option<usize> {
        if hash64 == 0 {
            return None;
        }
        // 1. Reuses a car of the same model already present at <= 12 m (e.g.: the two of you near the same car!)
        let mut best: Option<(usize, f32)> = None;
        let max_d2 = 12.0 * 12.0;
        self.iter_pool(self.rvas.vehicle_pool, |ent| {
            if ent == exclude_veh {
                return;
            }
            if self.entity_model_hash64(ent) != hash64 {
                return;
            }
            let Some((p, _)) = self.entity_pos_heading(ent) else {
                return;
            };
            let d2 = dist_sq(pos, p);
            if d2 <= max_d2 && best.is_none_or(|(_, bd)| d2 < bd) {
                best = Some((ent, d2));
            }
        });
        if let Some((veh, _)) = best {
            return Some(veh);
        }

        // 2. Spawns the car via `spawn_cheat_vehicle` (clearing the previous handle to preserve existing cars)
        if self.rvas.spawn_cheat_vehicle == 0 || self.rvas.get_entity_from_handle == 0 {
            return None;
        }
        self.ensure_model_loaded(hash64)?;
        // SAFETY: verified ABIs (`cheat_vehicle_handle`, `spawn_cheat_vehicle`, `get_entity_from_handle`).
        unsafe {
            if self.rvas.cheat_vehicle_handle != 0 {
                wr::<u32>(self.base + self.rvas.cheat_vehicle_handle, 0x0001_FFFF);
            }
            let spawn_fn: extern "system" fn(u64) =
                std::mem::transmute(self.base + self.rvas.spawn_cheat_vehicle);
            spawn_fn(hash64);
            if self.rvas.cheat_vehicle_handle != 0 {
                let h = rd::<u32>(self.base + self.rvas.cheat_vehicle_handle);
                if (h & 0x0001_FFFF) != 0x0001_FFFF {
                    let get_ent: extern "system" fn(u32) -> u64 =
                        std::mem::transmute(self.base + self.rvas.get_entity_from_handle);
                    let veh = get_ent(h) as usize;
                    // Unbinds immediately so this car is never erased on the next spawn
                    wr::<u32>(self.base + self.rvas.cheat_vehicle_handle, 0x0001_FFFF);
                    if self.is_vehicle_live(veh) {
                        return Some(veh);
                    }
                }
            }
        }
        None
    }

    #[allow(dead_code)]
    pub fn spawn_vehicle_by_hash64(&mut self, hash64: u64) -> bool {
        if hash64 == 0 || self.rvas.spawn_cheat_vehicle == 0 {
            return false;
        }
        let _ = self.ensure_model_loaded(hash64);
        // SAFETY: verified ABI `spawn_cheat_vehicle(hash64: u64)` on the main thread.
        unsafe {
            let f: extern "system" fn(u64) =
                std::mem::transmute(self.base + self.rvas.spawn_cheat_vehicle);
            f(hash64);
        }
        true
    }

    /// Radio the local player is listening to: `(station, track, position)`; `None` if off.
    pub fn radio_now(&self) -> Option<(u8, u32, f32)> {
        // SAFETY: bodies of the radio natives of 1.0.2.1 (they only read the audio manager).
        unsafe {
            let get: extern "system" fn() -> i32 =
                std::mem::transmute(self.base + self.rvas.radio_get_station);
            let st = get();
            if !(0..0xFF).contains(&st) {
                return None;
            }
            let (track, time) = self.radio_track(st);
            Some((st as u8, track, time))
        }
    }

    fn radio_track(&self, station: i32) -> (u32, f32) {
        // SAFETY: `radio_track_id(out, station)` and `radio_track_time(station) -> f32`.
        unsafe {
            let id: extern "system" fn(*mut u32, i32) =
                std::mem::transmute(self.base + self.rvas.radio_track_id);
            let tm: extern "system" fn(i32) -> f32 =
                std::mem::transmute(self.base + self.rvas.radio_track_time);
            let mut track = 0u32;
            id(&mut track, station);
            (track, tm(station))
        }
    }

    pub fn radio_set_station(&self, station: u8) {
        // SAFETY: `SET_RADIO_TO_STATION_INDEX`: only writes the requested station if the player exists.
        unsafe {
            let f: extern "system" fn(i32) =
                std::mem::transmute(self.base + self.rvas.radio_set_station);
            f(i32::from(station));
        }
    }

    /// Aligns the station track with the partner time (only when it is the same song).
    pub fn radio_align(&self, station: u8, track: u32, time: f32) -> bool {
        let (my_track, my_time) = self.radio_track(i32::from(station));
        if my_track == 0 || my_track != track || !time.is_finite() || !my_time.is_finite() {
            return false;
        }
        let delta = time - my_time;
        if delta.abs() < 2.5 {
            return false;
        }
        // SAFETY: relative jump on the station (`station+0x3a8 += delta`).
        unsafe {
            let f: extern "system" fn(i32, f32) -> u8 =
                std::mem::transmute(self.base + self.rvas.radio_skip_time);
            f(i32::from(station), delta) != 0
        }
    }

    /// Captures the vehicle object and all its ECS components as text (one line per block),
    /// to compare before/after painting and find where color and livery live.
    pub fn dump_vehicle_components(&self, veh: usize) -> Option<String> {
        use std::fmt::Write as _;
        if !self.is_vehicle_live(veh) {
            return None;
        }
        let hex = |b: &[u8]| {
            b.iter()
                .fold(String::with_capacity(b.len() * 2), |mut s, x| {
                    let _ = write!(s, "{x:02x}");
                    s
                })
        };
        let handle = u32::from_le_bytes(read_guarded(veh + 0x9c, 4)?.try_into().ok()?);
        let mut out = format!(
            "veh={veh:#x} model={:#018x} handle={handle:#x}\n",
            self.entity_model_hash64(veh)
        );
        if let Some(b) = read_guarded(veh, 0x1000) {
            let _ = writeln!(out, "E 4096 {}", hex(&b));
        }
        if handle & 0x003e_0000 != 0x0004_0000 {
            let _ = writeln!(out, "# handle outside type 0x40000; no components");
            return Some(out);
        }
        let width = u32::from_le_bytes(
            read_guarded(self.base + self.rvas.veh_ecs_row_width, 4)?
                .try_into()
                .ok()?,
        ) as usize;
        let table = read_guarded_u64(self.base + self.rvas.veh_ecs_table)? as usize;
        let pools = read_guarded_u64(self.base + self.rvas.veh_ecs_pools)? as usize;
        let row = (handle as usize & 0x1ffff) * width;
        for slot in 0..width.min(64) {
            let Some(idx) =
                read_guarded(table + (row + slot) * 2, 2).map(|b| u16::from_le_bytes([b[0], b[1]]))
            else {
                continue;
            };
            if idx == 0xffff {
                continue;
            }
            let Some(base) = read_guarded_u64(pools + 0x10 * slot) else {
                continue;
            };
            let Some(stride) = read_guarded_u64(pools + 0x10 * slot + 8) else {
                continue;
            };
            if stride == 0 || stride > 0x4000 {
                let _ = writeln!(out, "# S{slot} idx={idx} stride={stride:#x} ignored");
                continue;
            }
            let addr = base as usize + idx as usize * stride as usize;
            if let Some(b) = read_guarded(addr, stride as usize) {
                let _ = writeln!(out, "S{slot} {stride} {}", hex(&b));
            }
        }
        Some(out)
    }

    pub fn spawn_explosion(&self, pos: [f32; 3], tag: i32) {
        if self.rvas.add_explosion_native == 0 || !pos.iter().all(|v| v.is_finite()) {
            return;
        }
        let p = Vec4A([pos[0], pos[1], pos[2], 0.0]);
        // SAFETY: verified ABI `ADD_EXPLOSION` 7-arg main-thread wrapper.
        unsafe {
            let f: extern "system" fn(*const [f32; 4], i32, u32, f32, u8, u8, f32) =
                std::mem::transmute(self.base + self.rvas.add_explosion_native);
            f(&p.0, tag, 0, 1.0, 1, 0, 0.5);
        }
    }

    #[allow(dead_code)]
    pub fn post_feed_notification(&self, text: &str) {
        let mut cstr = Vec::with_capacity(text.len() + 1);
        cstr.extend_from_slice(text.as_bytes());
        cstr.push(0);
        // SAFETY: ui_game_feed_post shows a native notification in the corner of GTA VI.
        unsafe {
            let f: extern "system" fn(*const u8, *const c_void) =
                std::mem::transmute(self.base + self.rvas.ui_game_feed_post);
            f(cstr.as_ptr(), std::ptr::null());
        }
    }
}

pub fn dist_sq(a: [f32; 3], b: [f32; 3]) -> f32 {
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    let dz = a[2] - b[2];
    dx * dx + dy * dy + dz * dz
}
