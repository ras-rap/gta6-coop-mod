//! Full Co-op session state machine v1.4.0 on the main thread:
//! - In-Game Visual Menu (`F5`: Create Room / Join Room / Duo / World / Heists)
//! - Natural Ride Along with `Y` / `Triangle` (XInput Controller) or `F` (Keyboard) with no duplicated car
//! - Floating 3D nametags above the friends' heads (`GET_SCREEN_COORD_FROM_WORLD_COORD`)
//! - Cinematic Sky Transition (Zoom Out -> Flight into the Clouds -> Sync -> Zoom In)
//! - Script Thread Bridge 1.0.2.1: walk/run, crouch, jump, real weapons, aim/shoot, exact weather/time, cutscenes
//! - Real voice & Cursing (`PgUp`/`PgDn`/Controller `LB+D-Pad`) with automatic NPC replies
//! - Replication of 24 NPCs + Police Cruisers with siren + Bags/Loot + Co-op Heists

use crate::config::{CoopConfig, RolePref, log_core};
use crate::engine::{GameEngine, LocalSnapshot, LocoState, dist_sq};
use crate::crash_log;
use crate::explosion_hook;
use crate::heist::{HeistKind, HeistManager};
use crate::input::{
    GamepadTracker, XINPUT_GAMEPAD_DPAD_LEFT, XINPUT_GAMEPAD_DPAD_RIGHT,
    XINPUT_GAMEPAD_LEFT_SHOULDER, XINPUT_GAMEPAD_X, XINPUT_GAMEPAD_Y,
};
use crate::net::{NetClient, NetIn, NetOut, PublicRoom, fetch_public_rooms_async};
use crate::overlay::{HudSnapshot, NametagUi, OverlayUi, RoomEntryUi, UiAction};
use crate::script_bridge::{self, PuppetOrder, WorldEnv};
use crate::sky_cam::SkyTransition;
use coop_proto::glide::Glide;
use coop_proto::tracker::{EntityTracker, SlotChange};
use coop_proto::{
    CoopEvent, EntitySnap, NO_RIDING_SLOT, PlayerState, Protag, Roster, SEAT_DRIVER, SEAT_ON_FOOT,
    eflags, ekind, gait_bits, pflags, room_key_from_code, speech_cat,
};
use std::collections::{HashMap, HashSet};
use std::process::Command;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

const VK_CONTROL: i32 = 0x11;
const VK_PRIOR: i32 = 0x21; // PageUp: Curse / Insult (NPC replies!)
const VK_NEXT: i32 = 0x22; // PageDown: Greet / Talk (NPC replies!)
const VK_END: i32 = 0x23;
const VK_E: i32 = 0x45; // E: Pick up a synced bag/loot/jewel from the ground
const VK_F: i32 = 0x46; // F: Natural Ride Along in the friend's car (along with Y/Triangle on the controller!)
const VK_F8: i32 = 0x77;
const VK_F11: i32 = 0x7A;
const VK_F12: i32 = 0x7B;

const ITEM_BAG_OF_CASH: u32 = 0x0c46_4432;
const ITEM_JEWELRY: u32 = 0x961e_de90;
const OBJECT_SCAN_INTERVAL: Duration = Duration::from_millis(200);
const WORLD_SETTLE_DELAY: Duration = Duration::from_secs(4);

const PLAYER_SEND_INTERVAL: Duration = Duration::from_millis(33); // 30 Hz
const ENTITY_SEND_INTERVAL: Duration = Duration::from_millis(166); // 6 Hz
const HUD_PUSH_INTERVAL: Duration = Duration::from_millis(100); // 10 Hz
const HOST_SILENCE_TIMEOUT: Duration = Duration::from_secs(4);
const SPAWN_COOLDOWN: Duration = Duration::from_millis(150);
const REVIVE_BLEEDOUT: Duration = Duration::from_secs(180);

#[link(name = "user32")]
unsafe extern "system" {
    fn GetAsyncKeyState(vkey: i32) -> i16;
}

fn is_key_down(vk: i32) -> bool {
    // SAFETY: Win32 key state read.
    unsafe { (GetAsyncKeyState(vk) as u16 & 0x8000) != 0 }
}

fn key_pressed(vk: i32, prev: &mut bool) -> bool {
    let now = is_key_down(vk);
    let edge = now && !*prev;
    *prev = now;
    edge
}

struct RemotePeer {
    last_state: PlayerState,
    glide: Glide,
    /// Last path pull while the ped is running (at most 1 every 1.5 s).
    last_path_fix: Instant,
    ped_ptr: usize,
    veh_ptr: usize,
    /// `true` when the ped is the real story protagonist reused (do not destroy on leave!).
    story_owned: bool,
    /// `true` when the friend is sitting as a passenger inside OUR local car.
    riding_my_veh: bool,
    script_handle: [u64; 2],
    equipped_weapon: u32,
    applied_outfit: u32,
    applied_duffel: bool,
    jump_seq: u32,
    prev_jumping: bool,
    shot_aim_until: Option<(Instant, [f32; 3])>,
    loco: Option<LocoState>,
    last_seen: Instant,
}

struct OwnedDrop {
    ptr: usize,
    last_pos: [f32; 3],
}

struct RemoteDrop {
    ptr: usize,
    model_hash64: u64,
    item_hash: u32,
    cash_value: u32,
    pos: [f32; 3],
    heading: f32,
    spawn_requested: bool,
    attach_tries: u8,
}

struct ReplicatedNpc {
    ped_ptr: usize,
    glide: Glide,
    last_snap: EntitySnap,
    equipped_weapon: u32,
    last_hp: f32,
    loco: Option<LocoState>,
}

pub struct CoopSession {
    cfg: CoopConfig,
    engine: GameEngine,
    net: Option<NetClient>,
    ui: Option<OverlayUi>,
    heist: HeistManager,
    roster: Option<Roster>,
    active: bool,
    show_hud: bool,
    show_nametags: bool,
    seq: u32,
    ent_seq: u32,
    last_player_send: Instant,
    last_entity_send: Instant,
    last_hud_push: Instant,
    last_spawn_at: Instant,
    last_shot_sent: Instant,
    last_purge_at: Instant,
    world_ready_since: Option<Instant>,
    last_host_heard: Option<Instant>,
    applied_join_setup: bool,
    peers: HashMap<u8, RemotePeer>,
    tracker: EntityTracker,
    npc_slots: HashMap<usize, ReplicatedNpc>,
    downed_since: Option<Instant>,
    pending_swap_from: Option<(u8, u8, Instant)>,
    sky: Option<SkyTransition>,
    public_rooms: Vec<PublicRoom>,
    rooms_rx: Option<Receiver<Vec<PublicRoom>>>,
    toast: Option<(String, Instant)>,
    gamepad: GamepadTracker,
    f11_prev: bool,
    f12_prev: bool,
    f8_prev: bool,
    last_shot_seq: u32,
    last_radio_sent: Instant,
    last_radio_apply: Instant,
    /// Last radio received from each partner: `(when, station, track, position)`.
    peer_radio: HashMap<u8, (Instant, u8, u32, f32)>,
    veh_dump_seq: u32,
    end_prev: bool,
    pgup_prev: bool,
    pgdn_prev: bool,
    e_prev: bool,
    f_prev: bool,
    /// `(peer_slot, peer_veh_ptr, seat_idx)` when the local player is riding in the friend's car.
    local_riding: Option<(u8, usize, i8)>,
    local_has_duffel: bool,
    next_drop_id: u32,
    last_obj_scan: Instant,
    baseline_objects: HashSet<usize>,
    baseline_origin: Option<[f32; 3]>,
    owned_drops: HashMap<u32, OwnedDrop>,
    remote_drops: HashMap<u32, RemoteDrop>,
    was_local_speaking: bool,
    last_speech_sent: Instant,
    pending_speech_reply: Option<(usize, u8, Instant)>,
    last_weather_applied: u32,
    last_wanted_applied: u8,
    last_wanted_push: Instant,
    shared_slowmo_target: f32,
    prev_local_sample: Option<([f32; 3], Instant)>,
    local_vel: [f32; 3],
}

impl CoopSession {
    pub fn new(game_base: usize, cfg: CoopConfig, rvas: crate::rvas::Rvas) -> Self {
        // ALWAYS starts in safe Solo Mode (no automatic connection at boot!).
        // The player only joins the network when clicking "Create Room" or "Join Room" via [F5].
        log_core(
            &cfg.stuff_dir,
            &format!(
                "Safe solo mode at boot (relay={}, room='{}', name='{}'); use [F5] to Create/Join.",
                cfg.relay_addr, cfg.room_code, cfg.player_name
            ),
        );
        let rooms_rx = Some(fetch_public_rooms_async(&cfg.relay_addr));

        let now = Instant::now();
        Self {
            cfg,
            engine: GameEngine::new(game_base, rvas),
            net: None,
            ui: None,
            heist: HeistManager::default(),
            roster: None,
            active: false,
            show_hud: true,
            show_nametags: true,
            seq: 0,
            ent_seq: 0,
            last_player_send: now - PLAYER_SEND_INTERVAL,
            last_entity_send: now - ENTITY_SEND_INTERVAL,
            last_hud_push: now - HUD_PUSH_INTERVAL,
            last_spawn_at: now - SPAWN_COOLDOWN,
            last_shot_sent: now - Duration::from_secs(1),
            last_purge_at: now - Duration::from_secs(5),
            world_ready_since: None,
            last_host_heard: None,
            applied_join_setup: false,
            peers: HashMap::new(),
            tracker: EntityTracker::default(),
            npc_slots: HashMap::new(),
            downed_since: None,
            pending_swap_from: None,
            sky: None,
            public_rooms: Vec::new(),
            rooms_rx,
            toast: Some((
                "GTA VI Co-op v1.4.10 (Solo Mode)! [F5] Create or Join a Room".into(),
                now,
            )),
            gamepad: GamepadTracker::default(),
            f11_prev: false,
            f12_prev: false,
            f8_prev: false,
            last_shot_seq: 0,
            last_radio_sent: now,
            last_radio_apply: now,
            peer_radio: HashMap::new(),
            veh_dump_seq: 0,
            end_prev: false,
            pgup_prev: false,
            pgdn_prev: false,
            e_prev: false,
            f_prev: false,
            local_riding: None,
            local_has_duffel: false,
            next_drop_id: 1,
            last_obj_scan: now - OBJECT_SCAN_INTERVAL,
            baseline_objects: HashSet::new(),
            baseline_origin: None,
            owned_drops: HashMap::new(),
            remote_drops: HashMap::new(),
            was_local_speaking: false,
            last_speech_sent: now - Duration::from_secs(5),
            pending_speech_reply: None,
            last_weather_applied: 0,
            last_wanted_applied: 0,
            last_wanted_push: now,
            shared_slowmo_target: 1.0,
            prev_local_sample: None,
            local_vel: [0.0; 3],
        }
    }

    fn peer_display_name(&self, slot: u8, protag: u8) -> String {
        if let Some(r) = &self.roster
            && let Some(name) = r.names.get(slot as usize)
            && !name.is_empty()
        {
            return name.clone();
        }
        match Protag::from_u8(protag) {
            Protag::Jason => "Jason".into(),
            Protag::Lucia => "Lucia".into(),
            Protag::Custom => format!("Partner {slot}"),
        }
    }

    fn set_toast(&mut self, msg: impl Into<String>) {
        let s = msg.into();
        log_core(&self.cfg.stuff_dir, &format!("[HUD] {s}"));
        self.toast = Some((s, Instant::now()));
    }

    fn is_host(&self) -> bool {
        match self.cfg.force_role {
            RolePref::Host => true,
            RolePref::Client => false,
            RolePref::Auto => self.roster.as_ref().is_none_or(Roster::is_host),
        }
    }

    fn my_slot(&self) -> u8 {
        self.roster.as_ref().map(|r| r.my_index).unwrap_or(0)
    }

