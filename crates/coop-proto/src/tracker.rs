//! Stable NPC and vehicle matching for the Host without global network IDs.
//!
//! Runs only on new packets (`fresh_packet`), matching each entity by
//! `(kind, model)` inside `MATCH_RANGE` (14 m) and removing it after `MISSES` (3)
//! consecutive absent packets.

use crate::EntitySnap;

pub const MATCH_RANGE: f32 = 14.0;
pub const MISSES_TO_DESPAWN: u8 = 3;

#[derive(Debug, Clone, Copy)]
pub struct TrackedSlot {
    pub snap: EntitySnap,
    pub missed: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlotChange {
    Born(usize),
    Moved(usize),
    Died(usize),
}

#[derive(Debug, Default)]
pub struct EntityTracker {
    slots: Vec<Option<TrackedSlot>>,
}

impl EntityTracker {
    pub fn slot(&self, idx: usize) -> Option<&TrackedSlot> {
        self.slots.get(idx).and_then(|s| s.as_ref())
    }

    pub fn step(&mut self, incoming: &[EntitySnap]) -> Vec<SlotChange> {
        let mut changes = Vec::with_capacity(incoming.len() + 4);
        let mut claimed = vec![false; self.slots.len()];
        let max_sq = MATCH_RANGE * MATCH_RANGE;

        for want in incoming {
            let mut best: Option<(usize, f32)> = None;
            for (i, slot_opt) in self.slots.iter().enumerate() {
                if i < claimed.len() && claimed[i] {
                    continue;
                }
                let Some(slot) = slot_opt else { continue };
                if slot.snap.kind != want.kind || slot.snap.model != want.model {
                    continue;
                }
                let d2 = dist_sq(slot.snap.pos, want.pos);
                if d2 <= max_sq && best.is_none_or(|(_, bd)| d2 < bd) {
                    best = Some((i, d2));
                }
            }

            if let Some((idx, _)) = best {
                claimed[idx] = true;
                if let Some(slot) = &mut self.slots[idx] {
                    slot.snap = *want;
                    slot.missed = 0;
                }
                changes.push(SlotChange::Moved(idx));
            } else {
                let idx = self.alloc_slot();
                if idx >= claimed.len() {
                    claimed.resize(idx + 1, false);
                }
                claimed[idx] = true;
                self.slots[idx] = Some(TrackedSlot {
                    snap: *want,
                    missed: 0,
                });
                changes.push(SlotChange::Born(idx));
            }
        }

        for i in 0..self.slots.len() {
            if claimed.get(i).copied().unwrap_or(false) {
                continue;
            }
            if let Some(slot) = &mut self.slots[i] {
                slot.missed = slot.missed.saturating_add(1);
                if slot.missed >= MISSES_TO_DESPAWN {
                    self.slots[i] = None;
                    changes.push(SlotChange::Died(i));
                }
            }
        }

        changes
    }

    pub fn clear(&mut self) -> Vec<SlotChange> {
        let mut died = Vec::new();
        for (i, s) in self.slots.iter_mut().enumerate() {
            if s.take().is_some() {
                died.push(SlotChange::Died(i));
            }
        }
        died
    }

    fn alloc_slot(&mut self) -> usize {
        if let Some(idx) = self.slots.iter().position(|s| s.is_none()) {
            idx
        } else {
            let idx = self.slots.len();
            self.slots.push(None);
            idx
        }
    }
}

fn dist_sq(a: [f32; 3], b: [f32; 3]) -> f32 {
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    let dz = a[2] - b[2];
    dx * dx + dy * dy + dz * dz
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ekind;

    fn ped(model: u64, x: f32) -> EntitySnap {
        EntitySnap {
            kind: ekind::PED,
            flags: 0,
            hp: 100,
            model,
            pos: [x, 0.0, 0.0],
            heading: 0.0,
            vel: [0.0; 3],
            weapon: 0,
        }
    }

    #[test]
    fn tracks_born_moved_and_despawns_after_three_misses() {
        let mut tr = EntityTracker::default();
        assert_eq!(tr.step(&[ped(0x11, 0.0)]), vec![SlotChange::Born(0)]);
        assert_eq!(tr.step(&[ped(0x11, 5.0)]), vec![SlotChange::Moved(0)]);
        assert!(tr.step(&[]).is_empty()); // miss 1
        assert!(tr.step(&[]).is_empty()); // miss 2
        assert_eq!(tr.step(&[]), vec![SlotChange::Died(0)]); // miss 3 -> despawn
    }
}
