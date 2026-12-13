//! Safe Script Thread bridge for build `1.0.2.1` (`game_scarlett_master.exe`).
//!
//! Installs a clean entry-hook (with full restore in `uninstall()` for Hot-Reload)
//! at `PLAYER_PED_ID_HANDLER (0x0450_4480)`, elects the most active script thread and runs
//! once per frame the real RAGE 9 engine natives:
//! - Local read: weapon in hand, 3D aim (camera), shot, crouch, jump, run/sprint, climb, swim.
//! - Puppet control (online friends and Bot Partner):
//!   * `TASK_GO_TO_COORD_ANY_MEANS` + `TASK_STAND_STILL` (real walk/trot/run with no sliding!)
//!   * `TASK_DUCK` (crouch)
//!   * `TASK_JUMP` (jump)
//!   * `TASK_GO_TO_COORD_WHILE_AIMING_AT_COORD` (aim and walk with the weapon pointed!)
//!   * `SET_CURRENT_PED_WEAPON` + `GIVE_WEAPON_COLLECTION_TO_PED` (real weapon in hand!)
//!   * Anti-escape / anti-ragdoll / mission entity protection.

use std::cell::Cell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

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

/// `PLAYER_PED_ID` handler in 1.0.2.1 and its 7 original bytes:
/// `push rsi; push rdi; push rbx; sub rsp, 0x30`
const PLAYER_PED_ID_HANDLER: usize = 0x0450_4480;
const PLAYER_PED_ID_PROLOGUE: [u8; 7] = [0x56, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x30];
const GET_FRAME_COUNT_HANDLER: usize = 0x03e8_5700;
const THIS_THREAD_HANDLER: usize = 0x0446_8ff0;
const ELECT_FRAMES: i64 = 30;
const LOST_FRAMES: i64 = 90;

mod nat {
    pub const DOES_ENTITY_EXIST: usize = 0x03c0_7510;
    pub const IS_ENTITY_DEAD: usize = 0x03c0_ddb0;
    pub const SET_ENTITY_INVINCIBLE: usize = 0x03c1_4370;
    pub const SET_ENTITY_CAN_BE_DAMAGED: usize = 0x03c1_3310;
    pub const SET_ENTITY_AS_MISSION_ENTITY: usize = 0x03c1_2f00;
    pub const SET_PED_CAN_RAGDOLL: usize = 0x04bd_83b0;
    pub const SET_PED_CAN_RAGDOLL_FROM_PLAYER_IMPACT: usize = 0x04bd_8330;
    pub const SET_BLOCKING_OF_NON_TEMPORARY_EVENTS: usize = 0x04bd_5cb0;
    pub const SET_PED_KEEP_TASK: usize = 0x04bd_95e0;
    pub const SET_PED_FLEE_ATTRIBUTES: usize = 0x04bd_8d60;
    pub const IS_PED_FLEEING: usize = 0x04bd_05e0;
    pub const CLEAR_PED_TASKS_IMMEDIATELY: usize = 0x044b_d5c0;
    pub const ACTIVATE_PHYSICS: usize = 0x044f_bb70;
    pub const SET_ENTITY_VISIBLE: usize = 0x03c1_4f80;
    pub const FREEZE_ENTITY_POSITION: usize = 0x03c0_8a00;
    pub const SET_ENTITY_DYNAMIC: usize = 0x03c1_38e0;

    // Local player state
    pub const IS_PED_JUMPING: usize = 0x04bd_0ea0;
    pub const IS_PED_SWIMMING: usize = 0x04bd_1ab0;
    pub const IS_PED_FALLING: usize = 0x04bd_0500;
    pub const IS_PED_RAGDOLL: usize = 0x04bd_1410;
    pub const IS_PED_SHOOTING: usize = 0x04bd_1930;
    pub const IS_PED_CLIMBING: usize = 0x04bc_ff40;
    pub const IS_PED_RUNNING: usize = 0x044c_1430;
    pub const IS_PED_SPRINTING: usize = 0x044c_14b0;
    pub const IS_PED_DUCKING: usize = 0x04bd_0260;
    /// `_0x2BFDD4D201674F42` (right after `IS_PED_IN_COMBAT`): ped component `+0x41 & 0x10`.
    pub const IS_PED_IN_COVER: usize = 0x03cd_4730;
    pub const GET_PED_BONE_COORDS: usize = 0x04bc_bf70;
    pub const TASK_PUT_PED_DIRECTLY_INTO_COVER: usize = 0x044c_7cf0;
    pub const APPLY_DAMAGE_TO_PED: usize = 0x04bd_88b0;

    // Camera / Aim / Weapon
    pub const GET_CURRENT_PED_WEAPON: usize = 0x04a8_2950;
    pub const SET_CURRENT_PED_WEAPON: usize = 0x04a8_eca0;
    pub const HAS_PED_GOT_WEAPON: usize = 0x04a8_81d0;
    pub const GIVE_WEAPON_COLLECTION_TO_PED: usize = 0x04a8_7ea0;
    pub const GET_DEFAULT_UNARMED_WEAPON_HASH: usize = 0x04a8_2c80;
    pub const GET_PLAYER_INDEX: usize = 0x0450_1320;
    pub const IS_PLAYER_FREE_AIMING: usize = 0x0450_3140;
    pub const IS_AIM_CAM_ACTIVE: usize = 0x03cd_4100;
    pub const GET_GAMEPLAY_CAM_COORD: usize = 0x03cd_1e40;
    pub const GET_GAMEPLAY_CAM_ROT: usize = 0x03cd_1fc0;

    // Screen / cutscene state
    pub const IS_SCREEN_FADED_OUT: usize = 0x03cd_4910;
    pub const IS_SCREEN_FADING_OUT: usize = 0x03cd_49b0;
    pub const GET_IS_LOADING_SCREEN_ACTIVE: usize = 0x03cc_e040;
    pub const IS_PLAYER_SWITCH_IN_PROGRESS: usize = 0x0445_fe00;
    pub const IS_CUTSCENE_ACTIVE: usize = 0x0450_2bd0;