    pub fn tick(&mut self) {
        crash_log::crumb("tick");
        let now = Instant::now();

        // End toggles Co-op on/paused live
        if key_pressed(VK_END, &mut self.end_prev) {
            self.toggle_coop();
        }

        let local_opt = if !self.engine.is_paused() {
            self.engine.read_local_snapshot()
        } else {
            None
        };

        // Creates the Overlay only after the game world loaded (`local_player_ped != 0`),
        // ensuring the LarpCity D3D12 SwapChain never captures the overlay window!
        if self.ui.is_none() && local_opt.is_some() {
            let initial_hud = HudSnapshot {
                active: self.active,
                show_hud: self.show_hud,
                show_nametags: self.show_nametags,
                is_host: self.is_host(),
                online: 1,
                room_max: 4,
                room_code: self.cfg.room_code.clone(),
                player_name: self.cfg.player_name.clone(),
                protag_name: "Loading...".into(),
                anti_slowmo: self.cfg.anti_slowmo,
                shared_slowmo: self.cfg.shared_slowmo,
                sync_npcs: self.cfg.sync_npcs,
                suppress_pop: self.cfg.suppress_client_population,
                revive_enabled: self.cfg.revive_enabled,
                toast: self.toast.clone(),
                ..HudSnapshot::default()
            };
            self.ui = Some(OverlayUi::start(initial_hud));
            log_core(
                &self.cfg.stuff_dir,
                "OverlayUi started after world load (safe SwapChain).",
            );
        }

        // Processes the room list received in the background (GET /salas)
        if let Some(rx) = &self.rooms_rx
            && let Ok(list) = rx.try_recv()
        {
            self.public_rooms = list;
            self.rooms_rx = None;
        }

        // Processes actions clicked in the Visual Menu (F5)
        self.drain_ui_actions(now, local_opt.as_ref());

        // Updates the HUD Overlay at 10 Hz
        if now.duration_since(self.last_hud_push) >= HUD_PUSH_INTERVAL {
            self.last_hud_push = now;
            self.push_hud_snapshot(local_opt.as_ref());
        }

        if key_pressed(VK_F8, &mut self.f8_prev)
            && is_key_down(VK_CONTROL)
            && let Some(l) = local_opt.as_ref()
        {
            self.capture_vehicle_dump(l);
        }

        if !self.active || self.engine.is_paused() {
            return;
        }
        let Some(local) = local_opt else {
            return;
        };

        // Estimates the local player's real instantaneous speed (smoothed) for the network and Partner Bot
        if let Some((prev_p, prev_t)) = self.prev_local_sample {
            let dt = now.duration_since(prev_t).as_secs_f32();
            if dt >= 0.04 {
                let raw_v = [
                    (local.pos[0] - prev_p[0]) / dt,
                    (local.pos[1] - prev_p[1]) / dt,
                    (local.pos[2] - prev_p[2]) / dt,
                ];
                let spd = raw_v[0].hypot(raw_v[1]);
                if spd < 60.0 {
                    for (dst, &src) in self.local_vel.iter_mut().zip(raw_v.iter()) {
                        *dst = *dst * 0.45 + src * 0.55;
                    }
                } else {
                    self.local_vel = [0.0; 3];
                }
                self.prev_local_sample = Some((local.pos, now));
            }
        } else {
            self.prev_local_sample = Some((local.pos, now));
        }

        // Waits for the world to settle for 4 s (outside loading/fade/cutscene) before
        // running puppet/NPC spawn, teleport or weather/stars application, avoids a crash at boot!
        let sc_now = script_bridge::local_status();
        if sc_now.valid && !sc_now.screen_busy && !sc_now.in_cutscene {
            self.world_ready_since.get_or_insert(now);
        } else {
            self.world_ready_since = None;
        }
        let world_settled = self
            .world_ready_since
            .is_some_and(|t| now.duration_since(t) >= WORLD_SETTLE_DELAY);

        // 1. Anti-Slow-Motion (LB weapon wheel, radio, Focus -> real time 1.0x)
        if world_settled {
            if self.cfg.anti_slowmo && !self.cfg.shared_slowmo {
                self.engine.enforce_realtime_clock();
            } else if self.cfg.shared_slowmo && self.shared_slowmo_target < 0.98 {
                self.engine
                    .apply_shared_timescale(self.shared_slowmo_target);
            }
        }

        // 2. Drain UDP network messages
        self.drain_network(now, &local, world_settled);

        // 3. Client on the Host's Save: safe teleport after the world settled + local suppression
        if !self.is_host() {
            if world_settled {
                self.handle_client_join_setup(&local);
            }
            let host_alive = world_settled
                && self
                    .last_host_heard
                    .is_some_and(|t| now.duration_since(t) < HOST_SILENCE_TIMEOUT);
            let suppress = self.cfg.suppress_client_population && host_alive;
            self.engine.set_local_population_suppressed(suppress);
            if suppress
                && self.cfg.sync_npcs
                && now.duration_since(self.last_purge_at) >= Duration::from_millis(1500)
            {
                self.last_purge_at = now;
                let mut keep = Vec::with_capacity(1 + self.peers.len() + self.npc_slots.len());
                keep.push(local.ped_ptr);
                for p in self.peers.values() {
                    if p.ped_ptr != 0 {
                        keep.push(p.ped_ptr);
                    }
                }
                for r in self.npc_slots.values() {
                    if r.ped_ptr != 0 {
                        keep.push(r.ped_ptr);
                    }
                }
                let _ =
                    self.engine
                        .purge_local_ambient_peds(local.pos, self.cfg.npc_radius, &keep, 6);
            }
            if !host_alive && !self.npc_slots.is_empty() {
                self.cleanup_replicated_entities();
            }
        } else {
            self.engine.set_local_population_suppressed(false);
            // Updates the Co-op Heist machine on the Host
            if world_settled
                && let Some(ev) = self.heist.tick_host(&self.engine, &local)
                && let Some(net) = &self.net
            {
                let _ = net.tx.send(NetOut::Event(ev));
            }
        }

        // 4. Revive system + cutscene protection
        self.gamepad.poll();
        if world_settled {
            crash_log::crumb("step_revive");
            self.step_revive(now, &local);
            // 5. Quick shortcuts (Keyboard + Xbox/PS Controller), Natural Ride Along Y/F, Shots, Speech and Bags
            crash_log::crumb("step_natural_ride");
            self.step_natural_ride(&local);
            crash_log::crumb("step_hotkeys");
            self.step_hotkeys(now, &local);
            crash_log::crumb("step_local_shooting");
            self.step_local_shooting(now, &local, &sc_now);
            crash_log::crumb("step_local_explosions");
            self.step_local_explosions();
            crash_log::crumb("step_radio_sync");
            self.step_radio_sync(now, &local);
            crash_log::crumb("step_speech_sync");
            self.step_speech_sync(now, &local);
            crash_log::crumb("step_world_drops");
            self.step_world_drops(now, &local);
        }

        // 6. Cinematic Sky animation when entering a room (Zoom Out -> Flight -> Zoom In)
        if let Some(sky) = &mut self.sky {
            let host_pos = self.peers.get(&0).map(|p| p.last_state.pos);
            let done = sky.tick(now, host_pos, self.applied_join_setup);
            if done {
                let label = sky.room_label.clone();
                let synced = sky.world_synced;
                self.sky = None;
                if synced {
                    self.set_toast(format!("Welcome to room [{label}]! Everything synced."));
                } else {
                    self.set_toast(format!(
                        "Room [{label}] connected (waiting for the Host to join or signal)."
                    ));
                }
            }
        }

        // 7. Send local state at 20 Hz (including outfit_hash, real weapon and aim!)
        if now.duration_since(self.last_player_send) >= PLAYER_SEND_INTERVAL {
            self.last_player_send = now;
            crash_log::crumb("send_local_state");
            self.send_local_state(&local);
        }

        // 8. Host scans up to 24 NPCs/Police at 6 Hz
        let has_peers = !self.peers.is_empty();
        if self.is_host()
            && self.cfg.sync_npcs
            && has_peers
            && now.duration_since(self.last_entity_send) >= ENTITY_SEND_INTERVAL
        {
            self.last_entity_send = now;
            let mut exclude = vec![local.ped_ptr, local.veh_ptr];
            for p in self.peers.values() {
                if p.ped_ptr != 0 {
                    exclude.push(p.ped_ptr);
                }
                if p.veh_ptr != 0 {
                    exclude.push(p.veh_ptr);
                }
            }
            crash_log::crumb("scan_host_entities");
            let items = self.engine.scan_host_entities(
                local.pos,
                self.cfg.npc_radius,
                self.cfg.max_npcs,
                &exclude,
            );
            self.ent_seq = self.ent_seq.wrapping_add(1);
            if let Some(net) = &self.net {
                let _ = net.tx.send(NetOut::Entities {
                    seq: self.ent_seq,
                    items,
                });
            }
        }

        // 9. Update friend puppets and replicated NPCs ONLY after the world settled (avoids a crash during loading!)
        if world_settled {
            crash_log::crumb("step_remote_peers");
            self.step_remote_peers(now, &local);
            crash_log::crumb("step_replicated_npcs");
            self.step_replicated_npcs(now, &local, &sc_now);
        }
    }

    fn toggle_coop(&mut self) {
        self.active = !self.active;
        if self.active {
            self.set_toast("Co-op ENABLED!");
        } else {
            self.leave_room_solo();
        }
    }

    fn clear_all_remote_entities(&mut self) {
        script_bridge::set_world_env_target(None);
        self.cleanup_replicated_entities();
        for (_, peer) in self.peers.drain() {
            if peer.ped_ptr != 0 {
                script_bridge::remove_puppet(peer.ped_ptr);
                if !peer.story_owned {
                    self.engine.destroy_ped(peer.ped_ptr);
                }
            }
            if peer.veh_ptr != 0 && !peer.riding_my_veh {
                self.engine.destroy_vehicle(peer.veh_ptr);
            }
        }
        for (_, drop) in self.remote_drops.drain() {
            if drop.ptr != 0 {
                self.engine.destroy_object(drop.ptr);
            }
        }
        self.owned_drops.clear();
        self.local_riding = None;
        self.roster = None;
        self.last_host_heard = None;
        self.applied_join_setup = false;
    }

    fn upload_host_save_bg(&self, local: Option<&LocalSnapshot>) {
        let room = self.cfg.room_code.clone();
        let name = self.cfg.player_name.clone();
        let protag = local
            .map(|l| match l.protag {
                Protag::Lucia => "lucia",
                _ => "jason",
            })
            .unwrap_or("jason")
            .to_string();
        let _ = std::thread::Builder::new()
            .name("coop-save-upload".into())
            .spawn(move || {
                let _ = Command::new("powershell")
                    .args([
                        "-NoProfile",
                        "-ExecutionPolicy",
                        "Bypass",
                        "-File",
                        r"D:\Games\gta6-coop-mod\scripts\Hospedar-Coop.ps1",
                        "-PlayerName",
                        &name,
                        "-RoomCode",
                        &room,
                        "-HostProtag",
                        &protag,
                        "-NoLaunch",
                    ])
                    .status();
            });
    }

    fn create_host_room(&mut self, local: Option<&LocalSnapshot>) {
        SkyTransition::cancel();
        self.sky = None;
        self.clear_all_remote_entities();
        self.engine.set_local_population_suppressed(false);
        if let Some(old) = self.net.take() {
            old.stop();
        }
        self.cfg.force_role = RolePref::Host;
        let pub_name = format!("{} [{}]", self.cfg.player_name, self.cfg.room_code);
        self.cfg.public_room_name = pub_name.clone();
        match NetClient::start(
            self.cfg.relay_addr.clone(),
            self.cfg.room_code.clone(),
            self.cfg.player_name.clone(),
            pub_name,
        ) {
            Ok(n) => {
                self.net = Some(n);
                self.active = true;
                self.upload_host_save_bg(local);
                self.rooms_rx = Some(fetch_public_rooms_async(&self.cfg.relay_addr));
                self.set_toast(format!(
                    "Room '{}' CREATED (HOST)! Your friend can join via [F5].",
                    self.cfg.room_code
                ));
            }
            Err(e) => {
                self.set_toast(format!("Could not create room: {e}"));
            }
        }
    }

    fn join_room_with_sky(
        &mut self,
        now: Instant,
        local: Option<&LocalSnapshot>,
        room_key: u64,
        room_label: String,
    ) {
        self.clear_all_remote_entities();
        if let Some(old) = self.net.take() {
            old.stop();
        }
        self.cfg.force_role = RolePref::Client;
        self.cfg.room_code = room_label.clone();
        match NetClient::start_with_key(
            self.cfg.relay_addr.clone(),
            room_key,
            self.cfg.player_name.clone(),
            String::new(),
        ) {
            Ok(n) => {
                self.net = Some(n);
                self.active = true;
                if let Some(l) = local {
                    self.sky = Some(SkyTransition::start(l.pos, room_label.clone(), now));
                }
                self.set_toast(format!("Joining [{room_label}]... rising to the sky!"));
            }
            Err(e) => {
                self.set_toast(format!("Could not join room: {e}"));
            }
        }
    }

