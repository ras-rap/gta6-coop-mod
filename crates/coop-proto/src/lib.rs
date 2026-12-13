//! Zero-copy binary protocol of the GTA VI Co-op Mod (VCPH / VCPR / VCP3 / VCPN / VCPE).
//!
//! Every packet fits comfortably within the 1400 byte MTU limit
//! of `coop-relay.py` v3 (no IP fragmentation).

pub mod glide;
pub mod tracker;

pub const MAGIC_HELLO: [u8; 4] = *b"VCPH";
pub const MAGIC_ROSTER: [u8; 4] = *b"VCPR";
pub const MAGIC_PLAYER: [u8; 4] = *b"VCP3";
pub const MAGIC_ENTITIES: [u8; 4] = *b"VCPN";
pub const MAGIC_EVENT: [u8; 4] = *b"VCPE";

pub const NAME_LEN: usize = 16;
pub const ROOM_NAME_LEN: usize = 32;
pub const MAX_BATCH_ENTITIES: usize = 24;
pub const MAX_UDP_PACKET: usize = 1400;

/// Player state flags in `PlayerState::flags`.
pub mod pflags {
    pub const IS_HOST: u16 = 1 << 0;
    pub const IN_VEHICLE: u16 = 1 << 1;
    pub const SIREN_ON: u16 = 1 << 2;
    pub const SHOOTING: u16 = 1 << 3;
    pub const AIMING: u16 = 1 << 4;
    pub const CROUCHED: u16 = 1 << 5;
    pub const DOWNED: u16 = 1 << 6;
    pub const DEAD: u16 = 1 << 7;
    pub const IN_MISSION: u16 = 1 << 8;
    pub const SLOWMO_SHARED: u16 = 1 << 9;
    pub const JUMPING: u16 = 1 << 10;
    pub const RUNNING: u16 = 1 << 11;
    pub const SPRINTING: u16 = 1 << 12;
    pub const SWIMMING: u16 = 1 << 13;
    pub const CLIMBING: u16 = 1 << 14;
    pub const HAS_DUFFEL: u16 = 1 << 15;
}

/// Extra bits inside `gait` (all 16 bits of `flags` are in use).
pub mod gait_bits {
    /// Step speed (0 stopped, 1 walking, 2 running, 3 sprinting).
    pub const SPEED_MASK: u8 = 0x0F;
    /// In cover (touching a wall/car).
    pub const IN_COVER: u8 = 0x80;
}

/// Speech categories / real voice of the RAGE 9 engine (`speech_hash_*`).
pub mod speech_cat {
    pub const GREET: u8 = 1;
    pub const FRIENDLY: u8 = 2;
    pub const TAUNT: u8 = 3;
    pub const CURSE: u8 = 4;
    pub const CHEER: u8 = 5;
    pub const THANKS: u8 = 6;
    pub const SHOCKED: u8 = 7;
    pub const INSULT: u8 = 8;
    pub const BYE: u8 = 9;
}

/// Controlled protagonist.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Protag {
    #[default]
    Jason = 0,
    Lucia = 1,
    Custom = 2,
}

impl Protag {
    pub fn from_u8(v: u8) -> Self {
        match v {
            0 => Self::Jason,
            1 => Self::Lucia,
            _ => Self::Custom,
        }
    }

    pub fn partner(self) -> Self {
        match self {
            Self::Jason => Self::Lucia,
            Self::Lucia => Self::Jason,
            Self::Custom => Self::Lucia,
        }
    }
}

