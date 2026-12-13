//! Configuracao do Co-op (`coopStuff\coop.ini` + `coopStuff\coop_join.json`) e logger simples.

use coop_proto::Protag;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct CoopConfig {
    pub enabled: bool,
    pub relay_addr: String,
    pub room_code: String,
    pub player_name: String,
    pub public_room_name: String,
    pub force_role: RolePref,
    pub target_protag: Option<Protag>,
    pub anti_slowmo: bool,
    pub shared_slowmo: bool,
    pub sync_npcs: bool,
    pub max_npcs: usize,
    pub npc_radius: f32,
    pub suppress_client_population: bool,
    pub revive_enabled: bool,
    pub block_solo_protag_swap: bool,
    pub stuff_dir: PathBuf,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RolePref {
    Auto,
    Host,
    Client,
}

impl CoopConfig {
    pub fn load(stuff_dir: &Path) -> Self {
        let mut cfg = Self {
            enabled: true,
            relay_addr: "72.60.255.96:7777".to_string(),
            room_code: "vice6".to_string(),
            player_name: "Player".to_string(),
            public_room_name: "GTA6 Co-op Room".to_string(),
            force_role: RolePref::Auto,
            target_protag: None,
            anti_slowmo: true,
            shared_slowmo: false,
            sync_npcs: true,
            max_npcs: 24,
            npc_radius: 80.0,
            suppress_client_population: true,
            revive_enabled: true,
            block_solo_protag_swap: true,
            stuff_dir: stuff_dir.to_path_buf(),
        };

        // 1. Ler coop.ini (se existir; cria padrao se nao existir)
        let ini_path = stuff_dir.join("coop.ini");
        if let Ok(raw) = fs::read_to_string(&ini_path) {
            for line in raw.lines() {
                let clean = line.split(['#', ';']).next().unwrap_or("").trim();
                let Some((k, v)) = clean.split_once('=') else { continue };
                let k = k.trim().to_ascii_lowercase();
                let v = v.trim();
                match k.as_str() {
                    "enabled" => cfg.enabled = v != "0" && !v.eq_ignore_ascii_case("false"),
                    "relay" | "peer" => if !v.is_empty() { cfg.relay_addr = v.to_string(); },
                    "room" | "room_code" => if !v.is_empty() { cfg.room_code = v.to_string(); },
                    "name" | "player_name" => if !v.is_empty() { cfg.player_name = v.to_string(); },
                    "public_room_name" => cfg.public_room_name = v.to_string(),
                    "anti_slowmo" => cfg.anti_slowmo = v != "0",
                    "shared_slowmo" => cfg.shared_slowmo = v == "1",
                    "sync_npcs" => cfg.sync_npcs = v != "0",
                    "max_npcs" => if let Ok(n) = v.parse::<usize>() { cfg.max_npcs = n.clamp(4, 24); },
                    "npc_radius" => if let Ok(r) = v.parse::<f32>() { cfg.npc_radius = r.clamp(25.0, 120.0); },
                    "suppress_client_population" => cfg.suppress_client_population = v != "0",
                    "revive" => cfg.revive_enabled = v != "0",
                    "block_solo_protag_swap" => cfg.block_solo_protag_swap = v != "0",
                    _ => {}
                }
            }
        } else {
            let _ = fs::create_dir_all(stuff_dir);
            let default_ini = concat!(
                "# GTA VI Co-op Mod configuration (1.0.2.1)\n",
                "enabled=1\n",
                "relay=72.60.255.96:7777\n",
                "room=vice6\n",
                "name=Player\n",
                "public_room_name=GTA6 Co-op Room\n",
                "anti_slowmo=1\n",
                "shared_slowmo=0\n",
                "sync_npcs=1\n",
                "max_npcs=24\n",
                "npc_radius=80\n",
                "suppress_client_population=1\n",
                "revive=1\n",
                "block_solo_protag_swap=1\n",
            );
            let _ = fs::write(&ini_path, default_ini);
        }

        // 2. Ler coop_join.json (gerado por Hospedar-Coop.ps1 ou Entrar-Coop.ps1)
        let join_path = stuff_dir.join("coop_join.json");
        if let Ok(raw) = fs::read_to_string(&join_path) {
            if let Some(v) = extract_json_str(&raw, "relay") {
                cfg.relay_addr = v;
            }
            if let Some(v) = extract_json_str(&raw, "room") {
                cfg.room_code = v;
            }
            if let Some(v) = extract_json_str(&raw, "name") {
                cfg.player_name = v;
            }
            if let Some(v) = extract_json_str(&raw, "public_room_name") {
                cfg.public_room_name = v;
            }
            if let Some(v) = extract_json_str(&raw, "role") {
                cfg.force_role = match v.to_ascii_lowercase().as_str() {
                    "host" => RolePref::Host,
                    "client" => RolePref::Client,
                    _ => RolePref::Auto,
                };
            }
            if let Some(v) = extract_json_str(&raw, "target_protag") {
                cfg.target_protag = match v.to_ascii_lowercase().as_str() {
                    "jason" => Some(Protag::Jason),
                    "lucia" => Some(Protag::Lucia),
                    _ => None,
                };
            }
            cfg.enabled = true;
        }

        cfg
    }
}

fn extract_json_str(raw: &str, key: &str) -> Option<String> {
    let pat = format!("\"{key}\"");
    let pos = raw.find(&pat)?;
    let rest = &raw[pos + pat.len()..];
    let colon = rest.find(':')?;
    let after = rest[colon + 1..].trim_start();
    let q1 = after.find('"')?;
    let val_rest = &after[q1 + 1..];
    let q2 = val_rest.find('"')?;
    let val = val_rest[..q2].trim();
    (!val.is_empty()).then(|| val.to_string())
}

pub fn log_core(stuff_dir: &Path, msg: &str) {
    let _ = fs::create_dir_all(stuff_dir);
    if let Ok(mut f) = OpenOptions::new()
        .create(true)
        .append(true)
        .open(stuff_dir.join("coop_core.log"))
    {
        let _ = writeln!(f, "[coop-core] {msg}");
    }
}