    fn leave_room_solo(&mut self) {
        SkyTransition::cancel();
        self.sky = None;
        self.active = false;
        self.engine.set_local_population_suppressed(false);
        self.clear_all_remote_entities();
        if let Some(old) = self.net.take() {
            old.stop();
        }
        self.set_toast("Left the room; Solo mode active.");
    }

    fn drain_ui_actions(&mut self, now: Instant, local: Option<&LocalSnapshot>) {
        let mut actions = Vec::new();
        if let Some(ui) = &self.ui {
            for _ in 0..16 {
                match ui.rx.try_recv() {
                    Ok(a) => actions.push(a),
                    Err(_) => break,
                }
            }
        }
        for act in actions {
            match act {
                UiAction::CreateHostRoom => self.create_host_room(local),
                UiAction::JoinConfiguredRoom => {
                    let key = room_key_from_code(&self.cfg.room_code);
                    let label = self.cfg.room_code.clone();
                    self.join_room_with_sky(now, local, key, label);
                }
                UiAction::JoinPublicRoom(key) => {
                    let label = self
                        .public_rooms
                        .iter()
                        .find(|r| r.room_key == key)
                        .map(|r| r.name.clone())
                        .unwrap_or_else(|| format!("{key:016x}"));
                    self.join_room_with_sky(now, local, key, label);
                }
                UiAction::RefreshRooms => {
                    self.rooms_rx = Some(fetch_public_rooms_async(&self.cfg.relay_addr));
                    self.set_toast("Searching for open rooms on the VPS...");
                }
                UiAction::LeaveRoomSolo => self.leave_room_solo(),
                UiAction::ToggleHud => {
                    self.show_hud = !self.show_hud;
                }
                UiAction::ToggleNametags => {
                    self.show_nametags = !self.show_nametags;
                    self.set_toast(format!(
                        "3D Nametags Above Friends: {}",
                        if self.show_nametags { "ON" } else { "OFF" }
                    ));
                }
                UiAction::UploadHostSaveNow => {
                    self.upload_host_save_bg(local);
                    self.set_toast("Publishing your current save to the VPS in the background...");
                }
                UiAction::RequestSwapProtag => {
                    if let Some(l) = local {
                        self.send_swap_request(l);
                    }
                }
                UiAction::AcceptSwapOrRevive => {
                    if let Some(l) = local {
                        self.try_accept_swap_or_revive(now, l);
                    }
                }
                UiAction::BoardOrTpPartner => {
                    if let Some(l) = local {
                        self.try_board_or_tp_partner(l);
                    }
                }
                UiAction::ToggleRevive => {
                    self.cfg.revive_enabled = !self.cfg.revive_enabled;
                    self.set_toast(format!(
                        "Sistema de Revive: {}",
                        if self.cfg.revive_enabled { "ON" } else { "OFF" }
                    ));
                }
                UiAction::LocalSwitchProtag => {
                    if let Some(l) = local {
                        let next = l.protag.partner();
                        if self.engine.try_switch_protag(next) {
                            self.set_toast(format!("Character switched to {next:?}!"));
                        } else {
                            self.set_toast(format!(
                                "Loading model {next:?}... try again in 2s."
                            ));
                        }
                    }
                }
                UiAction::ToggleAntiSlowMo => {
                    self.cfg.anti_slowmo = !self.cfg.anti_slowmo;
                    self.set_toast(format!(
                        "Anti-Slow-Mo (Weapon Wheel/Focus): {}",
                        if self.cfg.anti_slowmo {
                            "ON (1.0x)"
                        } else {
                            "OFF"
                        }
                    ));
                }
                UiAction::ToggleSharedSlowMo => {
                    self.cfg.shared_slowmo = !self.cfg.shared_slowmo;
                    if let Some(net) = &self.net {
                        let _ = net.tx.send(NetOut::Event(CoopEvent::SlowMoRule {
                            shared: self.cfg.shared_slowmo,
                            target_scale: 1.0,
                        }));
                    }
                    self.set_toast(format!(
                        "Shared Slow-Motion: {}",
                        if self.cfg.shared_slowmo { "ON" } else { "OFF" }
                    ));
                }
                UiAction::ToggleSyncNpcs => {
                    self.cfg.sync_npcs = !self.cfg.sync_npcs;
                    if !self.cfg.sync_npcs {
                        self.cleanup_replicated_entities();
                    }
                    self.set_toast(format!(
                        "NPC & Police Sync: {}",
                        if self.cfg.sync_npcs { "ON" } else { "OFF" }
                    ));
                }
                UiAction::ToggleSuppressPop => {
                    self.cfg.suppress_client_population = !self.cfg.suppress_client_population;
                    if !self.cfg.suppress_client_population {
                        self.engine.set_local_population_suppressed(false);
                    }
                    self.set_toast(format!(
                        "Suppress Client Population: {}",
                        if self.cfg.suppress_client_population {
                            "ON"
                        } else {
                            "OFF"
                        }
                    ));
                }
                UiAction::SetWanted(stars) => {
                    if let Some(l) = local {
                        self.engine.set_wanted_level(l.ped_ptr, stars);
                        if !self.is_host()
                            && let Some(net) = &self.net
                        {
                            let _ = net.tx.send(NetOut::Event(CoopEvent::CrimeReport {
                                sender_slot: self.my_slot(),
                                min_wanted: stars,
                                pos: l.pos,
                            }));
                        }
                        self.set_toast(format!("Wanted level set to {stars}*!"));
                    }
                }
                UiAction::StartHeist(kind_u8) => {
                    if let Some(l) = local {
                        let k = HeistKind::from_u8(kind_u8);
                        let ev = self.heist.start_host(k, &mut self.engine, l);
                        if let Some(net) = &self.net {
                            let _ = net.tx.send(NetOut::Event(ev));
                        }
                        self.set_toast(format!("{} started!", k.title()));
                    }
                }
                UiAction::CancelHeist => {
                    self.heist.cancel(&self.engine);
                    if let Some(net) = &self.net {
                        let _ = net.tx.send(NetOut::Event(self.heist.to_event()));
                    }
                    self.set_toast("Co-op heist cancelled.");
                }
                UiAction::Speak(cat) => {
                    if let Some(l) = local {
                        self.trigger_local_speech(now, l, cat);
                    }
                }
                UiAction::ToggleDuffelBag => {
                    if let Some(l) = local {
                        self.local_has_duffel = !self.local_has_duffel;
                        let _ = self
                            .engine
                            .set_ped_duffel_bag(l.ped_ptr, self.local_has_duffel);
                        self.set_toast(format!(
                            "Heist duffel bag on back: {}",
                            if self.local_has_duffel {
                                "EQUIPADA"
                            } else {
                                "REMOVIDA"
                            }
                        ));
                    }
                }
                UiAction::DropCashBag => {
                    if let Some(l) = local {
                        self.drop_shared_loot(
                            l,
                            ITEM_BAG_OF_CASH,
                            5000,
                            "Money Bag ($5,000)",
                        );
                    }
                }
                UiAction::DropJewelryLoot => {
                    if let Some(l) = local {
                        self.drop_shared_loot(
                            l,
                            ITEM_JEWELRY,
                            2500,
                            "Jewelry/Gold Loot ($2,500)",
                        );
                    }
                }
            }
        }
    }

    fn push_hud_snapshot(&self, local: Option<&LocalSnapshot>) {
        let Some(ui) = &self.ui else { return };
        let Ok(mut st) = ui.state.try_lock() else {
            return;
        };
        st.active = self.active;
        st.show_hud = self.show_hud;
        st.show_nametags = self.show_nametags;
        st.is_host = self.is_host();
        st.online = self.roster.as_ref().map(|r| r.online).unwrap_or(1);
        st.room_max = self.roster.as_ref().map(|r| r.room_max).unwrap_or(4);
        st.room_code = self.cfg.room_code.clone();
        st.player_name = self.cfg.player_name.clone();
        st.protag_name = match local.map(|l| l.protag) {
            Some(Protag::Jason) => "Jason".into(),
            Some(Protag::Lucia) => "Lucia".into(),
            Some(Protag::Custom) => "Custom".into(),
            None => "Loading".into(),
        };
        st.wanted = local.map(|l| l.wanted).unwrap_or(0);
        st.anti_slowmo = self.cfg.anti_slowmo;
        st.shared_slowmo = self.cfg.shared_slowmo;
        st.sync_npcs = self.cfg.sync_npcs;
        st.suppress_pop = self.cfg.suppress_client_population;
        st.revive_enabled = self.cfg.revive_enabled;
        st.has_duffel = self.local_has_duffel;
        st.npc_count = self.npc_slots.len();
        st.public_rooms = self
            .public_rooms
            .iter()
            .map(|r| RoomEntryUi {
                label: if r.has_save {
                    format!("{} (Host: {} +Save)", r.name, r.host)
                } else {
                    format!("{} (Host: {})", r.name, r.host)
                },
                room_key: r.room_key,
                badge: format!("[{}/{}]", r.online, r.max),
            })
            .collect();
        st.nametags = script_bridge::projected_nametags()
            .into_iter()
            .map(|t| NametagUi {
                x_norm: t.x_norm,
                y_norm: t.y_norm,
                text: t.text,
                downed: t.downed,
            })
            .collect();
        st.sky_banner = self.sky.as_ref().map(SkyTransition::banner_text);
        st.action_prompt = local.and_then(|l| self.contextual_action_prompt(l));
        st.downed_secs_left = self
            .downed_since
            .map(|t| REVIVE_BLEEDOUT.saturating_sub(t.elapsed()).as_secs());
        st.swap_prompt = self.pending_swap_from.and_then(|(_, want, at)| {
            if at.elapsed() < Duration::from_secs(15) {
                let p = Protag::from_u8(want);
                Some(format!(
                    "Partner wants to play {p:?}! Press [F11] to swap"
                ))
            } else {
                None
            }
        });
        st.heist_banner = local.and_then(|l| self.heist.hud_banner(l.pos));
        st.toast = self.toast.clone();
    }

    fn send_swap_request(&mut self, local: &LocalSnapshot) {
        let want = local.protag.partner();
        if let Some(net) = &self.net {
            let _ = net.tx.send(NetOut::Event(CoopEvent::SwapProtagReq {
                sender_slot: self.my_slot(),
                want_protag: want as u8,
            }));
            self.set_toast(format!("Swap request sent -> {want:?}!"));
        }
    }

    fn try_accept_swap_or_revive(&mut self, now: Instant, local: &LocalSnapshot) {
        if let Some((from_slot, want_u8, at)) = self.pending_swap_from.take()
            && now.duration_since(at) < Duration::from_secs(15)
        {
            let my_new = Protag::from_u8(want_u8).partner();
            let ok = self.engine.try_switch_protag(my_new);
            if let Some(net) = &self.net {
                let _ = net.tx.send(NetOut::Event(CoopEvent::SwapProtagAck {
                    sender_slot: self.my_slot(),
                    accepted: ok,
                    new_host_protag: if self.is_host() {
                        my_new as u8
                    } else {
                        want_u8
                    },
                }));
            }
            self.set_toast(format!(
                "Swap accepted (slot {from_slot}): you are now {my_new:?}!"
            ));
            return;
        }

        for (&slot, peer) in &self.peers {
            if (peer.last_state.flags & pflags::DOWNED) != 0
                && dist_sq(local.pos, peer.last_state.pos) <= 16.0
            {
                if let Some(net) = &self.net {
                    let _ = net.tx.send(NetOut::Event(CoopEvent::Revive {
                        sender_slot: self.my_slot(),
                        target_slot: slot,
                    }));
                    self.set_toast("Partner revived!");
                }
                break;
            }
        }
    }