/// Deterministic FNV-1a 64-bit over the room code (lowercase, trimmed).
/// Identical to the calculation done in the PowerShell scripts for the `/save/<room_key>` endpoint.
pub fn room_key_from_code(code: &str) -> u64 {
    let trimmed = code.trim().to_ascii_lowercase();
    let mut hash: u64 = 0xcbf29ce484222325;
    for b in trimmed.as_bytes() {
        hash ^= *b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

/// Formats the room key as 16 lowercase hex digits (used in `POST/GET /save/<hex>`).
pub fn room_key_hex(room_key: u64) -> String {
    format!("{room_key:016x}")
}

fn write_fixed_str(dst: &mut [u8], s: &str) {
    dst.fill(0);
    let bytes = s.as_bytes();
    let n = bytes.len().min(dst.len());
    dst[..n].copy_from_slice(&bytes[..n]);
}

fn read_fixed_str(src: &[u8]) -> String {
    let end = src.iter().position(|&b| b == 0).unwrap_or(src.len());
    String::from_utf8_lossy(&src[..end]).into_owned()
}

/// `VCPH` packet (52 bytes): registration/keepalive in the relay room.
pub fn encode_hello(room_key: u64, player_name: &str, public_room_name: &str) -> [u8; 60] {
    let mut buf = [0u8; 60];
    buf[0..4].copy_from_slice(&MAGIC_HELLO);
    buf[4..12].copy_from_slice(&room_key.to_le_bytes());
    write_fixed_str(&mut buf[12..28], player_name);
    write_fixed_str(&mut buf[28..60], public_room_name);
    buf
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Roster {
    pub online: u8,
    pub room_max: u8,
    pub my_index: u8,
    pub names: Vec<String>,
}

impl Roster {
    pub fn is_host(&self) -> bool {
        self.my_index == 0
    }

    pub fn decode(data: &[u8]) -> Option<Self> {
        if data.len() < 8 || data[0..4] != MAGIC_ROSTER {
            return None;
        }
        let online = data[4];
        let room_max = data[5];
        let my_index = data[6];
        let count = data[7] as usize;
        if data.len() < 8 + count * NAME_LEN {
            return None;
        }
        let mut names = Vec::with_capacity(count);
        for i in 0..count {
            let off = 8 + i * NAME_LEN;
            names.push(read_fixed_str(&data[off..off + NAME_LEN]));
        }
        Some(Self {
            online,
            room_max,
            my_index,
            names,
        })
    }
}

/// Special constants for `PlayerState::veh_seat` and `riding_slot`.
pub const SEAT_ON_FOOT: i8 = -128;
pub const SEAT_DRIVER: i8 = -1;
pub const NO_RIDING_SLOT: u8 = 0xFF;

/// `VCP3` packet (fixed 108 bytes): full state of one player at 20 Hz.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlayerState {
    pub slot: u8,
    pub protag: u8,
    pub wanted: u8,
    pub gait: u8,
    pub seq: u32,
    pub flags: u16,
    pub hp: i16,
    pub max_hp: i16,
    pub clock_hour: u8,
    pub clock_min: u8,
    pub pos: [f32; 3],
    pub vel: [f32; 3],
    pub heading: f32,
    pub weapon_hash: u32,
    pub outfit_hash: u32,
    pub weather_hash: u32,
    pub time_scale: f32,
    pub veh_model: u64,
    pub veh_pos: [f32; 3],
    pub veh_heading: f32,
    pub aim_target: [f32; 3],
    /// `-128` = on foot, `-1` = driver, `0..=15` = passenger seat.
    pub veh_seat: i8,
    /// `0xFF` = not riding along in any car; `0..=3` = slot of the partner driver.
    pub riding_slot: u8,
    /// Weather blend `0..=255` (`0.0..=1.0`) between `weather_hash` and `weather_hash2`.
    pub weather_mix: u8,
    /// Exact seconds of the clock (`0..=59`).
    pub clock_sec: u8,
    /// Second weather hash (`GET_CURR_WEATHER_STATE`) for a faithful sky/rain transition.
    pub weather_hash2: u32,
}

impl Default for PlayerState {
    fn default() -> Self {
        Self {
            slot: 0,
            protag: Protag::Jason as u8,
            wanted: 0,
            gait: 0,
            seq: 0,
            flags: 0,
            hp: 100,
            max_hp: 100,
            clock_hour: 12,
            clock_min: 0,
            pos: [0.0; 3],
            vel: [0.0; 3],
            heading: 0.0,
            weapon_hash: 0,
            outfit_hash: 0,
            weather_hash: 0,
            time_scale: 1.0,
            veh_model: 0,
            veh_pos: [0.0; 3],
            veh_heading: 0.0,
            aim_target: [0.0; 3],
            veh_seat: SEAT_ON_FOOT,
            riding_slot: NO_RIDING_SLOT,
            weather_mix: 0,
            clock_sec: 0,
            weather_hash2: 0,
        }
    }
}

pub const PLAYER_STATE_LEN: usize = 108;

impl PlayerState {
    pub fn encode(&self) -> [u8; PLAYER_STATE_LEN] {
        let mut b = [0u8; PLAYER_STATE_LEN];
        b[0..4].copy_from_slice(&MAGIC_PLAYER);
        b[4] = self.slot;
        b[5] = self.protag;
        b[6] = self.wanted;
        b[7] = self.gait;
        b[8..12].copy_from_slice(&self.seq.to_le_bytes());
        b[12..14].copy_from_slice(&self.flags.to_le_bytes());
        b[14..16].copy_from_slice(&self.hp.to_le_bytes());
        b[16..18].copy_from_slice(&self.max_hp.to_le_bytes());
        b[18] = self.clock_hour;
        b[19] = self.clock_min;
        for i in 0..3 {
            b[20 + i * 4..24 + i * 4].copy_from_slice(&self.pos[i].to_le_bytes());
            b[32 + i * 4..36 + i * 4].copy_from_slice(&self.vel[i].to_le_bytes());
        }
        b[44..48].copy_from_slice(&self.heading.to_le_bytes());
        b[48..52].copy_from_slice(&self.weapon_hash.to_le_bytes());
        b[52..56].copy_from_slice(&self.outfit_hash.to_le_bytes());
        b[56..60].copy_from_slice(&self.weather_hash.to_le_bytes());
        b[60..64].copy_from_slice(&self.time_scale.to_le_bytes());
        b[64..72].copy_from_slice(&self.veh_model.to_le_bytes());
        for i in 0..3 {
            b[72 + i * 4..76 + i * 4].copy_from_slice(&self.veh_pos[i].to_le_bytes());
        }
        b[84..88].copy_from_slice(&self.veh_heading.to_le_bytes());
        for i in 0..3 {
            b[88 + i * 4..92 + i * 4].copy_from_slice(&self.aim_target[i].to_le_bytes());
        }
        b[100] = self.veh_seat as u8;
        b[101] = self.riding_slot;
        b[102] = self.weather_mix;
        b[103] = self.clock_sec;
        b[104..108].copy_from_slice(&self.weather_hash2.to_le_bytes());
        b
    }

    pub fn decode(b: &[u8]) -> Option<Self> {
        if b.len() < 96 || b[0..4] != MAGIC_PLAYER {
            return None;
        }
        let f32_at = |o: usize| f32::from_le_bytes(b[o..o + 4].try_into().unwrap());
        let u32_at = |o: usize| u32::from_le_bytes(b[o..o + 4].try_into().unwrap());
        let u64_at = |o: usize| u64::from_le_bytes(b[o..o + 8].try_into().unwrap());
        let flags = u16::from_le_bytes(b[12..14].try_into().unwrap());
        let aim_target = if b.len() >= 100 {
            [f32_at(88), f32_at(92), f32_at(96)]
        } else {
            [0.0; 3]
        };
        let (veh_seat, riding_slot, weather_mix, clock_sec, weather_hash2) = if b.len() >= 108 {
            // Backward compatibility with v1.3.1, which sent zeros in b[100..108]
            let raw_seat = b[100] as i8;
            let raw_ride = b[101];
            let all_zero = b[100..108].iter().all(|&x| x == 0);
            if all_zero {
                let inferred_seat = if (flags & pflags::IN_VEHICLE) != 0 {
                    SEAT_DRIVER
                } else {
                    SEAT_ON_FOOT
                };
                (inferred_seat, NO_RIDING_SLOT, 0, 0, 0)
            } else {
                (raw_seat, raw_ride, b[102], b[103], u32_at(104))
            }
        } else {
            let inferred_seat = if (flags & pflags::IN_VEHICLE) != 0 {
                SEAT_DRIVER
            } else {
                SEAT_ON_FOOT
            };
            (inferred_seat, NO_RIDING_SLOT, 0, 0, 0)
        };
        Some(Self {
            slot: b[4],
            protag: b[5],
            wanted: b[6],
            gait: b[7],
            seq: u32_at(8),
            flags,
            hp: i16::from_le_bytes(b[14..16].try_into().unwrap()),
            max_hp: i16::from_le_bytes(b[16..18].try_into().unwrap()),
            clock_hour: b[18],
            clock_min: b[19],
            pos: [f32_at(20), f32_at(24), f32_at(28)],
            vel: [f32_at(32), f32_at(36), f32_at(40)],
            heading: f32_at(44),
            weapon_hash: u32_at(48),
            outfit_hash: u32_at(52),
            weather_hash: u32_at(56),
            time_scale: f32_at(60),
            veh_model: u64_at(64),
            veh_pos: [f32_at(72), f32_at(76), f32_at(80)],
            veh_heading: f32_at(84),
            aim_target,
            veh_seat,
            riding_slot,
            weather_mix,
            clock_sec,
            weather_hash2,
        })
    }
}

/// Entity kind in the `VCPN` batch.
pub mod ekind {
    pub const PED: u8 = 0;
    pub const VEHICLE: u8 = 1;
    pub const COP_PED: u8 = 2;
    pub const COP_VEHICLE: u8 = 3;
}

/// Entity flags in `EntitySnap::flags`.
pub mod eflags {
    pub const DEAD: u8 = 1 << 0;
    pub const SIREN: u8 = 1 << 1;
    pub const IN_COMBAT: u8 = 1 << 2;
    pub const HANDS_UP: u8 = 1 << 3;
    pub const MISSION_ALLY: u8 = 1 << 4;
    pub const MISSION_ENEMY: u8 = 1 << 5;
}

/// Compact snapshot of 1 NPC or vehicle (44 bytes). 24 entities = 1064 bytes (< 1400 MTU).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EntitySnap {
    pub kind: u8,
    pub flags: u8,
    pub hp: i16,
    pub model: u64,
    pub pos: [f32; 3],
    pub heading: f32,
    pub vel: [f32; 3],
    pub weapon: u32,
}

pub const ENTITY_SNAP_LEN: usize = 44;

impl EntitySnap {
    pub fn write_into(&self, dst: &mut [u8]) {
        dst[0] = self.kind;
        dst[1] = self.flags;
        dst[2..4].copy_from_slice(&self.hp.to_le_bytes());
        dst[4..12].copy_from_slice(&self.model.to_le_bytes());
        for i in 0..3 {
            dst[12 + i * 4..16 + i * 4].copy_from_slice(&self.pos[i].to_le_bytes());
            dst[28 + i * 4..32 + i * 4].copy_from_slice(&self.vel[i].to_le_bytes());
        }
        dst[24..28].copy_from_slice(&self.heading.to_le_bytes());
        dst[40..44].copy_from_slice(&self.weapon.to_le_bytes());
    }

    pub fn read_from(src: &[u8]) -> Self {
        let f32_at = |o: usize| f32::from_le_bytes(src[o..o + 4].try_into().unwrap());
        Self {
            kind: src[0],
            flags: src[1],
            hp: i16::from_le_bytes(src[2..4].try_into().unwrap()),
            model: u64::from_le_bytes(src[4..12].try_into().unwrap()),
            pos: [f32_at(12), f32_at(16), f32_at(20)],
            heading: f32_at(24),
            vel: [f32_at(28), f32_at(32), f32_at(36)],
            weapon: u32::from_le_bytes(src[40..44].try_into().unwrap()),
        }
    }
}

pub fn encode_entity_batch(seq: u32, items: &[EntitySnap]) -> Vec<u8> {
    let count = items.len().min(MAX_BATCH_ENTITIES);
    let mut out = vec![0u8; 10 + count * ENTITY_SNAP_LEN];
    out[0..4].copy_from_slice(&MAGIC_ENTITIES);
    out[4..8].copy_from_slice(&seq.to_le_bytes());
    out[8] = count as u8;
    out[9] = 0;
    for (i, item) in items.iter().take(count).enumerate() {
        let off = 10 + i * ENTITY_SNAP_LEN;
        item.write_into(&mut out[off..off + ENTITY_SNAP_LEN]);
    }
    out
}

pub fn decode_entity_batch(data: &[u8]) -> Option<(u32, Vec<EntitySnap>)> {
    if data.len() < 10 || data[0..4] != MAGIC_ENTITIES {
        return None;
    }
    let seq = u32::from_le_bytes(data[4..8].try_into().unwrap());
    let count = (data[8] as usize).min(MAX_BATCH_ENTITIES);
    if data.len() < 10 + count * ENTITY_SNAP_LEN {
        return None;
    }
    let mut items = Vec::with_capacity(count);
    for i in 0..count {
        let off = 10 + i * ENTITY_SNAP_LEN;
        items.push(EntitySnap::read_from(&data[off..off + ENTITY_SNAP_LEN]));
    }
    Some((seq, items))
}

/// Immediate `VCPE` events (shots, TrapHealth damage, crime/wanted, revive, Jason<->Lucia swap, slowmo).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum CoopEvent {
    Shot {
        sender_slot: u8,
        weapon: u32,
        damage: u16,
        origin: [f32; 3],
        target: [f32; 3],
    },
    EntityHit {
        sender_slot: u8,
        model: u64,
        pos: [f32; 3],
        damage: i32,
        lethal: bool,
    },
    CrimeReport {
        sender_slot: u8,
        min_wanted: u8,
        pos: [f32; 3],
    },
    Revive {
        sender_slot: u8,
        target_slot: u8,
    },
    SwapProtagReq {
        sender_slot: u8,
        want_protag: u8,
    },
    SwapProtagAck {
        sender_slot: u8,
        accepted: bool,
        new_host_protag: u8,
    },
    SlowMoRule {
        shared: bool,
        target_scale: f32,
    },
    Explosion {
        sender_slot: u8,
        tag: i32,
        pos: [f32; 3],
    },
    HeistState {
        kind: u8,
        phase: u8,
        remaining: u8,
        stars: u8,
        target_pos: [f32; 3],
    },
    Speech {
        sender_slot: u8,
        category: u8,
        pos: [f32; 3],
    },
    ObjectDrop {
        sender_slot: u8,
        drop_id: u32,
        model_hash64: u64,
        item_hash: u32,
        cash_value: u32,
        pos: [f32; 3],
        heading: f32,
    },
    ObjectMove {
        sender_slot: u8,
        drop_id: u32,
        pos: [f32; 3],
        heading: f32,
    },
    ObjectPickup {
        sender_slot: u8,
        drop_id: u32,
    },
    /// Radio of the sender car: station (`0xFF` = off), track id and position on it.
    Radio {
        sender_slot: u8,
        station: u8,
        track: u32,
        time: f32,
    },
}