    // Exact weather and clock + 3D to 2D projection (Nametag over the friend head)
    pub const GET_CLOCK_HOURS: usize = 0x03cd_0e10;
    pub const GET_CLOCK_MINUTES: usize = 0x03cd_0e60;
    pub const GET_CLOCK_SECONDS: usize = 0x03cd_0f00;
    pub const SET_CLOCK_TIME: usize = 0x03cd_69a0;
    pub const GET_CURR_WEATHER_STATE: usize = 0x03e8_89d0;
    pub const SET_CURR_WEATHER_STATE: usize = 0x03e9_2010;
    pub const GET_ENTITY_COORDS: usize = 0x03c0_9d00;
    pub const GET_SCREEN_COORD_FROM_WORLD_COORD: usize = 0x03c0_c570;

    // Real movement and action tasks
    pub const TASK_GO_TO_COORD_ANY_MEANS: usize = 0x044c_5ef0;
    pub const TASK_STAND_STILL: usize = 0x044c_84e0;
    pub const TASK_JUMP: usize = 0x044c_6ef0;
    pub const TASK_DUCK: usize = 0x044c_4c30;
    pub const TASK_GO_TO_COORD_WHILE_AIMING_AT_COORD: usize = 0x044c_5f80;
}

const WEAPON_COLLECTIONS: [u32; 28] = [
    0xAFEF_2A99,
    0x8DB3_5C42,
    0xADBC_0C67,
    0x9D55_58E1,
    0x34C4_B39F,
    0x8085_641C,
    0xF2B9_74F6,
    0x3B8F_078A,
    0x9311_DED4,
    0x836B_DE17,
    0x6741_638E,
    0xA44F_E437,
    0x514C_6E15,
    0xAD84_84F0,
    0xF522_A594,
    0x1C4D_8EFB,
    0x7048_5B49,
    0x73AE_481A,
    0x4260_2354,
    0xA0C8_8F2D,
    0xB718_0766,
    0xD770_8FAD,
    0xEDB7_C986,
    0x0CA7_21B8,
    0xA56B_09F2,
    0xF739_D07E,
    0x8C64_6009,
    0x9311_19C0,
];
const LOADOUT_TYPE: u32 = 0x0665_32DD;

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

#[repr(C)]
struct NativeCtx {
    args: *mut u64,
    ret: *mut u64,
    argc: i32,
    retc: i32,
}

#[repr(C, align(16))]
struct Cells([u64; 16]);

type NativeHandler = unsafe extern "C" fn(*mut NativeCtx);

/// Exact time (h, m, s) and weather (`GET_CURR_WEATHER_STATE`: type 1, type 2 and `0..1` blend).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct WorldEnv {
    pub clock: [u8; 3],
    pub weather: [u32; 2],
    pub mix: f32,
}

/// 3D nametag projected on screen above each partner head.
#[derive(Debug, Clone)]
pub struct ProjectedNametag {
    pub x_norm: f32,
    pub y_norm: f32,
    pub text: String,
    pub downed: bool,
}

#[allow(dead_code)]
#[derive(Debug, Clone, Copy, Default)]
pub struct LocalScriptStatus {
    pub valid: bool,
    pub frame: i64,
    pub jumping: bool,
    pub crouching: bool,
    pub in_cover: bool,
    pub running: bool,
    pub sprinting: bool,
    pub swimming: bool,
    pub climbing: bool,
    pub falling: bool,
    pub ragdoll: bool,
    pub shooting: bool,
    /// Counts script frames with a shot (the session never loses a single-frame shot).
    pub shot_seq: u32,
    pub dead: bool,
    pub weapon: u32,
    pub aiming: bool,
    pub aim_target: [f32; 3],
    pub cam_pos: [f32; 3],
    pub screen_busy: bool,
    pub in_cutscene: bool,
    pub env: Option<WorldEnv>,
}

/// Orders requested by the Co-op session for a specific puppet (`ped_ptr`).
#[derive(Debug, Clone, Default)]
pub struct PuppetOrder {
    pub handle: [u64; 2],
    /// If `true`, the puppet is seated in a car (do not emit on-foot tasks that would eject it!).
    pub in_vehicle: bool,
    /// Walk to `(world_pos, speed 1.0=walk / 2.0=trot / 3.0=run)`. `None` = stand still.
    pub walk: Option<([f32; 3], f32)>,
    /// Aim while walking: `Some((walk_to, aim_at))`.
    pub aim: Option<([f32; 3], [f32; 3])>,
    /// Crouched.
    pub crouch: bool,
    /// In cover at this point (partner position).
    pub cover_at: Option<[f32; 3]>,
    /// Monotonic jump counter (increment it to trigger `TASK_JUMP`).
    pub jump_seq: u32,
    /// Weapon in hand (0 = unarmed).
    pub weapon: u32,
    /// 3D nametag text above the head (e.g. `"Lucia • 12m"`).
    pub nametag: Option<String>,
    /// Downed partner waiting for revive (highlights the nametag in red/gold).
    pub downed: bool,
}

#[derive(Default)]
struct PuppetRuntime {
    order: PuppetOrder,
    initialized: bool,
    protect_at: i64,
    flee_at: i64,
    walk_at: i64,
    walk_sent: Option<([f32; 3], f32)>,
    aim_at: i64,
    aim_sent: Option<([f32; 3], [f32; 3])>,
    crouch_prev: bool,
    duck_at: i64,
    cover_prev: bool,
    cover_check_at: i64,
    last_jump_seq: u32,
    unarmed: u32,
    applied_weapon: u32,
    weapon_at: i64,
    scan: Option<(u32, usize, i64)>,
}