    fn try_board_or_tp_partner(&mut self, local: &LocalSnapshot) {
        let target_slot = self
            .peers
            .iter()
            .min_by(|a, b| {
                dist_sq(local.pos, a.1.last_state.pos)
                    .total_cmp(&dist_sq(local.pos, b.1.last_state.pos))
            })
            .map(|(&s, _)| s);
        if let Some(slot) = target_slot
            && let Some(peer) = self.peers.get(&slot)
        {
            let name = self.peer_display_name(slot, peer.last_state.protag);
            if peer.veh_ptr != 0 && !peer.riding_my_veh && self.engine.is_vehicle_live(peer.veh_ptr)
            {
                if let Some(seat) = self
                    .engine
                    .seat_ped_in_passenger_seat(local.ped_ptr, peer.veh_ptr)
                {
                    self.local_riding = Some((slot, peer.veh_ptr, seat as i8));
                    self.set_toast(format!("You got in as passenger with {name}!"));
                } else {
                    self.set_toast(format!("{name}'s car has no free seat right now."));
                }
            } else {
                let target = [
                    peer.last_state.pos[0] + 2.0,
                    peer.last_state.pos[1],
                    peer.last_state.pos[2] + 0.3,
                ];
                self.engine.move_ped(
                    local.ped_ptr,
                    target,
                    [0.0; 3],
                    peer.last_state.heading,
                    true,
                );
                self.set_toast(format!("Teleportado ate {name}!"));
            }
        } else {
            self.set_toast("No partner connected to the room yet.");
        }
    }

    fn drain_network(&mut self, now: Instant, local: &LocalSnapshot, world_settled: bool) {
        let mut incoming = Vec::new();
        if let Some(net) = &self.net {
            for _ in 0..64 {
                match net.rx.try_recv() {
                    Ok(msg) => incoming.push(msg),
                    Err(_) => break,
                }
            }
        }

        for msg in incoming {
            match msg {
                NetIn::Roster(r) => {
                    let prev_online = self.roster.as_ref().map(|x| x.online).unwrap_or(0);
                    if r.online != prev_online {
                        self.set_toast(format!(
                            "Rooms [{}/{}] ({})",
                            r.online,
                            r.room_max,
                            if r.is_host() { "HOST" } else { "CLIENT" }
                        ));
                    }
                    self.roster = Some(r);
                }
                NetIn::Player(ps) => {
                    if ps.slot == self.my_slot() {
                        continue;
                    }
                    let from_host = (ps.flags & pflags::IS_HOST) != 0 || ps.slot == 0;
                    if from_host {
                        self.last_host_heard = Some(now);
                        if !self.is_host() && world_settled {
                            self.apply_host_world_state(&ps, local);
                        }
                    } else if self.is_host()
                        && world_settled
                        && ps.seq > 60
                        && ps.wanted > local.wanted
                    {
                        self.engine.set_wanted_level(local.ped_ptr, ps.wanted);
                    }

                    self.peers
                        .entry(ps.slot)
                        .and_modify(|p| {
                            p.last_state = ps;
                            if (ps.flags & pflags::IN_VEHICLE) != 0 && ps.veh_model != 0 {
                                p.glide.push_state(ps.veh_pos, ps.veh_heading, ps.vel, now);
                            } else {
                                p.glide.push_state(ps.pos, ps.heading, ps.vel, now);
                            }
                            p.last_seen = now;
                        })
                        .or_insert_with(|| RemotePeer {
                            last_state: ps,
                            glide: Glide::new(ps.pos, ps.heading, now),
                            last_path_fix: now,
                            ped_ptr: 0,
                            veh_ptr: 0,
                            story_owned: false,
                            riding_my_veh: false,
                            script_handle: [0, 0],
                            equipped_weapon: 0,
                            applied_outfit: 0,
                            applied_duffel: false,
                            jump_seq: 0,
                            prev_jumping: false,
                            shot_aim_until: None,
                            loco: None,
                            last_seen: now,
                        });
                }
                NetIn::Entities { items, .. } => {
                    if !self.is_host() && self.cfg.sync_npcs && world_settled {
                        self.last_host_heard = Some(now);
                        self.apply_host_entities(now, &items);
                    }
                }
                NetIn::Event(ev) => {
                    if world_settled {
                        crash_log::crumb(match &ev {
                            CoopEvent::Shot { .. } => "event Shot",
                            CoopEvent::EntityHit { .. } => "event EntityHit",
                            CoopEvent::CrimeReport { .. } => "event CrimeReport",
                            CoopEvent::Revive { .. } => "event Revive",
                            CoopEvent::SwapProtagReq { .. } => "event SwapProtagReq",
                            CoopEvent::SwapProtagAck { .. } => "event SwapProtagAck",
                            CoopEvent::SlowMoRule { .. } => "event SlowMoRule",
                            CoopEvent::Explosion { .. } => "event Explosion",
                            CoopEvent::HeistState { .. } => "event HeistState",
                            CoopEvent::Speech { .. } => "event Speech",
                            CoopEvent::ObjectDrop { .. } => "event ObjectDrop",
                            CoopEvent::ObjectMove { .. } => "event ObjectMove",
                            CoopEvent::ObjectPickup { .. } => "event ObjectPickup",
                            CoopEvent::Radio { .. } => "event Radio",
                        });
                        self.handle_event(now, local, ev);
                    }
                }
            }
        }
    }

    fn apply_host_world_state(&mut self, host: &PlayerState, local: &LocalSnapshot) {
        if script_bridge::is_active() {
            script_bridge::set_world_env_target(Some(WorldEnv {
                clock: [host.clock_hour, host.clock_min, host.clock_sec],
                weather: [host.weather_hash, host.weather_hash2],
                mix: f32::from(host.weather_mix) / 255.0,
            }));
        } else {
            let host_m = host.clock_hour as i32 * 60 + host.clock_min as i32;
            let local_m = local.clock_hour as i32 * 60 + local.clock_min as i32;
            if (host_m - local_m).abs() > 5 {
                self.engine.set_clock(host.clock_hour, host.clock_min);
            }
            if host.weather_hash != 0 && host.weather_hash != self.last_weather_applied {
                self.last_weather_applied = host.weather_hash;
                self.engine.set_weather(host.weather_hash);
            }
        }
        // Reapplies while the Client is below the Host: with no police and no local witness,
        // the Client's game zeroes the stars right after a single application.
        let now = Instant::now();
        if host.wanted > local.wanted {
            if host.wanted != self.last_wanted_applied
                || now.duration_since(self.last_wanted_push) >= Duration::from_millis(1500)
            {
                self.last_wanted_applied = host.wanted;
                self.last_wanted_push = now;
                self.engine.set_wanted_level(local.ped_ptr, host.wanted);
            }
        } else if host.wanted == 0 && local.wanted > 0 && self.last_wanted_applied > 0 {
            self.last_wanted_applied = 0;
            self.engine.set_wanted_level(local.ped_ptr, 0);
        }
    }

    fn handle_client_join_setup(&mut self, local: &LocalSnapshot) {
        if self.applied_join_setup {
            return;
        }
        let Some(host_state) = self.peers.get(&0).map(|p| p.last_state) else {
            return;
        };
        // Does not force `try_switch_protag()` automatically at boot (avoids a crash on RAGE 9);
        // the player can swap Jason <-> Lucia at any time through the [F5] -> Duo menu.
        let host_pos = host_state.pos;
        if dist_sq(local.pos, host_pos) > 15.0 * 15.0 {
            let spawn_pos = [host_pos[0] + 2.5, host_pos[1], host_pos[2] + 0.3];
            let ped = self.engine.local_player_ped();
            self.engine
                .move_ped(ped, spawn_pos, [0.0; 3], host_state.heading, true);
        }
        self.set_toast("Connected to the Host's world! [F5 -> Duo] to swap Jason/Lucia.");
        self.applied_join_setup = true;
    }

    fn step_revive(&mut self, now: Instant, local: &LocalSnapshot) {
        if !self.cfg.revive_enabled || self.peers.is_empty() {
            if self.downed_since.take().is_some() {
                self.engine.set_damage_proof(local.ped_ptr, false);
            }
            return;
        }

        let frac = if local.max_hp > 1.0 {
            local.hp / local.max_hp
        } else {
            1.0
        };

        if let Some(since) = self.downed_since {
            let all_down = self
                .peers
                .values()
                .all(|p| (p.last_state.flags & (pflags::DOWNED | pflags::DEAD)) != 0);
            if all_down || now.duration_since(since) >= REVIVE_BLEEDOUT {
                self.downed_since = None;
                self.engine.set_ped_downed_ragdoll(local.ped_ptr, false);
                self.engine.set_damage_proof(local.ped_ptr, false);
                self.engine.set_ped_health(local.ped_ptr, 0.0);
            } else {
                self.engine.set_damage_proof(local.ped_ptr, true);
                self.engine
                    .set_ped_health(local.ped_ptr, (local.max_hp * 0.10).max(10.0));
            }
        } else if frac <= 0.15 && local.hp > 0.0 {
            self.downed_since = Some(now);
            self.engine.set_damage_proof(local.ped_ptr, true);
            self.engine
                .set_ped_health(local.ped_ptr, (local.max_hp * 0.10).max(10.0));
            self.engine.set_ped_downed_ragdoll(local.ped_ptr, true);
            self.set_toast("YOU'RE DOWN! Waiting for partner to revive [F11 / Y]!");
        }
    }

    /// Natural Ride Along, GTA Online / RDR2-Coop style:
    /// Pressing `Y` / `Triangle` (controller) or `F` (keyboard) within <= 5 m of the friend's car
    /// puts you straight in the passenger seat without pulling the friend from behind the wheel!
    fn step_natural_ride(&mut self, local: &LocalSnapshot) {
        let f_edge = key_pressed(VK_F, &mut self.f_prev);
        let y_edge = self.gamepad.just_pressed(XINPUT_GAMEPAD_Y);
        let enter_pressed = f_edge || y_edge;

        // 1. Keeps or clears the `local_riding` state when the player leaves the friend's car
        if let Some((slot, veh, _seat)) = self.local_riding {
            let ped_veh = self
                .engine
                .read_ped_vehicle_ptr(local.ped_ptr)
                .unwrap_or(local.veh_ptr);
            let still_in = ped_veh == veh && self.engine.is_vehicle_live(veh);
            let peer_still_drives = self
                .peers
                .get(&slot)
                .is_some_and(|p| p.veh_ptr == veh && !p.riding_my_veh);
            if !still_in || !peer_still_drives {
                self.local_riding = None;
            } else if enter_pressed {
                // Player pressed Y/F to leave the friend's car
                self.engine.detach_ped_from_vehicle(local.ped_ptr);
                self.local_riding = None;
                self.set_toast("You got out of your partner's car.");
                return;
            } else {
                return;
            }
        }

        // 2. If on foot near the friend's car (<= 5 m) and Y / Triangle / F was pressed -> get in as passenger!
        if !enter_pressed || local.veh_ptr != 0 {
            return;
        }
        // Priority: if a friend is downed very close (<= 4 m), Y revives instead of entering a car
        let near_downed = self.peers.values().any(|p| {
            (p.last_state.flags & pflags::DOWNED) != 0
                && dist_sq(local.pos, p.last_state.pos) <= 16.0
        });
        if near_downed && y_edge {
            return;
        }

        let candidate = self
            .peers
            .iter()
            .filter_map(|(&slot, p)| {
                if p.veh_ptr == 0 || p.riding_my_veh || !self.engine.is_vehicle_live(p.veh_ptr) {
                    return None;
                }
                let (vpos, _) = self.engine.entity_pos_heading(p.veh_ptr)?;
                let d2 = dist_sq(local.pos, vpos);
                (d2 <= 5.0 * 5.0).then_some((slot, p.veh_ptr, p.last_state.protag, d2))
            })
            .min_by(|a, b| a.3.total_cmp(&b.3));

        if let Some((slot, veh, protag, _)) = candidate {
            let name = self.peer_display_name(slot, protag);
            if let Some(seat) = self.engine.seat_ped_in_passenger_seat(local.ped_ptr, veh) {
                self.local_riding = Some((slot, veh, seat as i8));
                self.set_toast(format!("You got in as passenger in {name}'s car!"));
            }
        }
    }