impl CoopEvent {
    pub fn encode(&self) -> Vec<u8> {
        let mut b = Vec::with_capacity(48);
        b.extend_from_slice(&MAGIC_EVENT);
        match *self {
            Self::Shot {
                sender_slot,
                weapon,
                damage,
                origin,
                target,
            } => {
                b.push(1);
                b.push(sender_slot);
                b.extend_from_slice(&damage.to_le_bytes());
                b.extend_from_slice(&weapon.to_le_bytes());
                for v in origin {
                    b.extend_from_slice(&v.to_le_bytes());
                }
                for v in target {
                    b.extend_from_slice(&v.to_le_bytes());
                }
            }
            Self::EntityHit {
                sender_slot,
                model,
                pos,
                damage,
                lethal,
            } => {
                b.push(2);
                b.push(sender_slot);
                b.push(u8::from(lethal));
                b.push(0);
                b.extend_from_slice(&model.to_le_bytes());
                for v in pos {
                    b.extend_from_slice(&v.to_le_bytes());
                }
                b.extend_from_slice(&damage.to_le_bytes());
            }
            Self::CrimeReport {
                sender_slot,
                min_wanted,
                pos,
            } => {
                b.push(3);
                b.push(sender_slot);
                b.push(min_wanted);
                b.push(0);
                for v in pos {
                    b.extend_from_slice(&v.to_le_bytes());
                }
            }
            Self::Revive {
                sender_slot,
                target_slot,
            } => {
                b.push(4);
                b.push(sender_slot);
                b.push(target_slot);
                b.push(0);
            }
            Self::SwapProtagReq {
                sender_slot,
                want_protag,
            } => {
                b.push(5);
                b.push(sender_slot);
                b.push(want_protag);
                b.push(0);
            }
            Self::SwapProtagAck {
                sender_slot,
                accepted,
                new_host_protag,
            } => {
                b.push(6);
                b.push(sender_slot);
                b.push(u8::from(accepted));
                b.push(new_host_protag);
            }
            Self::SlowMoRule {
                shared,
                target_scale,
            } => {
                b.push(7);
                b.push(u8::from(shared));
                b.extend_from_slice(&0u16.to_le_bytes());
                b.extend_from_slice(&target_scale.to_le_bytes());
            }
            Self::Explosion {
                sender_slot,
                tag,
                pos,
            } => {
                b.push(8);
                b.push(sender_slot);
                b.extend_from_slice(&0u16.to_le_bytes());
                b.extend_from_slice(&tag.to_le_bytes());
                for v in pos {
                    b.extend_from_slice(&v.to_le_bytes());
                }
            }
            Self::HeistState {
                kind,
                phase,
                remaining,
                stars,
                target_pos,
            } => {
                b.push(9);
                b.push(kind);
                b.push(phase);
                b.push(remaining);
                b.push(stars);
                b.extend_from_slice(&[0u8; 3]);
                for v in target_pos {
                    b.extend_from_slice(&v.to_le_bytes());
                }
            }
            Self::Speech {
                sender_slot,
                category,
                pos,
            } => {
                b.push(10);
                b.push(sender_slot);
                b.push(category);
                b.push(0);
                for v in pos {
                    b.extend_from_slice(&v.to_le_bytes());
                }
            }
            Self::ObjectDrop {
                sender_slot,
                drop_id,
                model_hash64,
                item_hash,
                cash_value,
                pos,
                heading,
            } => {
                b.push(11);
                b.push(sender_slot);
                b.extend_from_slice(&0u16.to_le_bytes());
                b.extend_from_slice(&drop_id.to_le_bytes());
                b.extend_from_slice(&model_hash64.to_le_bytes());
                b.extend_from_slice(&item_hash.to_le_bytes());
                b.extend_from_slice(&cash_value.to_le_bytes());
                for v in pos {
                    b.extend_from_slice(&v.to_le_bytes());
                }
                b.extend_from_slice(&heading.to_le_bytes());
            }
            Self::ObjectMove {
                sender_slot,
                drop_id,
                pos,
                heading,
            } => {
                b.push(12);
                b.push(sender_slot);
                b.extend_from_slice(&0u16.to_le_bytes());
                b.extend_from_slice(&drop_id.to_le_bytes());
                for v in pos {
                    b.extend_from_slice(&v.to_le_bytes());
                }
                b.extend_from_slice(&heading.to_le_bytes());
            }
            Self::ObjectPickup {
                sender_slot,
                drop_id,
            } => {
                b.push(13);
                b.push(sender_slot);
                b.extend_from_slice(&0u16.to_le_bytes());
                b.extend_from_slice(&drop_id.to_le_bytes());
            }
            Self::Radio {
                sender_slot,
                station,
                track,
                time,
            } => {
                b.push(14);
                b.push(sender_slot);
                b.push(station);
                b.push(0);
                b.extend_from_slice(&track.to_le_bytes());
                b.extend_from_slice(&time.to_le_bytes());
            }
        }
        b
    }

