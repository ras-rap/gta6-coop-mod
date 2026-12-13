//! Co-op heists module in Free Roam (synced Host -> Clients through `CoopEvent::HeistState`).
//!
//! 3 ready modes:
//!   1. Lightning Heist (3★): neutralize 4 guards -> escape the police together
//!   2. Extreme Escape (4★ SWAT): survive and shake off 4 stars as a duo
//!   3. Duo Escape (500m Extraction): escape with 3★ to the extraction point

use crate::engine::{GameEngine, LocalSnapshot, dist_sq};
use coop_proto::CoopEvent;
use std::time::Instant;

#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeistKind {
    None = 0,
    QuickRobbery = 1,
    SwatPursuit = 2,
    DuoExtraction = 3,
}

impl HeistKind {
    pub fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::QuickRobbery,
            2 => Self::SwatPursuit,
            3 => Self::DuoExtraction,
            _ => Self::None,
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::None => "",
            Self::QuickRobbery => "LIGHTNING HEIST (3★)",
            Self::SwatPursuit => "EXTREME SWAT ESCAPE (4★)",
            Self::DuoExtraction => "DUO EXTRACTION (3★)",
        }
    }
}

#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeistPhase {
    Idle = 0,
    EliminateGuards = 1,
    EscapePolice = 2,
    ReachExtraction = 3,
    Completed = 4,
}

impl HeistPhase {
    pub fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::EliminateGuards,
            2 => Self::EscapePolice,
            3 => Self::ReachExtraction,
            4 => Self::Completed,
            _ => Self::Idle,
        }
    }
}

pub struct HeistManager {
    pub kind: HeistKind,
    pub phase: HeistPhase,
    pub target_pos: [f32; 3],
    pub stars: u8,
    pub remaining: u8,
    guards: Vec<usize>,
    started_at: Option<Instant>,
    completed_at: Option<Instant>,
}

impl Default for HeistManager {
    fn default() -> Self {
        Self {
            kind: HeistKind::None,
            phase: HeistPhase::Idle,
            target_pos: [0.0; 3],
            stars: 0,
            remaining: 0,
            guards: Vec::new(),
            started_at: None,
            completed_at: None,
        }
    }
}

impl HeistManager {
    pub fn is_active(&self) -> bool {
        self.kind != HeistKind::None && self.phase != HeistPhase::Idle
    }

    pub fn hud_banner(&self, player_pos: [f32; 3]) -> Option<String> {
        if !self.is_active() {
            return None;
        }
        let desc = match self.phase {
            HeistPhase::Idle => return None,
            HeistPhase::EliminateGuards => format!("Neutralize the guards ({} remaining)", self.remaining),
            HeistPhase::EscapePolice => format!("Shake the cops together ({}★)!", self.stars),
            HeistPhase::ReachExtraction => {
                let d = dist_sq(player_pos, self.target_pos).sqrt();
                format!("Go to the extraction point ({d:.0} m)!")
            }
            HeistPhase::Completed => "COMPLETED SUCCESSFULLY! Congrats, duo!".to_string(),
        };
        Some(format!("{}: {desc}", self.kind.title()))
    }