    /// Broadcasts real shots (`CoopEvent::Shot`) with the physical impact point (`WorldProbe`).
    fn step_local_shooting(
        &mut self,
        now: Instant,
        local: &LocalSnapshot,
        sc: &script_bridge::LocalScriptStatus,
    ) {
        // New shot since the last send (the `shooting` flag lasts 1 script frame and the session
        // reads at another rhythm: without the counter, many shots never went out).
        let fired = sc.shot_seq != self.last_shot_seq || sc.shooting;
        if !fired
            || self.peers.is_empty()
            || now.duration_since(self.last_shot_sent) < Duration::from_millis(80)
        {
            return;
        }
        self.last_shot_seq = sc.shot_seq;
        self.last_shot_sent = now;
        let origin = [local.pos[0], local.pos[1], local.pos[2] + 0.65];
        let aim = if sc.aim_target != [0.0; 3] {
            sc.aim_target
        } else {
            let (s, c) = local.heading.sin_cos();
            [origin[0] - s * 35.0, origin[1] + c * 35.0, origin[2]]
        };
        let ray_start = if sc.cam_pos != [0.0; 3] {
            sc.cam_pos
        } else {
            origin
        };
        let target = self
            .engine
            .worldprobe_raycast(local.ped_ptr, ray_start, aim)
            .unwrap_or(aim);
        let weapon = if sc.weapon != 0 {
            sc.weapon
        } else {
            local.weapon_hash
        };
        if let Some(net) = &self.net {
            let _ = net.tx.send(NetOut::Event(CoopEvent::Shot {
                sender_slot: self.my_slot(),
                weapon,
                damage: 35,
                origin: ray_start,
                target,
            }));
        }
    }

    /// Sends the real explosions of the local world (gas stations, cars, grenades, C4, RPG) captured by the hook.
    fn step_local_explosions(&mut self) {
        let batch = explosion_hook::drain_outbox();
        if batch.is_empty() || self.peers.is_empty() {
            return;
        }
        let sender_slot = self.my_slot();
        if let Some(net) = &self.net {
            for (tag, pos) in batch {
                let _ = net.tx.send(NetOut::Event(CoopEvent::Explosion {
                    sender_slot,
                    tag,
                    pos,
                }));
            }
        }
    }

    fn step_hotkeys(&mut self, now: Instant, local: &LocalSnapshot) {
        let lb = self.gamepad.is_down(XINPUT_GAMEPAD_LEFT_SHOULDER);
        if key_pressed(VK_PRIOR, &mut self.pgup_prev)
            || (lb && self.gamepad.just_pressed(XINPUT_GAMEPAD_DPAD_LEFT))
        {
            self.trigger_local_speech(now, local, speech_cat::INSULT);
        }
        if key_pressed(VK_NEXT, &mut self.pgdn_prev)
            || (lb && self.gamepad.just_pressed(XINPUT_GAMEPAD_DPAD_RIGHT))
        {
            self.trigger_local_speech(now, local, speech_cat::GREET);
        }
        let y_revive = self.gamepad.just_pressed(XINPUT_GAMEPAD_Y)
            && self.peers.values().any(|p| {
                (p.last_state.flags & pflags::DOWNED) != 0
                    && dist_sq(local.pos, p.last_state.pos) <= 16.0
            });
        if key_pressed(VK_F11, &mut self.f11_prev) || y_revive {
            if !y_revive && is_key_down(VK_CONTROL) {
                self.send_swap_request(local);
            } else {
                self.try_accept_swap_or_revive(now, local);
            }
        }
        if key_pressed(VK_F12, &mut self.f12_prev) {
            self.try_board_or_tp_partner(local);
        }
    }

    /// Sends the car radio (1 Hz) and follows the driver's radio (when riding along) or the Host's.
    fn step_radio_sync(&mut self, now: Instant, local: &LocalSnapshot) {
        if self.peers.is_empty() {
            return;
        }
        let mine = self.engine.radio_now();
        if now.duration_since(self.last_radio_sent) >= Duration::from_secs(1) {
            self.last_radio_sent = now;
            let (station, track, time) = mine.unwrap_or((0xFF, 0, 0.0));
            if let Some(net) = &self.net {
                let _ = net.tx.send(NetOut::Event(CoopEvent::Radio {
                    sender_slot: self.my_slot(),
                    station,
                    track,
                    time,
                }));
            }
        }

        let in_car = local.veh_ptr != 0 || self.local_riding.is_some();
        let source = match self.local_riding {
            Some((slot, ..)) => Some(slot),
            None if !self.is_host() => Some(0),
            None => None,
        };
        let Some(source) = source.filter(|_| in_car) else {
            return;
        };
        let Some(&(at, station, track, time)) = self.peer_radio.get(&source) else {
            return;
        };
        let age = now.duration_since(at);
        if station == 0xFF
            || age > Duration::from_secs(3)
            || now.duration_since(self.last_radio_apply) < Duration::from_secs(3)
        {
            return;
        }
        match mine {
            Some((my_station, ..)) if my_station == station => {
                if self
                    .engine
                    .radio_align(station, track, time + age.as_secs_f32())
                {
                    self.last_radio_apply = now;
                }
            }
            // With no radio of its own (outside the car or turned off) the game has nothing to tune.
            None => {}
            Some(_) => {
                self.last_radio_apply = now;
                self.engine.radio_set_station(station);
            }
        }
    }

    /// [Ctrl+F8] writes `coopStuff\veh_dump_N.txt` with all components of the current car.
    fn capture_vehicle_dump(&mut self, local: &LocalSnapshot) {
        let veh = if local.veh_ptr != 0 {
            local.veh_ptr
        } else {
            self.engine.read_ped_vehicle_ptr(local.ped_ptr).unwrap_or(0)
        };
        let Some(text) = self.engine.dump_vehicle_components(veh) else {
            self.set_toast("Car capture: get into a car before pressing Ctrl+F8.");
            return;
        };
        let (name, path) = loop {
            self.veh_dump_seq += 1;
            let name = format!("veh_dump_{}.txt", self.veh_dump_seq);
            let path = self.cfg.stuff_dir.join(&name);
            if !path.exists() {
                break (name, path);
            }
        };
        match std::fs::write(&path, text) {
            Ok(()) => {
                log_core(
                    &self.cfg.stuff_dir,
                    &format!("Car capture saved to {name}"),
                );
                self.set_toast(format!("Car capture saved ({name})."));
            }
            Err(e) => self.set_toast(format!("Failed to save {name}: {e}")),
        }
    }

    /// Makes the character speak/curse with real voice, sends it over the network and schedules the NPC or Partner reply!
    fn trigger_local_speech(&mut self, now: Instant, local: &LocalSnapshot, category: u8) {
        let ok = self.engine.play_ped_speech(local.ped_ptr, category);
        self.last_speech_sent = now;
        self.was_local_speaking = true;
        if let Some(net) = &self.net {
            let _ = net.tx.send(NetOut::Event(CoopEvent::Speech {
                sender_slot: self.my_slot(),
                category,
                pos: local.pos,
            }));
        }
        // Picks a natural reply from the nearest NPC (or the Partner Bot if there is no NPC!)
        let reply_cat = match category {
            speech_cat::INSULT | speech_cat::CURSE => speech_cat::CURSE,
            speech_cat::TAUNT => speech_cat::INSULT,
            speech_cat::GREET | speech_cat::FRIENDLY => speech_cat::GREET,
            speech_cat::CHEER => speech_cat::CHEER,
            _ => speech_cat::SHOCKED,
        };
        let mut exclude = vec![local.ped_ptr];
        for p in self.peers.values() {
            if p.ped_ptr != 0 {
                exclude.push(p.ped_ptr);
            }
        }
        if let Some(npc) = self
            .engine
            .find_nearest_npc_around(local.pos, 12.0, &exclude)
        {
            self.pending_speech_reply = Some((npc, reply_cat, now + Duration::from_millis(900)));
        }
        let label = match category {
            speech_cat::INSULT => "Xingou / Insultou!",
            speech_cat::TAUNT => "Provocou!",
            speech_cat::GREET => "Cumprimentou!",
            speech_cat::CHEER => "Comemorou!",
            _ => "Falou!",
        };
        if ok {
            self.set_toast(format!("[Voice] {label}"));
        }
    }

    /// Detects natural lines fired by the game itself (e.g. interaction with NPCs) and syncs them over the network,
    /// plus it triggers scheduled voice replies from NPCs/Partner.
    fn step_speech_sync(&mut self, now: Instant, local: &LocalSnapshot) {
        if let Some((npc, reply_cat, fire_at)) = self.pending_speech_reply
            && now >= fire_at
        {
            self.pending_speech_reply = None;
            if self.engine.is_ped_live(npc) {
                let _ = self.engine.play_ped_speech(npc, reply_cat);
            }
        }

        let speaking = self.engine.is_ped_speaking(local.ped_ptr);
        if speaking
            && !self.was_local_speaking
            && now.duration_since(self.last_speech_sent) >= Duration::from_millis(2500)
        {
            self.last_speech_sent = now;
            if let Some(net) = &self.net {
                let _ = net.tx.send(NetOut::Event(CoopEvent::Speech {
                    sender_slot: self.my_slot(),
                    category: speech_cat::TAUNT,
                    pos: local.pos,
                }));
            }
        }
        self.was_local_speaking = speaking;
    }

    fn alloc_drop_id(&mut self) -> u32 {
        let id = ((self.my_slot() as u32) << 24) | (self.next_drop_id & 0x00FF_FFFF);
        self.next_drop_id = self.next_drop_id.wrapping_add(1).max(1);
        id
    }

    fn contextual_action_prompt(&self, local: &LocalSnapshot) -> Option<String> {
        // 1. Downed partner nearby -> Revive prompt
        for (&slot, peer) in &self.peers {
            if (peer.last_state.flags & pflags::DOWNED) != 0
                && dist_sq(local.pos, peer.last_state.pos) <= 16.0
            {
                let name = self.peer_display_name(slot, peer.last_state.protag);
                return Some(format!("[F11 / Y] Revive {name}"));
            }
        }
        // 2. Bag / loot / jewel on the ground -> Pickup prompt
        if let Some(pick) = self.nearest_pickup_prompt(local.pos) {
            return Some(pick);
        }
        // 3. Near the friend's car (on foot) -> Natural Ride Along prompt
        if local.veh_ptr == 0 && self.local_riding.is_none() {
            let near_car = self
                .peers
                .iter()
                .filter_map(|(&slot, p)| {
                    if p.veh_ptr == 0 || p.riding_my_veh || !self.engine.is_vehicle_live(p.veh_ptr)
                    {
                        return None;
                    }
                    let (vpos, _) = self.engine.entity_pos_heading(p.veh_ptr)?;
                    let d2 = dist_sq(local.pos, vpos);
                    (d2 <= 5.0 * 5.0).then_some((slot, p.last_state.protag, d2))
                })
                .min_by(|a, b| a.2.total_cmp(&b.2));
            if let Some((slot, protag, _)) = near_car {
                let name = self.peer_display_name(slot, protag);
                return Some(format!("[Y / F] Ride with {name}"));
            }
        }
        None
    }

    fn nearest_pickup_prompt(&self, pos: [f32; 3]) -> Option<String> {
        let mut best: Option<(&RemoteDrop, f32)> = None;
        for d in self.remote_drops.values() {
            let d2 = dist_sq(pos, d.pos);
            if d2 <= 2.8 * 2.8 && best.is_none_or(|(_, bd)| d2 < bd) {
                best = Some((d, d2));
            }
        }
        best.map(|(d, _)| {
            let kind = match d.item_hash {
                ITEM_BAG_OF_CASH => "Money Bag",
                ITEM_JEWELRY => "Jewelry/Gold Loot",
                _ => "Partner's Object / Loot",
            };
            if d.cash_value > 0 {
                format!("[E / X] Pegar {kind} (+${})", d.cash_value)
            } else {
                format!("[E / X] Pegar {kind}")
            }
        })
    }

    /// Manually throws a cash bag or jewel loot in front of the player
    /// to share the profit with the partner (it appears on their ground and can be collected with [E]).
    fn drop_shared_loot(
        &mut self,
        local: &LocalSnapshot,
        item_hash: u32,
        cash_value: u32,
        label: &str,
    ) {
        let (s, c) = local.heading.sin_cos();
        let drop_pos = [
            local.pos[0] - s * 1.3,
            local.pos[1] + c * 1.3,
            local.pos[2] - 0.35,
        ];
        let drop_id = self.alloc_drop_id();
        // Uses the first small object/bag model available nearby, if any, or 0 (HUD marker + pickup [E])
        let model_hash64 = self
            .engine
            .scan_objects_near(local.pos, 8.0)
            .into_iter()
            .find(|(ptr, _, _, _)| !self.remote_drops.values().any(|r| r.ptr == *ptr))
            .map(|(_, m, _, _)| m)
            .unwrap_or(0);
        if model_hash64 != 0 {
            let _ = self
                .engine
                .spawn_object_direct(model_hash64, drop_pos, true);
        }
        self.owned_drops.insert(
            drop_id,
            OwnedDrop {
                ptr: 0,
                last_pos: drop_pos,
            },
        );
        if let Some(net) = &self.net {
            let _ = net.tx.send(NetOut::Event(CoopEvent::ObjectDrop {
                sender_slot: self.my_slot(),
                drop_id,
                model_hash64,
                item_hash,
                cash_value,
                pos: drop_pos,
                heading: local.heading,
            }));
        }
        self.set_toast(format!(
            "{label} dropped on the ground! Your friend can pick it up with [E]."
        ));
    }