struct ElectionState {
    last_frame: i64,
    chosen: i64,
    chosen_seen: i64,
    elect_start: i64,
    seen: Vec<(i64, i64, i64)>,
}

impl ElectionState {
    const fn new() -> Self {
        Self {
            last_frame: -1,
            chosen: -1,
            chosen_seen: 0,
            elect_start: -1,
            seen: Vec::new(),
        }
    }
}

static BASE: AtomicUsize = AtomicUsize::new(0);
static HOOK_SITE: AtomicUsize = AtomicUsize::new(0);
static ACTIVE: AtomicBool = AtomicBool::new(false);
static BUSY: AtomicBool = AtomicBool::new(false);
static ROT_DEGREES: AtomicBool = AtomicBool::new(false);

static ELECTION: Mutex<ElectionState> = Mutex::new(ElectionState::new());
static LOCAL_STATUS: Mutex<LocalScriptStatus> = Mutex::new(LocalScriptStatus {
    valid: false,
    frame: 0,
    jumping: false,
    crouching: false,
    in_cover: false,
    running: false,
    sprinting: false,
    swimming: false,
    climbing: false,
    falling: false,
    ragdoll: false,
    shooting: false,
    shot_seq: 0,
    dead: false,
    weapon: 0,
    aiming: false,
    aim_target: [0.0; 3],
    cam_pos: [0.0; 3],
    screen_busy: false,
    in_cutscene: false,
    env: None,
});
static PUPPETS: Mutex<Option<HashMap<usize, PuppetRuntime>>> = Mutex::new(None);
static WEAPON_CACHE: Mutex<Vec<(u32, u32)>> = Mutex::new(Vec::new());
static WORLD_TARGET: Mutex<Option<WorldEnv>> = Mutex::new(None);
static WORLD_NEXT_FRAME: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);
static SHOT_SEQ: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
static NAMETAGS: Mutex<Vec<ProjectedNametag>> = Mutex::new(Vec::new());
/// Damage requested by the network (partner shot / explosion): applied by the native on the script thread,
/// through the game damage event (normal death and AI reaction, without zeroing health in memory).
static DAMAGE_QUEUE: Mutex<Vec<([u64; 2], i32)>> = Mutex::new(Vec::new());

thread_local! {
    static REENTRANT: Cell<bool> = const { Cell::new(false) };
}

pub fn is_active() -> bool {
    ACTIVE.load(Ordering::Acquire) && LOCAL_STATUS.lock().unwrap_or_else(|e| e.into_inner()).valid
}

pub fn local_status() -> LocalScriptStatus {
    *LOCAL_STATUS.lock().unwrap_or_else(|e| e.into_inner())
}

/// Sets the exact Host clock and weather the Client should follow (or `None` on Host/Solo).
pub fn set_world_env_target(env: Option<WorldEnv>) {
    *WORLD_TARGET.lock().unwrap_or_else(|e| e.into_inner()) = env;
}