    pub fn decode(b: &[u8]) -> Option<Self> {
        if b.len() < 8 || b[0..4] != MAGIC_EVENT {
            return None;
        }
        let f32_at = |o: usize| f32::from_le_bytes(b[o..o + 4].try_into().unwrap());
        match b[4] {
            1 if b.len() >= 36 => Some(Self::Shot {
                sender_slot: b[5],
                damage: u16::from_le_bytes(b[6..8].try_into().unwrap()),
                weapon: u32::from_le_bytes(b[8..12].try_into().unwrap()),
                origin: [f32_at(12), f32_at(16), f32_at(20)],
                target: [f32_at(24), f32_at(28), f32_at(32)],
            }),
            2 if b.len() >= 32 => Some(Self::EntityHit {
                sender_slot: b[5],
                lethal: b[6] != 0,
                model: u64::from_le_bytes(b[8..16].try_into().unwrap()),
                pos: [f32_at(16), f32_at(20), f32_at(24)],
                damage: i32::from_le_bytes(b[28..32].try_into().unwrap()),
            }),
            3 if b.len() >= 20 => Some(Self::CrimeReport {
                sender_slot: b[5],
                min_wanted: b[6],
                pos: [f32_at(8), f32_at(12), f32_at(16)],
            }),
            4 => Some(Self::Revive {
                sender_slot: b[5],
                target_slot: b[6],
            }),
            5 => Some(Self::SwapProtagReq {
                sender_slot: b[5],
                want_protag: b[6],
            }),
            6 => Some(Self::SwapProtagAck {
                sender_slot: b[5],
                accepted: b[6] != 0,
                new_host_protag: b[7],
            }),
            7 if b.len() >= 12 => Some(Self::SlowMoRule {
                shared: b[5] != 0,
                target_scale: f32_at(8),
            }),
            8 if b.len() >= 24 => Some(Self::Explosion {
                sender_slot: b[5],
                tag: i32::from_le_bytes(b[8..12].try_into().unwrap()),
                pos: [f32_at(12), f32_at(16), f32_at(20)],
            }),
            9 if b.len() >= 24 => Some(Self::HeistState {
                kind: b[5],
                phase: b[6],
                remaining: b[7],
                stars: b[8],
                target_pos: [f32_at(12), f32_at(16), f32_at(20)],
            }),
            10 if b.len() >= 20 => Some(Self::Speech {
                sender_slot: b[5],
                category: b[6],
                pos: [f32_at(8), f32_at(12), f32_at(16)],
            }),
            11 if b.len() >= 44 => Some(Self::ObjectDrop {
                sender_slot: b[5],
                drop_id: u32::from_le_bytes(b[8..12].try_into().unwrap()),
                model_hash64: u64::from_le_bytes(b[12..20].try_into().unwrap()),
                item_hash: u32::from_le_bytes(b[20..24].try_into().unwrap()),
                cash_value: u32::from_le_bytes(b[24..28].try_into().unwrap()),
                pos: [f32_at(28), f32_at(32), f32_at(36)],
                heading: f32_at(40),
            }),
            12 if b.len() >= 28 => Some(Self::ObjectMove {
                sender_slot: b[5],
                drop_id: u32::from_le_bytes(b[8..12].try_into().unwrap()),
                pos: [f32_at(12), f32_at(16), f32_at(20)],
                heading: f32_at(24),
            }),
            13 if b.len() >= 12 => Some(Self::ObjectPickup {
                sender_slot: b[5],
                drop_id: u32::from_le_bytes(b[8..12].try_into().unwrap()),
            }),
            14 if b.len() >= 16 => Some(Self::Radio {
                sender_slot: b[5],
                station: b[6],
                track: u32::from_le_bytes(b[8..12].try_into().unwrap()),
                time: f32_at(12),
            }),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_player_state() {
        let st = PlayerState {
            slot: 1,
            protag: Protag::Lucia as u8,
            wanted: 3,
            gait: 2,
            seq: 42,
            flags: pflags::IN_VEHICLE | pflags::SIREN_ON,
            hp: 185,
            max_hp: 200,
            clock_hour: 22,
            clock_min: 15,
            pos: [120.5, -450.25, 18.0],
            vel: [12.0, -3.5, 0.1],
            heading: 1.57,
            weapon_hash: 0x1B06D571,
            outfit_hash: 0x2f6863dd,
            weather_hash: 0x11223344,
            time_scale: 1.0,
            veh_model: 0xdeadbeefcafebabe,
            veh_pos: [121.0, -450.0, 18.0],
            veh_heading: 1.55,
            aim_target: [155.0, -420.0, 19.5],
            veh_seat: 1,
            riding_slot: 0,
            weather_mix: 128,
            clock_sec: 45,
            weather_hash2: 0x55667788,
        };
        let bytes = st.encode();
        assert_eq!(bytes.len(), PLAYER_STATE_LEN);
        assert_eq!(PlayerState::decode(&bytes), Some(st));

        // Backward compatibility: v1.3.1 packets had b[100..108] = 0
        let mut legacy = bytes;
        legacy[100..108].fill(0);
        let dec = PlayerState::decode(&legacy).unwrap();
        assert_eq!(dec.veh_seat, SEAT_DRIVER);
        assert_eq!(dec.riding_slot, NO_RIDING_SLOT);
    }

    #[test]
    fn batch_24_entities_fits_under_mtu() {
        let items: Vec<EntitySnap> = (0..MAX_BATCH_ENTITIES)
            .map(|i| EntitySnap {
                kind: if i % 2 == 0 {
                    ekind::COP_PED
                } else {
                    ekind::COP_VEHICLE
                },
                flags: eflags::SIREN | eflags::IN_COMBAT,
                hp: 150,
                model: 0x1000 + i as u64,
                pos: [i as f32 * 5.0, 10.0, 2.0],
                heading: 0.5,
                vel: [1.0, 2.0, 0.0],
                weapon: 0x5595784f,
            })
            .collect();
        let pkt = encode_entity_batch(77, &items);
        assert!(pkt.len() <= MAX_UDP_PACKET, "len={}", pkt.len());
        let (seq, dec) = decode_entity_batch(&pkt).unwrap();
        assert_eq!(seq, 77);
        assert_eq!(dec, items);
    }

    #[test]
    fn roundtrip_events() {
        let evs = [
            CoopEvent::Shot {
                sender_slot: 1,
                weapon: 0x1234,
                damage: 24,
                origin: [1.0, 2.0, 3.0],
                target: [10.0, 20.0, 3.0],
            },
            CoopEvent::EntityHit {
                sender_slot: 1,
                model: 0xaabbccdd11223344,
                pos: [5.0, 6.0, 7.0],
                damage: 55,
                lethal: true,
            },
            CoopEvent::CrimeReport {
                sender_slot: 1,
                min_wanted: 3,
                pos: [100.0, 200.0, 30.0],
            },
            CoopEvent::Revive {
                sender_slot: 0,
                target_slot: 1,
            },
            CoopEvent::SwapProtagReq {
                sender_slot: 0,
                want_protag: 1,
            },
            CoopEvent::SwapProtagAck {
                sender_slot: 1,
                accepted: true,
                new_host_protag: 1,
            },
            CoopEvent::SlowMoRule {
                shared: false,
                target_scale: 1.0,
            },
            CoopEvent::Explosion {
                sender_slot: 0,
                tag: 2,
                pos: [10.0, 20.0, 5.0],
            },
            CoopEvent::HeistState {
                kind: 1,
                phase: 2,
                remaining: 3,
                stars: 4,
                target_pos: [500.0, -200.0, 12.0],
            },
            CoopEvent::Speech {
                sender_slot: 0,
                category: speech_cat::INSULT,
                pos: [12.0, -34.0, 5.0],
            },
            CoopEvent::ObjectDrop {
                sender_slot: 0,
                drop_id: 99,
                model_hash64: 0x1122_3344_5566_7788,
                item_hash: 0x0c46_4432,
                cash_value: 5000,
                pos: [10.0, 20.0, 3.0],
                heading: 0.75,
            },
            CoopEvent::ObjectMove {
                sender_slot: 0,
                drop_id: 99,
                pos: [10.5, 20.2, 2.9],
                heading: 0.80,
            },
            CoopEvent::ObjectPickup {
                sender_slot: 1,
                drop_id: 99,
            },
            CoopEvent::Radio {
                sender_slot: 0,
                station: 7,
                track: 0x1234_5678,
                time: 93.5,
            },
        ];
        for ev in evs {
            let raw = ev.encode();
            assert_eq!(CoopEvent::decode(&raw), Some(ev));
        }
    }

    #[test]
    fn room_key_is_case_insensitive_and_stable() {
        assert_eq!(room_key_from_code("  Vice6  "), room_key_from_code("vice6"));
        assert_eq!(room_key_hex(room_key_from_code("vice6")).len(), 16);
    }
}