    /// Automatically syncs any bag, weapon, jewel or loot the player drops on the ground
    /// (`object_pool: 0x0abb_e2e8`), replicates it on the friend's ground and processes the pickup with [E].
    fn step_world_drops(&mut self, now: Instant, local: &LocalSnapshot) {
        // 1. Interactive pickup with [E] (keyboard) or [X / Square] (controller) near a bag/loot
        let pickup_edge =
            key_pressed(VK_E, &mut self.e_prev) || self.gamepad.just_pressed(XINPUT_GAMEPAD_X);
        if pickup_edge {
            let nearest = self
                .remote_drops
                .iter()
                .filter_map(|(&id, d)| {
                    let d2 = dist_sq(local.pos, d.pos);
                    (d2 <= 2.8 * 2.8).then_some((id, d2))
                })
                .min_by(|a, b| a.1.total_cmp(&b.1))
                .map(|(id, _)| id);

            if let Some(drop_id) = nearest
                && let Some(drop) = self.remote_drops.remove(&drop_id)
            {
                if drop.ptr != 0 {
                    self.engine.destroy_object(drop.ptr);
                }
                if drop.cash_value > 0 {
                    let _ = self
                        .engine
                        .give_cash(local.ped_ptr, i64::from(drop.cash_value));
                }
                if drop.item_hash != 0 {
                    let _ =
                        self.engine
                            .give_inventory_item_or_cash(local.ped_ptr, drop.item_hash, 1);
                }
                if let Some(net) = &self.net {
                    let _ = net.tx.send(NetOut::Event(CoopEvent::ObjectPickup {
                        sender_slot: self.my_slot(),
                        drop_id,
                    }));
                }
                if drop.cash_value > 0 {
                    self.set_toast(format!(
                        "You picked up the loot from the ground (+${})!",
                        drop.cash_value
                    ));
                } else {
                    self.set_toast("You picked up the object/bag from the ground!");
                }
            }
        }

        // 2. Spawns/locates pending remote objects in the `object_pool`
        let existing_ptrs: Vec<usize> = self
            .baseline_objects
            .iter()
            .copied()
            .chain(self.owned_drops.values().map(|o| o.ptr))
            .chain(self.remote_drops.values().map(|r| r.ptr))
            .filter(|&p| p != 0)
            .collect();

        for r in self.remote_drops.values_mut() {
            if r.model_hash64 == 0 {
                continue;
            }
            if !r.spawn_requested {
                r.spawn_requested = self.engine.spawn_object_direct(r.model_hash64, r.pos, true);
            } else if r.ptr == 0 && r.attach_tries < 30 {
                r.attach_tries += 1;
                if let Some(found) =
                    self.engine
                        .find_new_object_by_hash(r.model_hash64, r.pos, &existing_ptrs)
                {
                    r.ptr = found;
                    self.engine.move_object(found, r.pos, r.heading);
                }
            }
        }

        // 3. Scans `object_pool` every 200 ms to detect new bags/loot dropped near you
        if now.duration_since(self.last_obj_scan) < OBJECT_SCAN_INTERVAL {
            return;
        }
        self.last_obj_scan = now;

        // If this is the 1st scan or the player traveled far (> 35m), refresh the baseline to ignore static scenery
        let moved_far = self
            .baseline_origin
            .is_none_or(|orig| dist_sq(orig, local.pos) > 35.0 * 35.0);
        if moved_far {
            self.baseline_objects.clear();
            for (ptr, _, _, _) in self.engine.scan_objects_near(local.pos, 90.0) {
                self.baseline_objects.insert(ptr);
            }
            self.baseline_origin = Some(local.pos);
            return;
        }

        // Tracks objects you dropped yourself (movement or pickup by the game itself)
        let my_slot = self.my_slot();
        let mut removed_owned = Vec::new();
        for (&id, od) in &mut self.owned_drops {
            if od.ptr == 0 {
                continue;
            }
            if !self.engine.is_object_live(od.ptr) {
                removed_owned.push(id);
                continue;
            }
            if let Some((p, h)) = self.engine.entity_pos_heading(od.ptr)
                && dist_sq(p, od.last_pos) > 0.25 * 0.25
            {
                od.last_pos = p;
                if let Some(net) = &self.net {
                    let _ = net.tx.send(NetOut::Event(CoopEvent::ObjectMove {
                        sender_slot: my_slot,
                        drop_id: id,
                        pos: p,
                        heading: h,
                    }));
                }
            }
        }
        for id in removed_owned {
            self.owned_drops.remove(&id);
            if let Some(net) = &self.net {
                let _ = net.tx.send(NetOut::Event(CoopEvent::ObjectPickup {
                    sender_slot: self.my_slot(),
                    drop_id: id,
                }));
            }
        }

        // Detects NEW objects that appeared within 4.5 m of you (dropped bags, weapons, jewels!)
        if self.peers.is_empty() || self.owned_drops.len() >= 16 {
            return;
        }
        let near = self.engine.scan_objects_near(local.pos, 4.5);
        for (ptr, model_hash64, pos, heading) in near {
            if self.baseline_objects.contains(&ptr)
                || self.owned_drops.values().any(|o| o.ptr == ptr)
                || self.remote_drops.values().any(|r| r.ptr == ptr)
            {
                continue;
            }
            self.baseline_objects.insert(ptr);
            let drop_id = self.alloc_drop_id();
            self.owned_drops
                .insert(drop_id, OwnedDrop { ptr, last_pos: pos });
            if let Some(net) = &self.net {
                let _ = net.tx.send(NetOut::Event(CoopEvent::ObjectDrop {
                    sender_slot: self.my_slot(),
                    drop_id,
                    model_hash64,
                    item_hash: 0,
                    cash_value: 0,
                    pos,
                    heading,
                }));
            }
        }
    }

    fn handle_event(&mut self, now: Instant, local: &LocalSnapshot, ev: CoopEvent) {
        match ev {
            CoopEvent::Shot {
                sender_slot,
                weapon,
                damage,
                origin,
                target,
            } if sender_slot != self.my_slot() => {
                if let Some(peer) = self.peers.get_mut(&sender_slot) {
                    peer.shot_aim_until = Some((now + Duration::from_millis(450), target));
                    if weapon != 0 && peer.ped_ptr != 0 && peer.equipped_weapon != weapon {
                        self.engine.give_and_equip_weapon(peer.ped_ptr, weapon);
                        peer.equipped_weapon = weapon;
                    }
                }
                if self.is_host() {
                    let mut exclude = vec![local.ped_ptr];
                    for p in self.peers.values() {
                        if p.ped_ptr != 0 {
                            exclude.push(p.ped_ptr);
                        }
                    }
                    let killed = self.engine.apply_shot_along_ray(
                        origin,
                        target,
                        i32::from(damage.max(10)),
                        &exclude,
                    );
                    if killed && local.wanted == 0 {
                        self.engine.set_wanted_level(local.ped_ptr, 1);
                    }
                }
            }
            CoopEvent::Revive { target_slot, .. } if target_slot == self.my_slot() => {
                if self.downed_since.take().is_some() {
                    self.engine.set_ped_downed_ragdoll(local.ped_ptr, false);
                    self.engine.set_damage_proof(local.ped_ptr, false);
                    self.engine
                        .set_ped_health(local.ped_ptr, (local.max_hp * 0.50).max(50.0));
                    self.set_toast("You were revived by your partner!");
                }
            }
            CoopEvent::EntityHit {
                model,
                pos,
                damage,
                lethal,
                ..
            } if self.is_host() => {
                let mut exclude = vec![local.ped_ptr];
                for p in self.peers.values() {
                    if p.ped_ptr != 0 {
                        exclude.push(p.ped_ptr);
                    }
                }
                let killed = self
                    .engine
                    .apply_remote_hit_to_npc(model, pos, damage, lethal, &exclude);
                if killed && local.wanted == 0 {
                    self.engine.set_wanted_level(local.ped_ptr, 1);
                }
            }
            CoopEvent::Explosion {
                sender_slot,
                tag,
                pos,
            } if sender_slot != self.my_slot() => {
                let engine = &self.engine;
                explosion_hook::replay_remote(pos, || engine.spawn_explosion(pos, tag));
            }
            CoopEvent::HeistState { .. } => {
                self.heist.apply_remote_event(ev);
            }
            CoopEvent::SwapProtagReq {
                sender_slot,
                want_protag,
            } => {
                self.pending_swap_from = Some((sender_slot, want_protag, now));
                self.set_toast("Partner requested a Jason<->Lucia swap! [F11] to accept.");
            }
            CoopEvent::SwapProtagAck {
                accepted: true,
                new_host_protag,
                ..
            } => {
                let target = if self.is_host() {
                    Protag::from_u8(new_host_protag)
                } else {
                    Protag::from_u8(new_host_protag).partner()
                };
                self.engine.try_switch_protag(target);
                self.set_toast(format!("Swap complete: you are now {target:?}!"));
            }
            CoopEvent::CrimeReport { min_wanted, .. } if self.is_host() => {
                if min_wanted > local.wanted {
                    self.engine.set_wanted_level(local.ped_ptr, min_wanted);
                }
            }
            CoopEvent::SlowMoRule {
                shared,
                target_scale,
            } => {
                self.cfg.shared_slowmo = shared;
                self.shared_slowmo_target = target_scale;
            }
            CoopEvent::Speech {
                sender_slot,
                category,
                pos,
            } => {
                if let Some(peer) = self.peers.get(&sender_slot)
                    && peer.ped_ptr != 0
                {
                    let _ = self.engine.play_ped_speech(peer.ped_ptr, category);
                }
                // Makes the nearest NPC react by speaking/cursing back!
                let reply_cat = match category {
                    speech_cat::INSULT | speech_cat::CURSE => speech_cat::CURSE,
                    speech_cat::TAUNT => speech_cat::INSULT,
                    speech_cat::GREET | speech_cat::FRIENDLY => speech_cat::GREET,
                    _ => 0,
                };
                if reply_cat != 0 {
                    let mut exclude = vec![local.ped_ptr];
                    for p in self.peers.values() {
                        if p.ped_ptr != 0 {
                            exclude.push(p.ped_ptr);
                        }
                    }
                    if let Some(npc) = self.engine.find_nearest_npc_around(pos, 10.0, &exclude) {
                        self.pending_speech_reply =
                            Some((npc, reply_cat, now + Duration::from_millis(850)));
                    }
                }
            }
            CoopEvent::ObjectDrop {
                sender_slot,
                drop_id,
                model_hash64,
                item_hash,
                cash_value,
                pos,
                heading,
            } if sender_slot != self.my_slot() => {
                if let Some(old) = self.remote_drops.remove(&drop_id)
                    && old.ptr != 0
                {
                    self.engine.destroy_object(old.ptr);
                }
                self.remote_drops.insert(
                    drop_id,
                    RemoteDrop {
                        ptr: 0,
                        model_hash64,
                        item_hash,
                        cash_value,
                        pos,
                        heading,
                        spawn_requested: false,
                        attach_tries: 0,
                    },
                );
                if cash_value > 0 {
                    self.set_toast(format!(
                        "Partner dropped loot on the ground (+${cash_value})! Get close and press [E]."
                    ));
                }
            }
            CoopEvent::ObjectMove {
                drop_id,
                pos,
                heading,
                ..
            } => {
                if let Some(r) = self.remote_drops.get_mut(&drop_id) {
                    r.pos = pos;
                    r.heading = heading;
                    if r.ptr != 0 {
                        self.engine.move_object(r.ptr, pos, heading);
                    }
                }
            }
            CoopEvent::Radio {
                sender_slot,
                station,
                track,
                time,
            } if sender_slot != self.my_slot() => {
                self.peer_radio
                    .insert(sender_slot, (now, station, track, time));
            }
            CoopEvent::ObjectPickup { drop_id, .. } => {
                if let Some(r) = self.remote_drops.remove(&drop_id)
                    && r.ptr != 0
                {
                    self.engine.destroy_object(r.ptr);
                }
                if let Some(o) = self.owned_drops.remove(&drop_id)
                    && o.ptr != 0
                {
                    self.engine.destroy_object(o.ptr);
                }
            }
            _ => {}
        }
    }