    pub fn start_host(&mut self, kind: HeistKind, engine: &mut GameEngine, local: &LocalSnapshot) -> CoopEvent {
        self.cancel(engine);
        self.kind = kind;
        self.started_at = Some(Instant::now());
        self.completed_at = None;

        let (s, c) = local.heading.sin_cos();
        let fwd = [-s, c];

        match kind {
            HeistKind::QuickRobbery => {
                self.phase = HeistPhase::EliminateGuards;
                self.stars = 3;
                self.target_pos = [
                    local.pos[0] + fwd[0] * 24.0,
                    local.pos[1] + fwd[1] * 24.0,
                    local.pos[2],
                ];
                // Spawns up to 4 guards using the loaded model available
                let local_m = engine.entity_model_hash64(local.ped_ptr);
                if let Some(mid) = engine.ensure_model_loaded(local_m) {
                    for i in 0..4 {
                        let off_x = (i as f32 - 1.5) * 2.5;
                        let gpos = [
                            self.target_pos[0] + off_x,
                            self.target_pos[1],
                            self.target_pos[2],
                        ];
                        if let Some(ped) = engine.spawn_ped_direct(mid, gpos, local.heading + std::f32::consts::PI, false) {
                            engine.set_damage_proof(ped, false);
                            engine.set_ped_health(ped, 120.0);
                            let _ = engine.issue_task_combat_ped(ped, local.ped_ptr);
                            self.guards.push(ped);
                        }
                    }
                }
                self.remaining = self.guards.len() as u8;
                if self.remaining == 0 {
                    // Direct fallback to the escape if the pool is full
                    self.phase = HeistPhase::EscapePolice;
                    engine.set_wanted_level(local.ped_ptr, 3);
                }
            }
            HeistKind::SwatPursuit => {
                self.phase = HeistPhase::EscapePolice;
                self.stars = 4;
                self.remaining = 0;
                self.target_pos = local.pos;
                engine.set_wanted_level(local.ped_ptr, 4);
            }
            HeistKind::DuoExtraction => {
                self.phase = HeistPhase::ReachExtraction;
                self.stars = 3;
                self.remaining = 0;
                self.target_pos = [
                    local.pos[0] + fwd[0] * 500.0,
                    local.pos[1] + fwd[1] * 500.0,
                    local.pos[2],
                ];
                engine.set_wanted_level(local.ped_ptr, 3);
            }
            HeistKind::None => {
                self.phase = HeistPhase::Idle;
            }
        }

        self.to_event()
    }

    pub fn apply_remote_event(&mut self, ev: CoopEvent) {
        if let CoopEvent::HeistState {
            kind,
            phase,
            remaining,
            stars,
            target_pos,
        } = ev
        {
            self.kind = HeistKind::from_u8(kind);
            self.phase = HeistPhase::from_u8(phase);
            self.remaining = remaining;
            self.stars = stars;
            self.target_pos = target_pos;
            if self.phase == HeistPhase::Completed {
                self.completed_at = Some(Instant::now());
            }
        }
    }

    /// Updates the heist state on the Host and returns `Some(CoopEvent)` when something changes.
    pub fn tick_host(&mut self, engine: &GameEngine, local: &LocalSnapshot) -> Option<CoopEvent> {
        if !self.is_active() {
            return None;
        }
        if self.phase == HeistPhase::Completed {
            if self
                .completed_at
                .is_some_and(|t| t.elapsed().as_secs() >= 8)
            {
                self.kind = HeistKind::None;
                self.phase = HeistPhase::Idle;
                return Some(self.to_event());
            }
            return None;
        }

        match self.phase {
            HeistPhase::EliminateGuards => {
                let mut alive = 0u8;
                for &g in &self.guards {
                    if engine.is_ped_live(g) {
                        let (hp, _) = engine.ped_health(g);
                        if hp > 0.5 {
                            alive += 1;
                        }
                    }
                }
                if alive != self.remaining {
                    self.remaining = alive;
                    if alive == 0 {
                        self.phase = HeistPhase::EscapePolice;
                        engine.set_wanted_level(local.ped_ptr, self.stars.max(3));
                    }
                    return Some(self.to_event());
                }
            }
            HeistPhase::EscapePolice => {
                // Waits at least 6s after enabling stars before checking for a complete escape
                let elapsed = self.started_at.map(|t| t.elapsed().as_secs()).unwrap_or(0);
                if elapsed >= 6 && local.wanted == 0 {
                    self.phase = HeistPhase::Completed;
                    self.completed_at = Some(Instant::now());
                    return Some(self.to_event());
                }
            }
            HeistPhase::ReachExtraction if dist_sq(local.pos, self.target_pos) <= 28.0 * 28.0 => {
                engine.set_wanted_level(local.ped_ptr, 0);
                self.phase = HeistPhase::Completed;
                self.completed_at = Some(Instant::now());
                return Some(self.to_event());
            }
            _ => {}
        }
        None
    }

    pub fn cancel(&mut self, engine: &GameEngine) {
        for g in self.guards.drain(..) {
            engine.destroy_ped(g);
        }
        self.kind = HeistKind::None;
        self.phase = HeistPhase::Idle;
        self.remaining = 0;
        self.stars = 0;
        self.started_at = None;
        self.completed_at = None;
    }

    pub fn to_event(&self) -> CoopEvent {
        CoopEvent::HeistState {
            kind: self.kind as u8,
            phase: self.phase as u8,
            remaining: self.remaining,
            stars: self.stars,
            target_pos: self.target_pos,
        }
    }
}