/// Returns every 3D nametag visible on screen this frame so the overlay can draw them.
pub fn projected_nametags() -> Vec<ProjectedNametag> {
    NAMETAGS.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// Updates (or registers) the animation/action orders for a puppet (`ped_ptr`).
pub fn upsert_puppet_order(ped_ptr: usize, order: PuppetOrder) {
    if ped_ptr == 0 || order.handle == [0, 0] {
        return;
    }
    let mut guard = PUPPETS.lock().unwrap_or_else(|e| e.into_inner());
    let map = guard.get_or_insert_with(HashMap::new);
    match map.entry(ped_ptr) {
        std::collections::hash_map::Entry::Occupied(mut e) => {
            let rt = e.get_mut();
            if rt.order.handle != order.handle {
                *rt = PuppetRuntime {
                    order,
                    ..PuppetRuntime::default()
                };
            } else {
                rt.order = order;
            }
        }
        std::collections::hash_map::Entry::Vacant(e) => {
            e.insert(PuppetRuntime {
                order,
                ..PuppetRuntime::default()
            });
        }
    }
}

/// Schedules real damage on a ped (`APPLY_DAMAGE_TO_PED`) for the next script frame.
pub fn queue_ped_damage(handle: [u64; 2], damage: i32) -> bool {
    if handle == [0, 0] || damage <= 0 || !is_active() {
        return false;
    }
    let mut q = DAMAGE_QUEUE.lock().unwrap_or_else(|e| e.into_inner());
    if q.len() >= 64 {
        return false;
    }
    q.push((handle, damage));
    true
}

/// Removes a puppet from script thread management (when destroyed or disconnected).
pub fn remove_puppet(ped_ptr: usize) {
    let mut guard = PUPPETS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(map) = guard.as_mut() {
        map.remove(&ped_ptr);
    }
}

/// Installs the hook at `PLAYER_PED_ID_HANDLER` (1.0.2.1). Returns `true` if installed.
pub fn install(game_base: usize) -> bool {
    if game_base == 0 || HOOK_SITE.load(Ordering::Acquire) != 0 {
        return HOOK_SITE.load(Ordering::Acquire) != 0;
    }
    let entry = game_base + PLAYER_PED_ID_HANDLER;
    // SAFETY: checks the exact 7 prologue bytes of build 1.0.2.1 before touching memory.
    let matches = unsafe {
        let slice = std::slice::from_raw_parts(entry as *const u8, PLAYER_PED_ID_PROLOGUE.len());
        slice == PLAYER_PED_ID_PROLOGUE
    };
    if !matches {
        return false;
    }

    let Some(thunk_addr) = alloc_near(entry, 4096) else {
        return false;
    };
    let code = build_before_thunk(
        on_player_ped_id as *const () as usize,
        &PLAYER_PED_ID_PROLOGUE,
        entry + PLAYER_PED_ID_PROLOGUE.len(),
    );
    let rel = (thunk_addr as i64) - ((entry + 5) as i64);
    let Ok(rel32) = i32::try_from(rel) else {
        return false;
    };

    // SAFETY: writes the thunk into the freshly allocated page and marks it RX; then applies jmp rel32 + 2 nops.
    unsafe {
        std::ptr::copy_nonoverlapping(code.as_ptr(), thunk_addr as *mut u8, code.len());
        let mut old = 0u32;
        if VirtualProtect(thunk_addr as *mut c_void, 4096, PAGE_EXECUTE_READ, &mut old) == 0 {
            return false;
        }
        FlushInstructionCache(GetCurrentProcess(), thunk_addr as *const c_void, code.len());

        let mut jmp = [0x90u8; 7];
        jmp[0] = 0xE9;
        jmp[1..5].copy_from_slice(&rel32.to_le_bytes());

        BASE.store(game_base, Ordering::Release);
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

/// Restores the 7 original bytes of `PLAYER_PED_ID_HANDLER` before unloading `coop_core.dll`.
pub fn uninstall() {
    ACTIVE.store(false, Ordering::Release);
    let entry = HOOK_SITE.swap(0, Ordering::AcqRel);
    if entry != 0 {
        // SAFETY: restores exactly the verified original prologue.
        unsafe {
            let mut old = 0u32;
            if VirtualProtect(
                entry as *mut c_void,
                PLAYER_PED_ID_PROLOGUE.len(),
                PAGE_EXECUTE_READWRITE,
                &mut old,
            ) != 0
            {
                std::ptr::copy_nonoverlapping(
                    PLAYER_PED_ID_PROLOGUE.as_ptr(),
                    entry as *mut u8,
                    PLAYER_PED_ID_PROLOGUE.len(),
                );
                let mut _dummy = 0u32;
                VirtualProtect(
                    entry as *mut c_void,
                    PLAYER_PED_ID_PROLOGUE.len(),
                    old,
                    &mut _dummy,
                );
                FlushInstructionCache(
                    GetCurrentProcess(),
                    entry as *const c_void,
                    PLAYER_PED_ID_PROLOGUE.len(),
                );
            }
        }
        // Waits for any call in flight to leave safely
        for _ in 0..50 {
            if !BUSY.load(Ordering::Acquire) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }
    if let Ok(mut map) = PUPPETS.lock() {
        *map = None;
    }
    if let Ok(mut tags) = NAMETAGS.lock() {
        tags.clear();
    }
    if let Ok(mut wt) = WORLD_TARGET.lock() {
        *wt = None;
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
            // SAFETY: tries to reserve nearby memory for the jmp rel32.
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

unsafe extern "C" fn on_player_ped_id(regs: *mut Regs) {
    if !ACTIVE.load(Ordering::Acquire) || REENTRANT.with(Cell::get) {
        return;
    }
    // SAFETY: `regs` points to registers saved on the stack by the thunk.
    let ctx = unsafe { (*regs).rcx };
    if ctx < 0x1_0000 || (ctx >> 47) != 0 || (ctx & 7) != 0 {
        return;
    }
    // SAFETY: a negative `argc` means an internal ID query, not a script frame.
    if unsafe { ((ctx + 0x10) as *const i32).read_unaligned() } < 0 {
        return;
    }
    if BUSY
        .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
        .is_err()
    {
        return;
    }
    REENTRANT.with(|r| r.set(true));
    let base = BASE.load(Ordering::Acquire);
    let _ = std::panic::catch_unwind(|| {
        // SAFETY: we are inside an active game script thread.
        unsafe { step_script_frame(base) };
    });
    REENTRANT.with(|r| r.set(false));
    BUSY.store(false, Ordering::Release);
}

#[inline]
fn vec3_cells(v: [f32; 3]) -> [u64; 2] {
    [
        u64::from(v[0].to_bits()) | (u64::from(v[1].to_bits()) << 32),
        u64::from(v[2].to_bits()),
    ]
}

#[inline]
fn cells_vec3(c: &[u64]) -> [f32; 3] {
    [
        f32::from_bits(c[0] as u32),
        f32::from_bits((c[0] >> 32) as u32),
        f32::from_bits(c[1] as u32),
    ]
}

fn aim_point_from_cam(cam: [f32; 3], rot: [f32; 3]) -> Option<[f32; 3]> {
    if !cam.iter().chain(rot.iter()).all(|v| v.is_finite()) {
        return None;
    }
    if rot[0].abs() > 3.3 || rot[2].abs() > 3.3 {
        ROT_DEGREES.store(true, Ordering::Relaxed);
    }
    let k = if ROT_DEGREES.load(Ordering::Relaxed) {
        std::f32::consts::PI / 180.0
    } else {
        1.0
    };
    let (pitch, yaw) = (rot[0] * k, rot[2] * k);
    let dir = [
        -yaw.sin() * pitch.cos(),
        yaw.cos() * pitch.cos(),
        pitch.sin(),
    ];
    let p = [
        cam[0] + dir[0] * 40.0,
        cam[1] + dir[1] * 40.0,
        cam[2] + dir[2] * 40.0,
    ];
    p.iter().all(|v| v.abs() < 50_000.0).then_some(p)
}

unsafe fn call_native(base: usize, rva: usize, args: &[u64]) -> [u64; 4] {
    let mut cells = Cells([0; 16]);
    let n = args.len().min(16);
    cells.0[..n].copy_from_slice(&args[..n]);
    let mut ret = Cells([0; 16]);
    let mut ctx = NativeCtx {
        args: cells.0.as_mut_ptr(),
        ret: ret.0.as_mut_ptr(),
        argc: n as i32,
        retc: 1,
    };
    // SAFETY: `rva` is a verified 1.0.2.1 native handler on the script thread.
    unsafe {
        let h: NativeHandler = std::mem::transmute(base + rva);
        h(&raw mut ctx);
    }
    [ret.0[0], ret.0[1], ret.0[2], ret.0[3]]
}

unsafe fn native_bool(base: usize, rva: usize, args: &[u64]) -> bool {
    // SAFETY: forwards to `call_native`.
    unsafe { call_native(base, rva, args)[0] as u8 != 0 }
}

unsafe fn call_int(base: usize, rva: usize) -> i64 {
    // SAFETY: handler with no arguments.
    unsafe { i64::from(call_native(base, rva, &[])[0] as i32) }
}

fn elect_thread(s: &mut ElectionState, frame: i64, thread: i64) -> bool {
    if s.chosen >= 0 {
        if thread == s.chosen {
            s.chosen_seen = frame;
            return true;
        }
        if frame - s.chosen_seen < LOST_FRAMES {
            return false;
        }
        s.chosen = -1;
        s.elect_start = -1;
    }
    if s.elect_start < 0 {
        s.elect_start = frame;
        s.seen.clear();
    }
    match s.seen.iter_mut().find(|e| e.0 == thread) {
        None => s.seen.push((thread, 1, frame)),
        Some(e) if e.2 != frame => {
            e.1 += 1;
            e.2 = frame;
        }
        Some(_) => {}
    }
    if frame - s.elect_start < ELECT_FRAMES || s.seen.is_empty() {
        return false;
    }
    let best = s
        .seen
        .iter()
        .max_by(|x, y| x.1.cmp(&y.1).then(y.0.cmp(&x.0)))
        .copied()
        .unwrap_or((thread, 0, frame));
    s.chosen = best.0;
    s.chosen_seen = frame;
    s.chosen == thread
}

fn dist3(a: [f32; 3], b: [f32; 3]) -> f32 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

unsafe fn step_script_frame(base: usize) {
    if base == 0 {
        return;
    }
    // SAFETY: frame/thread natives inside the active script thread.
    let frame = unsafe { call_int(base, GET_FRAME_COUNT_HANDLER) };
    let Ok(mut el) = ELECTION.try_lock() else {
        return;
    };
    if frame == el.last_frame {
        return;
    }
    // SAFETY: `GET_ID_OF_THIS_THREAD` native.
    let thread = unsafe { call_int(base, THIS_THREAD_HANDLER) };
    if thread <= 0 || !elect_thread(&mut el, frame, thread) {
        return;
    }
    el.last_frame = frame;
    drop(el);

    // 1. Read every real state of the local player (weapon, aim, crouch, jump, run, shot)
    // SAFETY: elected script thread, verified 1.0.2.1 natives.
    unsafe {
        crate::crash_log::crumb_script("script: estado local");
        let me = call_native(base, PLAYER_PED_ID_HANDLER, &[]);
        let g = [me[0], me[1]];
        let mut st = LocalScriptStatus {
            valid: true,
            frame,
            ..LocalScriptStatus::default()
        };
        if g != [0, 0] && native_bool(base, nat::DOES_ENTITY_EXIST, &g) {
            st.jumping = native_bool(base, nat::IS_PED_JUMPING, &g);
            st.in_cover = native_bool(base, nat::IS_PED_IN_COVER, &g);
            st.running = native_bool(base, nat::IS_PED_RUNNING, &g);
            st.sprinting = native_bool(base, nat::IS_PED_SPRINTING, &g);
            st.swimming = native_bool(base, nat::IS_PED_SWIMMING, &g);
            st.climbing = native_bool(base, nat::IS_PED_CLIMBING, &g);
            st.falling = native_bool(base, nat::IS_PED_FALLING, &g);
            st.ragdoll = native_bool(base, nat::IS_PED_RAGDOLL, &g);
            st.shooting = native_bool(base, nat::IS_PED_SHOOTING, &g);
            if st.shooting {
                SHOT_SEQ.fetch_add(1, Ordering::Relaxed);
            }
            st.shot_seq = SHOT_SEQ.load(Ordering::Relaxed);
            st.dead = native_bool(base, nat::IS_ENTITY_DEAD, &g);
            // Player crouch is not `TASK_DUCK` (`IS_PED_DUCKING` only sees the task): it measures the
            // head height above the ped root against the standing reference.
            let free = !(st.jumping
                || st.falling
                || st.ragdoll
                || st.swimming
                || st.climbing
                || st.dead
                || st.in_cover);
            st.crouching =
                native_bool(base, nat::IS_PED_DUCKING, &g) || (free && head_lowered(base, g));

            let mut wep_out = Cells([0; 16]);
            if native_bool(
                base,
                nat::GET_CURRENT_PED_WEAPON,
                &[g[0], g[1], wep_out.0.as_mut_ptr() as u64, 0, 1],
            ) {
                st.weapon = wep_out.0[0] as u32;
            }

            let player_idx = call_native(base, nat::GET_PLAYER_INDEX, &[])[0] as u32;
            let cam = cells_vec3(&call_native(base, nat::GET_GAMEPLAY_CAM_COORD, &[]));
            if cam.iter().all(|v| v.is_finite() && v.abs() < 50_000.0) {
                st.cam_pos = cam;
            }
            st.aiming = native_bool(base, nat::IS_PLAYER_FREE_AIMING, &[u64::from(player_idx)])
                || native_bool(base, nat::IS_AIM_CAM_ACTIVE, &[]);
            if st.aiming || st.shooting {
                let rot = cells_vec3(&call_native(base, nat::GET_GAMEPLAY_CAM_ROT, &[2]));
                if let Some(pt) = aim_point_from_cam(cam, rot) {
                    st.aim_target = pt;
                } else {
                    st.aiming = false;
                }
            }
        }
        crate::crash_log::crumb_script("script: fila de dano");
        let pending: Vec<([u64; 2], i32)> = DAMAGE_QUEUE
            .try_lock()
            .map(|mut q| std::mem::take(&mut *q))
            .unwrap_or_default();
        for (h, dmg) in pending {
            let hg = [h[0], h[1]];
            if native_bool(base, nat::DOES_ENTITY_EXIST, &hg)
                && !native_bool(base, nat::IS_ENTITY_DEAD, &hg)
            {
                call_native(
                    base,
                    nat::APPLY_DAMAGE_TO_PED,
                    &[h[0], h[1], u64::from(dmg as u32), 0, g[0], g[1], 0, 0],
                );
            }
        }

        st.screen_busy = native_bool(base, nat::IS_SCREEN_FADED_OUT, &[])
            || native_bool(base, nat::IS_SCREEN_FADING_OUT, &[])
            || native_bool(base, nat::GET_IS_LOADING_SCREEN_ACTIVE, &[])
            || native_bool(base, nat::IS_PLAYER_SWITCH_IN_PROGRESS, &[]);
        st.in_cutscene = native_bool(base, nat::IS_CUTSCENE_ACTIVE, &[]);

        // Exact clock read (h:m:s) and weather (type 1 + type 2 + blend)
        let h = call_native(base, nat::GET_CLOCK_HOURS, &[])[0] as i32;
        let m = call_native(base, nat::GET_CLOCK_MINUTES, &[])[0] as i32;
        let sec = call_native(base, nat::GET_CLOCK_SECONDS, &[])[0] as i32;
        if (0..24).contains(&h) && (0..60).contains(&m) && (0..60).contains(&sec) {
            let mut wa = [0u64; 2];
            let mut wb = [0u64; 2];
            let mut wc = [0u64; 4];
            call_native(
                base,
                nat::GET_CURR_WEATHER_STATE,
                &[
                    wa.as_mut_ptr() as u64,
                    wb.as_mut_ptr() as u64,
                    wc.as_mut_ptr() as u64,
                ],
            );
            let mix = f32::from_bits(wc[0] as u32);
            st.env = Some(WorldEnv {
                clock: [h as u8, m as u8, sec as u8],
                weather: [wa[0] as u32, wb[0] as u32],
                mix: if mix.is_finite() {
                    mix.clamp(0.0, 1.0)
                } else {
                    0.0
                },
            });
        }

        crate::crash_log::crumb_script("script: weather/time");
        // Native weather/time sync on the Client (at most once per second and never in a cutscene!)
        if !st.screen_busy && !st.in_cutscene && frame >= WORLD_NEXT_FRAME.load(Ordering::Relaxed) {
            WORLD_NEXT_FRAME.store(frame + 60, Ordering::Relaxed);
            if let Some(target) = WORLD_TARGET.try_lock().ok().and_then(|t| *t)
                && let Some(mine) = st.env
            {
                let mins = |c: [u8; 3]| i32::from(c[0]) * 60 + i32::from(c[1]);
                let d = (mins(mine.clock) - mins(target.clock)).rem_euclid(1440);
                if d.min(1440 - d) > 3 {
                    call_native(
                        base,
                        nat::SET_CLOCK_TIME,
                        &[
                            u64::from(target.clock[0]),
                            u64::from(target.clock[1]),
                            u64::from(target.clock[2]),
                            0,
                        ],
                    );
                }
                if target.weather[0] != 0 && mine.weather != target.weather {
                    call_native(
                        base,
                        nat::SET_CURR_WEATHER_STATE,
                        &[
                            u64::from(target.weather[0]),
                            u64::from(target.weather[1]),
                            u64::from(target.mix.to_bits()),
                            1,
                        ],
                    );
                }
            }
        }

        if let Ok(mut dst) = LOCAL_STATUS.try_lock() {
            *dst = st;
        }

        // 2. Apply real tasks to every registered puppet (online friends) and project 3D Nametags
        let Ok(mut guard) = PUPPETS.try_lock() else {
            return;
        };
        let Some(map) = guard.as_mut() else {
            if let Ok(mut tags) = NAMETAGS.try_lock() {
                tags.clear();
            }
            return;
        };
        let mut tags_out = Vec::with_capacity(map.len());
        for rt in map.values_mut() {
            let pg = rt.order.handle;
            if pg == [0, 0] || !native_bool(base, nat::DOES_ENTITY_EXIST, &pg) {
                continue;
            }

            // Projects the 3D Nametag above the friend head (except during cutscenes/loading)
            if !st.screen_busy
                && !st.in_cutscene
                && let Some(label) = &rt.order.nametag
                && !label.is_empty()
            {
                let pos = cells_vec3(&call_native(
                    base,
                    nat::GET_ENTITY_COORDS,
                    &[pg[0], pg[1], 1],
                ));
                if pos.iter().all(|v| v.is_finite()) {
                    let head = vec3_cells([pos[0], pos[1], pos[2] + 1.15]);
                    let mut sx = [0u64; 2];
                    let mut sy = [0u64; 2];
                    let on = native_bool(
                        base,
                        nat::GET_SCREEN_COORD_FROM_WORLD_COORD,
                        &[
                            head[0],
                            head[1],
                            sx.as_mut_ptr() as u64,
                            sy.as_mut_ptr() as u64,
                        ],
                    );
                    let (x, y) = (f32::from_bits(sx[0] as u32), f32::from_bits(sy[0] as u32));
                    if on && (0.02..=0.98).contains(&x) && (0.04..=0.94).contains(&y) {
                        tags_out.push(ProjectedNametag {
                            x_norm: x,
                            y_norm: y,
                            text: label.clone(),
                            downed: rt.order.downed,
                        });
                    }
                }
            }

            if !rt.initialized {
                rt.initialized = true;
                call_native(base, nat::ACTIVATE_PHYSICS, &pg);
            }
            crate::crash_log::crumb_script("script: puppet protecao");
            if frame >= rt.protect_at {
                rt.protect_at = frame + 120;
                call_native(
                    base,
                    nat::SET_ENTITY_AS_MISSION_ENTITY,
                    &[pg[0], pg[1], 1, 1],
                );
                call_native(base, nat::SET_ENTITY_INVINCIBLE, &[pg[0], pg[1], 1]);
                call_native(base, nat::SET_ENTITY_CAN_BE_DAMAGED, &[pg[0], pg[1], 0]);
                call_native(base, nat::SET_PED_CAN_RAGDOLL, &[pg[0], pg[1], 0]);
                call_native(
                    base,
                    nat::SET_PED_CAN_RAGDOLL_FROM_PLAYER_IMPACT,
                    &[pg[0], pg[1], 0],
                );
                call_native(
                    base,
                    nat::SET_BLOCKING_OF_NON_TEMPORARY_EVENTS,
                    &[pg[0], pg[1], 1],
                );
                call_native(base, nat::SET_PED_KEEP_TASK, &[pg[0], pg[1], 1]);
                call_native(base, nat::SET_PED_FLEE_ATTRIBUTES, &[pg[0], pg[1], 0, 0]);
                call_native(base, nat::SET_ENTITY_VISIBLE, &[pg[0], pg[1], 1]);
                call_native(base, nat::FREEZE_ENTITY_POSITION, &[pg[0], pg[1], 0]);
                call_native(base, nat::SET_ENTITY_DYNAMIC, &[pg[0], pg[1], 1]);
            }

            // If the friend is seated inside a car, NEVER emit on-foot tasks (avoids ejecting it from the seat!)
            if rt.order.in_vehicle {
                rt.walk_sent = None;
                rt.aim_sent = None;
                rt.crouch_prev = false;
                rt.cover_prev = false;
                continue;
            }
            if frame >= rt.flee_at {
                rt.flee_at = frame + 12;
                if native_bool(base, nat::IS_PED_FLEEING, &pg) {
                    call_native(
                        base,
                        nat::CLEAR_PED_TASKS_IMMEDIATELY,
                        &[pg[0], pg[1], 0, 0],
                    );
                    call_native(base, nat::SET_PED_FLEE_ATTRIBUTES, &[pg[0], pg[1], 0, 0]);
                    call_native(
                        base,
                        nat::SET_BLOCKING_OF_NON_TEMPORARY_EVENTS,
                        &[pg[0], pg[1], 1],
                    );
                    rt.walk_sent = None;
                }
            }

            crate::crash_log::crumb_script("script: puppet weapon");
            // Real weapon in hand (checks/equips/searches the collection)
            if frame >= rt.weapon_at {
                rt.weapon_at = frame + 12;
                step_puppet_weapon(base, rt, pg, frame);
            }

            crate::crash_log::crumb_script("script: puppet pulo");
            // Jump (`TASK_JUMP`)
            if rt.order.jump_seq != rt.last_jump_seq {
                rt.last_jump_seq = rt.order.jump_seq;
                call_native(base, nat::TASK_JUMP, &[pg[0], pg[1], 0]);
                rt.walk_sent = None;
            }

            crate::crash_log::crumb_script("script: puppet cobertura");
            // Cover (`TASK_PUT_PED_DIRECTLY_INTO_COVER` at the partner position)
            if let Some(cp) = rt.order.cover_at {
                if !rt.cover_prev
                    || (frame >= rt.cover_check_at && !native_bool(base, nat::IS_PED_IN_COVER, &pg))
                {
                    rt.cover_check_at = frame + 120;
                    let c = vec3_cells(cp);
                    call_native(
                        base,
                        nat::TASK_PUT_PED_DIRECTLY_INTO_COVER,
                        &[
                            pg[0],
                            pg[1],
                            c[0],
                            c[1],
                            u64::from((-1i32) as u32),
                            1,
                            u64::from(0.25f32.to_bits()),
                            0,
                            0,
                            0,
                            1,
                            0,
                            0,
                        ],
                    );
                }
                rt.cover_prev = true;
                rt.crouch_prev = false;
                rt.walk_sent = None;
                rt.aim_sent = None;
                continue;
            } else if rt.cover_prev {
                rt.cover_prev = false;
                call_native(base, nat::TASK_STAND_STILL, &[pg[0], pg[1], 100]);
                rt.walk_sent = None;
            }

            crate::crash_log::crumb_script("script: puppet agachar");
            // Standing crouch (`TASK_DUCK`) versus stand up; a crouched walk keeps the step setup.
            let want_crouch = rt.order.crouch && rt.order.aim.is_none() && rt.order.walk.is_none();
            if want_crouch {
                if !rt.crouch_prev || frame >= rt.duck_at {
                    rt.duck_at = frame + 90;
                    call_native(
                        base,
                        nat::TASK_DUCK,
                        &[pg[0], pg[1], u64::from((-1i32) as u32)],
                    );
                }
                rt.walk_sent = None;
            } else if rt.crouch_prev {
                // Stood up: ends TASK_DUCK gently
                call_native(base, nat::TASK_STAND_STILL, &[pg[0], pg[1], 100]);
                rt.walk_sent = None;
            }
            rt.crouch_prev = want_crouch;

            crate::crash_log::crumb_script("script: puppet mira");
            // Aim while walking (`TASK_GO_TO_COORD_WHILE_AIMING_AT_COORD`)
            if let Some((go, at)) = rt.order.aim {
                let moved = rt
                    .aim_sent
                    .is_none_or(|(g0, a0)| dist3(g0, go) > 1.0 || dist3(a0, at) > 2.2);
                if frame >= rt.aim_at && (moved || frame >= rt.aim_at + 45) {
                    rt.aim_at = frame + 12;
                    rt.aim_sent = Some((go, at));
                    let (g2, a2) = (vec3_cells(go), vec3_cells(at));
                    call_native(
                        base,
                        nat::TASK_GO_TO_COORD_WHILE_AIMING_AT_COORD,
                        &[
                            pg[0],
                            pg[1],
                            g2[0],
                            g2[1],
                            a2[0],
                            a2[1],
                            u64::from(0.5f32.to_bits()),
                            u64::from(1.5f32.to_bits()),
                            0,
                            1,
                            0,
                            0,
                            0,
                        ],
                    );
                }
                rt.walk_sent = None;
                continue;
            } else {
                rt.aim_sent = None;
            }

            crate::crash_log::crumb_script("script: puppet andar");
            // Walk / Trot / Run (`TASK_GO_TO_COORD_ANY_MEANS`) or Stop (`TASK_STAND_STILL`)
            if !want_crouch {
                match rt.order.walk {
                    Some((t, spd)) if frame >= rt.walk_at => {
                        let resend = rt.walk_sent.is_none_or(|(t0, s0)| {
                            dist3(t0, t) > 1.3
                                || (s0 - spd).abs() > 0.35
                                || frame >= rt.walk_at + 55
                        });
                        if resend {
                            rt.walk_at = frame + 15;
                            rt.walk_sent = Some((t, spd));
                            let c = vec3_cells(t);
                            call_native(
                                base,
                                nat::TASK_GO_TO_COORD_ANY_MEANS,
                                &[
                                    pg[0],
                                    pg[1],
                                    c[0],
                                    c[1],
                                    u64::from(spd.clamp(1.0, 3.0).to_bits()),
                                    0,
                                    0,
                                    0,
                                    0,
                                    u64::from((-1.0f32).to_bits()),
                                ],
                            );
                        }
                    }
                    None if rt.walk_sent.is_some() => {
                        rt.walk_sent = None;
                        call_native(base, nat::TASK_STAND_STILL, &[pg[0], pg[1], 1500]);
                    }
                    _ => {}
                }
            }
        }
        if let Ok(mut tags) = NAMETAGS.try_lock() {
            *tags = tags_out;
        }
    }
}

thread_local! {
    /// Head bone that answered (0 = not found yet) and the standing reference height.
    static HEAD_BONE: Cell<u64> = const { Cell::new(0) };
    static HEAD_REF: Cell<f32> = const { Cell::new(0.0) };
}

/// `true` if the head sits well below the standing height (crouched / sneaking).
unsafe fn head_lowered(base: usize, g: [u64; 2]) -> bool {
    // SAFETY: script thread; `GET_PED_BONE_COORDS(ped, bone, offset)` and `GET_ENTITY_COORDS`.
    unsafe {
        let root = cells_vec3(&call_native(base, nat::GET_ENTITY_COORDS, &[g[0], g[1], 1]));
        let bone_dz = |id: u64| {
            let z = vec3_cells([0.0; 3]);
            let b = cells_vec3(&call_native(
                base,
                nat::GET_PED_BONE_COORDS,
                &[g[0], g[1], id, z[0], z[1]],
            ));
            let d = dist3(b, root);
            (b.iter().all(|v| v.is_finite()) && (0.15..1.4).contains(&d)).then(|| b[2] - root[2])
        };
        let mut bone = HEAD_BONE.with(Cell::get);
        if bone == 0 {
            // RAGE SKEL_Head (GTA V / RDR2).
            bone = [31086u64, 21030]
                .into_iter()
                .find(|&id| bone_dz(id).is_some())
                .unwrap_or(u64::MAX);
            HEAD_BONE.with(|c| c.set(bone));
        }
        if bone == u64::MAX {
            return false;
        }
        let Some(dz) = bone_dz(bone) else {
            return false;
        };
        let mut r = HEAD_REF.with(Cell::get);
        if r == 0.0 || dz > r {
            r = dz;
        } else if dz > r - 0.12 {
            // Standing: tracks slowly (a clothing/character change alters the height).
            r = r * 0.995 + dz * 0.005;
        }
        HEAD_REF.with(|c| c.set(r));
        dz < r - 0.28
    }
}

unsafe fn step_puppet_weapon(base: usize, rt: &mut PuppetRuntime, pg: [u64; 2], frame: i64) {
    // SAFETY: called on the script thread with the entity already validated by `DOES_ENTITY_EXIST`.
    unsafe {
        if rt.unarmed == 0 {
            rt.unarmed = call_native(base, nat::GET_DEFAULT_UNARMED_WEAPON_HASH, &pg)[0] as u32;
        }
        let target = if rt.order.weapon == 0 {
            rt.unarmed
        } else {
            rt.order.weapon
        };
        if target == 0 || (target == rt.applied_weapon && rt.scan.is_none()) {
            return;
        }
        let has = target == rt.unarmed
            || native_bool(
                base,
                nat::HAS_PED_GOT_WEAPON,
                &[pg[0], pg[1], u64::from(target), 0, 0],
            );
        if has {
            call_native(
                base,
                nat::SET_CURRENT_PED_WEAPON,
                &[pg[0], pg[1], u64::from(target), 1, 0, 0, 0, 0],
            );
            if let Some((w, idx, _)) = rt.scan.take()
                && w == target
                && let Ok(mut cache) = WEAPON_CACHE.try_lock()
                && !cache.iter().any(|e| e.0 == w)
            {
                cache.push((w, WEAPON_COLLECTIONS[idx]));
            }
            rt.applied_weapon = target;
            return;
        }
        let next = match rt.scan {
            Some((w, idx, at)) if w == target => {
                if frame < at {
                    return;
                }
                idx + 1
            }
            _ => WEAPON_CACHE
                .try_lock()
                .ok()
                .and_then(|c| {
                    c.iter()
                        .find(|e| e.0 == target)
                        .and_then(|e| WEAPON_COLLECTIONS.iter().position(|&col| col == e.1))
                })
                .unwrap_or(0),
        };
        if next >= WEAPON_COLLECTIONS.len() {
            rt.scan = None;
            rt.applied_weapon = target;
            return;
        }
        call_native(
            base,
            nat::GIVE_WEAPON_COLLECTION_TO_PED,
            &[
                pg[0],
                pg[1],
                u64::from(WEAPON_COLLECTIONS[next]),
                u64::from(LOADOUT_TYPE),
            ],
        );
        rt.scan = Some((target, next, frame + 45));
    }
}