    fn send_local_state(&mut self, local: &LocalSnapshot) {
        self.seq = self.seq.wrapping_add(1);
        let sc = script_bridge::local_status();
        let mut flags = 0u16;
        if self.is_host() {
            flags |= pflags::IS_HOST;
        }
        if local.veh_ptr != 0 {
            flags |= pflags::IN_VEHICLE;
        }
        if local.siren_on {
            flags |= pflags::SIREN_ON;
        }
        if sc.shooting {
            flags |= pflags::SHOOTING;
        }
        if sc.aiming {
            flags |= pflags::AIMING;
        }
        if sc.crouching {
            flags |= pflags::CROUCHED;
        }
        if sc.jumping {
            flags |= pflags::JUMPING;
        }
        if sc.running {
            flags |= pflags::RUNNING;
        }
        if sc.sprinting {
            flags |= pflags::SPRINTING;
        }
        if sc.swimming {
            flags |= pflags::SWIMMING;
        }
        if sc.climbing {
            flags |= pflags::CLIMBING;
        }
        if self.downed_since.is_some() {
            flags |= pflags::DOWNED;
        }
        if local.hp <= 0.5 || sc.dead {
            flags |= pflags::DEAD;
        }
        if local.in_mission {
            flags |= pflags::IN_MISSION;
        }
        if self.cfg.shared_slowmo {
            flags |= pflags::SLOWMO_SHARED;
        }
        if self.local_has_duffel {
            flags |= pflags::HAS_DUFFEL;
        }

        let outfit_hash = self.engine.read_ped_outfit_hash(local.ped_ptr);
        let weapon_hash = if sc.weapon != 0 {
            sc.weapon
        } else {
            local.weapon_hash
        };

        let speed = self.local_vel[0].hypot(self.local_vel[1]);
        let gait = if sc.sprinting || speed >= 4.2 {
            3
        } else if sc.running || speed >= 1.8 {
            2
        } else if speed >= 0.35 {
            1
        } else {
            0
        } | if sc.in_cover { gait_bits::IN_COVER } else { 0 };

        let (veh_seat, riding_slot) = if let Some((slot, _, seat)) = self.local_riding {
            if local.veh_ptr != 0 || self.engine.read_ped_vehicle_ptr(local.ped_ptr).is_some() {
                flags |= pflags::IN_VEHICLE;
                (seat, slot)
            } else {
                (SEAT_ON_FOOT, NO_RIDING_SLOT)
            }
        } else if local.veh_ptr != 0 {
            (SEAT_DRIVER, NO_RIDING_SLOT)
        } else {
            (SEAT_ON_FOOT, NO_RIDING_SLOT)
        };

        let (clock_hour, clock_min, clock_sec, weather_hash, weather_hash2, weather_mix) =
            if let Some(env) = sc.env {
                (
                    env.clock[0],
                    env.clock[1],
                    env.clock[2],
                    env.weather[0],
                    env.weather[1],
                    (env.mix.clamp(0.0, 1.0) * 255.0).round() as u8,
                )
            } else {
                (
                    local.clock_hour,
                    local.clock_min,
                    0,
                    local.weather_hash,
                    0,
                    0,
                )
            };

        let st = PlayerState {
            slot: self.my_slot(),
            protag: local.protag as u8,
            wanted: local.wanted,
            gait,
            seq: self.seq,
            flags,
            hp: local.hp.clamp(0.0, 10000.0) as i16,
            max_hp: local.max_hp.clamp(1.0, 10000.0) as i16,
            clock_hour,
            clock_min,
            pos: local.pos,
            vel: self.local_vel,
            heading: local.heading,
            weapon_hash,
            outfit_hash,
            weather_hash,
            time_scale: local.time_scale,
            veh_model: local.veh_model,
            veh_pos: local.veh_pos,
            veh_heading: local.veh_heading,
            aim_target: sc.aim_target,
            veh_seat,
            riding_slot,
            weather_mix,
            clock_sec,
            weather_hash2,
        };
        if let Some(net) = &self.net {
            let _ = net.tx.send(NetOut::Player(st));
        }
    }

    fn apply_host_entities(&mut self, now: Instant, items: &[EntitySnap]) {
        let changes = self.tracker.step(items);
        for ch in changes {
            match ch {
                SlotChange::Born(idx) => {
                    if let Some(slot) = self.tracker.slot(idx) {
                        self.npc_slots.insert(
                            idx,
                            ReplicatedNpc {
                                ped_ptr: 0,
                                glide: Glide::new(slot.snap.pos, slot.snap.heading, now),
                                last_snap: slot.snap,
                                equipped_weapon: 0,
                                last_hp: -1.0,
                                loco: None,
                            },
                        );
                    }
                }
                SlotChange::Moved(idx) => {
                    if let (Some(slot), Some(rep)) =
                        (self.tracker.slot(idx), self.npc_slots.get_mut(&idx))
                    {
                        rep.last_snap = slot.snap;
                        rep.glide.push_state(slot.snap.pos, slot.snap.heading, slot.snap.vel, now);
                    }
                }
                SlotChange::Died(idx) => {
                    if let Some(rep) = self.npc_slots.remove(&idx)
                        && rep.ped_ptr != 0
                    {
                        self.engine.destroy_ped(rep.ped_ptr);
                    }
                }
            }
        }
    }

    fn step_remote_peers(&mut self, now: Instant, local: &LocalSnapshot) {
        let my_slot = self.my_slot();
        let local_ped = local.ped_ptr;
        let local_veh = local.veh_ptr;
        let roster_names = self.roster.as_ref().map(|r| r.names.clone());
        let used_peds: Vec<usize> = self
            .peers
            .values()
            .filter_map(|p| (p.ped_ptr != 0).then_some(p.ped_ptr))
            .collect();

        let mut expired = Vec::new();
        for (&slot, peer) in &mut self.peers {
            if now.duration_since(peer.last_seen) > Duration::from_secs(10) {
                expired.push(slot);
                continue;
            }
            if peer.ped_ptr != 0 && !self.engine.is_ped_live(peer.ped_ptr) {
                script_bridge::remove_puppet(peer.ped_ptr);
                peer.ped_ptr = 0;
                peer.story_owned = false;
                peer.script_handle = [0, 0];
                peer.equipped_weapon = 0;
                peer.applied_outfit = 0;
                peer.loco = None;
            }
            if peer.ped_ptr == 0 && now.duration_since(self.last_spawn_at) >= SPAWN_COOLDOWN {
                let want_protag = Protag::from_u8(peer.last_state.protag);
                // First tries to reuse the story's Lucia/Jason if already alive in the scene!
                let story_ped = self
                    .engine
                    .find_story_partner_ped(local_ped, peer.last_state.pos, want_protag)
                    .filter(|p| !used_peds.contains(p));
                if let Some(ped) = story_ped {
                    self.engine.set_damage_proof(ped, true);
                    let sh = self
                        .engine
                        .get_script_handle(ped)
                        .map(|h| h.0)
                        .unwrap_or([0, 0]);
                    peer.ped_ptr = ped;
                    peer.story_owned = true;
                    peer.script_handle = sh;
                    peer.equipped_weapon = 0;
                    peer.applied_outfit = 0;
                    self.last_spawn_at = now;
                    log_core(
                        &self.cfg.stuff_dir,
                        &format!("Story partner reused (slot {slot}) at {ped:#x}"),
                    );
                } else {
                    let model = match want_protag {
                        Protag::Jason => self.engine.rvas.protag_model_hash_0,
                        Protag::Lucia | Protag::Custom => self.engine.rvas.protag_model_hash_1,
                    };
                    if let Some(mid) = self.engine.ensure_model_loaded(model)
                        && let Some(ped) = self.engine.spawn_ped_direct(
                            mid,
                            peer.last_state.pos,
                            peer.last_state.heading,
                            true,
                        )
                    {
                        self.engine.set_damage_proof(ped, true);
                        let oh = self.engine.dress_metaped(ped, peer.last_state.outfit_hash);
                        let sh = self
                            .engine
                            .get_script_handle(ped)
                            .map(|h| h.0)
                            .unwrap_or([0, 0]);
                        peer.ped_ptr = ped;
                        peer.story_owned = false;
                        peer.script_handle = sh;
                        peer.equipped_weapon = 0;
                        peer.applied_outfit = oh;
                        self.last_spawn_at = now;
                        log_core(
                            &self.cfg.stuff_dir,
                            &format!(
                                "Partner's puppet (slot {slot}) created at {ped:#x} (outfit={oh:#x}, handle={:#x}:{:#x})",
                                sh[0], sh[1]
                            ),
                        );
                    }
                }
            }
            if peer.ped_ptr != 0 {
                if peer.script_handle == [0, 0]
                    && let Some(h) = self.engine.get_script_handle(peer.ped_ptr)
                {
                    peer.script_handle = h.0;
                }
                // Updates the partner's clothes live if they changed outfit!
                if !peer.story_owned
                    && peer.last_state.outfit_hash != 0
                    && peer.last_state.outfit_hash != peer.applied_outfit
                {
                    let oh = self
                        .engine
                        .dress_metaped(peer.ped_ptr, peer.last_state.outfit_hash);
                    if oh != 0 {
                        peer.applied_outfit = oh;
                    }
                }
                if peer.last_state.weapon_hash != 0
                    && peer.last_state.weapon_hash != peer.equipped_weapon
                {
                    self.engine
                        .give_and_equip_weapon(peer.ped_ptr, peer.last_state.weapon_hash);
                    peer.equipped_weapon = peer.last_state.weapon_hash;
                }
                let want_duffel = (peer.last_state.flags & pflags::HAS_DUFFEL) != 0;
                if want_duffel != peer.applied_duffel {
                    let _ = self.engine.set_ped_duffel_bag(peer.ped_ptr, want_duffel);
                    peer.applied_duffel = want_duffel;
                }

                let is_jumping = (peer.last_state.flags & pflags::JUMPING) != 0;
                if is_jumping && !peer.prev_jumping {
                    peer.jump_seq = peer.jump_seq.wrapping_add(1);
                }
                peer.prev_jumping = is_jumping;

                let is_downed = (peer.last_state.flags & pflags::DOWNED) != 0;
                let base_name = roster_names
                    .as_ref()
                    .and_then(|v| v.get(slot as usize))
                    .filter(|s| !s.is_empty())
                    .cloned()
                    .unwrap_or_else(|| match Protag::from_u8(peer.last_state.protag) {
                        Protag::Jason => "Jason".into(),
                        Protag::Lucia => "Lucia".into(),
                        Protag::Custom => format!("Partner {slot}"),
                    });
                let dist_m = dist_sq(local.pos, peer.last_state.pos).sqrt().round() as i32;

                // Case A: Friend is riding as a PASSENGER in OUR local car (ZERO duplicated car!)
                let riding_my_car = peer.last_state.riding_slot == my_slot
                    && peer.last_state.veh_seat >= 0
                    && local_veh != 0
                    && self.engine.is_vehicle_live(local_veh);

                if riding_my_car {
                    if peer.veh_ptr != 0 && peer.veh_ptr != local_veh && !peer.riding_my_veh {
                        self.engine.destroy_vehicle(peer.veh_ptr);
                    }
                    if self.engine.read_ped_vehicle_ptr(peer.ped_ptr) != Some(local_veh) {
                        let _ = self
                            .engine
                            .seat_ped_in_passenger_seat(peer.ped_ptr, local_veh);
                    }
                    peer.veh_ptr = local_veh;
                    peer.riding_my_veh = true;

                    if script_bridge::is_active() && peer.script_handle != [0, 0] {
                        let tag = if is_downed {
                            format!("{base_name} [DOWNED]")
                        } else {
                            format!("{base_name} [PASSENGER]")
                        };
                        script_bridge::upsert_puppet_order(
                            peer.ped_ptr,
                            PuppetOrder {
                                handle: peer.script_handle,
                                in_vehicle: true,
                                walk: None,
                                aim: None,
                                crouch: false,
                                cover_at: None,
                                jump_seq: peer.jump_seq,
                                weapon: peer.last_state.weapon_hash,
                                nametag: Some(tag),
                                downed: is_downed,
                            },
                        );
                    }
                    continue;
                }

                // Case B: Friend driving their own car (or another car that is not ours)
                let peer_in_veh = (peer.last_state.flags & pflags::IN_VEHICLE) != 0
                    && peer.last_state.veh_model != 0
                    && peer.last_state.veh_seat == SEAT_DRIVER;

                if peer_in_veh {
                    if peer.riding_my_veh {
                        peer.riding_my_veh = false;
                        peer.veh_ptr = 0;
                    }
                    if peer.veh_ptr != 0 && !self.engine.is_vehicle_live(peer.veh_ptr) {
                        peer.veh_ptr = 0;
                    }
                    if peer.veh_ptr == 0 && now.duration_since(self.last_spawn_at) >= SPAWN_COOLDOWN
                    {
                        if let Some(veh) = self.engine.find_or_spawn_peer_vehicle(
                            peer.last_state.veh_model,
                            peer.last_state.veh_pos,
                            local_veh,
                        ) {
                            self.engine.unlock_vehicle_for_coop(veh);
                            self.engine.move_vehicle(
                                veh,
                                peer.last_state.veh_pos,
                                [0.0; 3],
                                peer.last_state.veh_heading,
                            );
                            let _ = self.engine.seat_ped_as_driver(peer.ped_ptr, veh);
                            peer.veh_ptr = veh;
                            self.last_spawn_at = now;
                        }
                    } else if peer.veh_ptr != 0
                        && self.engine.read_ped_vehicle_ptr(peer.ped_ptr) != Some(peer.veh_ptr)
                    {
                        let _ = self.engine.seat_ped_as_driver(peer.ped_ptr, peer.veh_ptr);
                    }
                } else if peer.veh_ptr != 0 {
                    self.engine.detach_ped_from_vehicle(peer.ped_ptr);
                    peer.veh_ptr = 0;
                    peer.riding_my_veh = false;
                }

                if peer_in_veh && peer.veh_ptr != 0 && self.engine.is_vehicle_live(peer.veh_ptr) {
                    let vel = peer.glide.velocity();
                    let (vpos, vh) = peer.glide.sample(now);
                    self.engine.move_vehicle(peer.veh_ptr, vpos, vel, vh);
                    self.engine.set_vehicle_siren(
                        peer.veh_ptr,
                        (peer.last_state.flags & pflags::SIREN_ON) != 0,
                    );
                    if script_bridge::is_active() && peer.script_handle != [0, 0] {
                        let tag = format!("{base_name} [CAR] • {dist_m}m");
                        script_bridge::upsert_puppet_order(
                            peer.ped_ptr,
                            PuppetOrder {
                                handle: peer.script_handle,
                                in_vehicle: true,
                                walk: None,
                                aim: None,
                                crouch: false,
                                cover_at: None,
                                jump_seq: peer.jump_seq,
                                weapon: peer.last_state.weapon_hash,
                                nametag: Some(tag),
                                downed: is_downed,
                            },
                        );
                    }
                } else {
                    // Case C: Friend on foot, real walk/run/crouch/jump/aim/shoot!
                    let (pos, h) = peer.glide.sample(now);
                    let mut vel = peer.glide.velocity();
                    if vel[0].hypot(vel[1]) < 0.1 {
                        vel = peer.last_state.vel;
                    }
                    let (err_3d, cur_h) = self
                        .engine
                        .entity_pos_heading(peer.ped_ptr)
                        .map(|(cur, ch)| (dist_sq(cur, pos).sqrt(), ch))
                        .unwrap_or((99.0, h));
                    let speed_xy = vel[0].hypot(vel[1]);
                    let in_cover = (peer.last_state.gait & gait_bits::IN_COVER) != 0;
                    let dh = (cur_h - h + std::f32::consts::PI).rem_euclid(std::f32::consts::TAU)
                        - std::f32::consts::PI;
                    if err_3d > 10.0 {
                        self.engine.move_ped(peer.ped_ptr, pos, [0.0; 3], h, true);
                    } else if speed_xy <= 0.35
                        && !in_cover
                        && (err_3d > 0.2 || dh.abs() > 0.45)
                        && err_3d <= 0.6
                    {
                        // Standing and almost in place: only fine adjustment of position and heading. Farther
                        // out they walk there (snapping from afar made the body slide).
                        self.engine.move_ped(peer.ped_ptr, pos, [0.0; 3], h, false);
                    } else if speed_xy > 0.35
                        && err_3d > 6.0
                        && now.duration_since(peer.last_path_fix) >= Duration::from_millis(1500)
                    {
                        // Running and well off the path: a rare pull. Pulling every frame (the body
                        // always stays a few meters behind the predicted position) broke the stride.
                        peer.last_path_fix = now;
                        self.engine.move_ped(peer.ped_ptr, pos, vel, h, false);
                    }
                    if err_3d > 10.0 {
                        // Already teleported above; the tasks restart on the next frame.
                    } else if script_bridge::is_active() && peer.script_handle != [0, 0] {
                        let moving = speed_xy > 0.35 || err_3d > 0.6;
                        let run_spd = if (peer.last_state.flags & pflags::SPRINTING) != 0
                            || (peer.last_state.gait & gait_bits::SPEED_MASK) >= 3
                            || speed_xy >= 4.2
                            || err_3d > 5.0
                        {
                            3.0
                        } else if (peer.last_state.flags & pflags::RUNNING) != 0
                            || (peer.last_state.gait & gait_bits::SPEED_MASK) == 2
                            || speed_xy >= 1.9
                            || err_3d > 2.2
                        {
                            2.1
                        } else {
                            1.2
                        };
                        let carrot = if speed_xy > 0.6 {
                            peer.glide.carrot(4.5).unwrap_or(pos)
                        } else {
                            pos
                        };
                        let walk = moving.then_some((carrot, run_spd));
                        let shot_aim = peer
                            .shot_aim_until
                            .filter(|(until, _)| now <= *until)
                            .map(|(_, pt)| pt);
                        let aiming =
                            (peer.last_state.flags & pflags::AIMING) != 0 || shot_aim.is_some();
                        let aim_pt = shot_aim.unwrap_or(peer.last_state.aim_target);
                        let aim = (aiming && aim_pt != [0.0; 3]).then_some((pos, aim_pt));
                        let crouch = (peer.last_state.flags & pflags::CROUCHED) != 0;
                        let cover_at = (in_cover && speed_xy <= 0.6).then_some(pos);
                        let tag = if is_downed {
                            format!("{base_name} [DOWNED - F11/Y] • {dist_m}m")
                        } else {
                            format!("{base_name} • {dist_m}m")
                        };
                        script_bridge::upsert_puppet_order(
                            peer.ped_ptr,
                            PuppetOrder {
                                handle: peer.script_handle,
                                in_vehicle: false,
                                walk,
                                aim,
                                crouch,
                                cover_at,
                                jump_seq: peer.jump_seq,
                                weapon: peer.last_state.weapon_hash,
                                nametag: Some(tag),
                                downed: is_downed,
                            },
                        );
                    } else {
                        self.engine.drive_ped_to_world_pos(
                            peer.ped_ptr,
                            local_ped,
                            pos,
                            vel,
                            h,
                            &mut peer.loco,
                            now,
                        );
                    }
                }
            }
        }
        for slot in expired {
            if let Some(peer) = self.peers.remove(&slot) {
                if peer.ped_ptr != 0 {
                    script_bridge::remove_puppet(peer.ped_ptr);
                    if !peer.story_owned {
                        self.engine.destroy_ped(peer.ped_ptr);
                    }
                }
                if peer.veh_ptr != 0 && !peer.riding_my_veh {
                    self.engine.destroy_vehicle(peer.veh_ptr);
                }
            }
        }
    }

    fn step_replicated_npcs(
        &mut self,
        now: Instant,
        local: &LocalSnapshot,
        sc: &script_bridge::LocalScriptStatus,
    ) {
        let my_slot = self.my_slot();
        let local_ped = local.ped_ptr;
        let mut hit_events: Vec<CoopEvent> = Vec::new();

        for rep in self.npc_slots.values_mut() {
            // Replicates only NPCs/Police on foot (does not use spawn_cheat_vehicle in bursts on the Client!)
            if rep.last_snap.kind != ekind::PED && rep.last_snap.kind != ekind::COP_PED {
                continue;
            }
            if rep.ped_ptr != 0 && !self.engine.is_ped_live(rep.ped_ptr) {
                rep.ped_ptr = 0;
                rep.last_hp = -1.0;
                rep.loco = None;
            }
            if rep.ped_ptr == 0
                && now.duration_since(self.last_spawn_at) >= SPAWN_COOLDOWN
                && let Some(mid) = self.engine.ensure_model_loaded(rep.last_snap.model)
            {
                let ground_pos = self.engine.snap_ped_pos_to_ground(rep.last_snap.pos);
                if let Some(ped) =
                    self.engine
                        .spawn_ped_direct(mid, ground_pos, rep.last_snap.heading, false)
                {
                    let (base_hp, _) = self.engine.ped_health(ped);
                    rep.ped_ptr = ped;
                    rep.equipped_weapon = 0;
                    rep.last_hp = base_hp;
                    self.last_spawn_at = now;
                }
            }

            if rep.ped_ptr == 0 {
                continue;
            }

            let host_dead = (rep.last_snap.flags & eflags::DEAD) != 0 || rep.last_snap.hp <= 0;
            if host_dead {
                // Only once: zeroing the health of an already dead ped every frame crashed the game.
                if rep.last_hp != 0.0 {
                    let (cur, _) = self.engine.ped_health(rep.ped_ptr);
                    if cur > 0.5 {
                        self.engine.damage_ped(rep.ped_ptr, cur, 0.0);
                    }
                    rep.last_hp = 0.0;
                }
                continue;
            }

            if rep.last_snap.weapon != 0 && rep.last_snap.weapon != rep.equipped_weapon {
                self.engine
                    .give_and_equip_weapon(rep.ped_ptr, rep.last_snap.weapon);
                rep.equipped_weapon = rep.last_snap.weapon;
            }

            // Real damage detection based on the ped's native HP (ZERO TRAP_HEALTH false positives!)
            let (cur_hp, _) = self.engine.ped_health(rep.ped_ptr);
            if rep.last_hp < 0.0 {
                rep.last_hp = cur_hp;
            } else if cur_hp < rep.last_hp - 1.5 {
                let player_engaged =
                    sc.shooting || sc.aiming || dist_sq(local.pos, rep.last_snap.pos) <= 4.0 * 4.0;
                if player_engaged {
                    let dmg = (rep.last_hp - cur_hp).clamp(1.0, 500.0) as i32;
                    let lethal = cur_hp <= 0.5 || dmg >= rep.last_snap.hp as i32;
                    hit_events.push(CoopEvent::EntityHit {
                        sender_slot: my_slot,
                        model: rep.last_snap.model,
                        pos: rep.last_snap.pos,
                        damage: dmg,
                        lethal,
                    });
                }
                rep.last_hp = cur_hp;
            } else if cur_hp > rep.last_hp {
                rep.last_hp = cur_hp;
            }

            let (pos, h) = rep.glide.sample(now);
            let vel = rep.glide.velocity();
            self.engine.drive_ped_to_world_pos(
                rep.ped_ptr,
                local_ped,
                pos,
                vel,
                h,
                &mut rep.loco,
                now,
            );
        }

        if let Some(net) = &self.net {
            for ev in hit_events {
                let _ = net.tx.send(NetOut::Event(ev));
            }
        }
    }

    fn cleanup_replicated_entities(&mut self) {
        self.tracker.clear();
        for (_, rep) in self.npc_slots.drain() {
            if rep.ped_ptr != 0 {
                self.engine.destroy_ped(rep.ped_ptr);
            }
        }
    }

    pub fn shutdown(mut self) {
        SkyTransition::cancel();
        self.sky = None;
        self.engine.set_local_population_suppressed(false);
        self.heist.cancel(&self.engine);
        self.clear_all_remote_entities();
        if let Some(net) = self.net.take() {
            net.stop();
        }
        if let Some(ui) = self.ui.take() {
            ui.stop();
        }
        log_core(
            &self.cfg.stuff_dir,
            "coop_core v1.4.10 shut down cleanly.",
        );
    }
}
