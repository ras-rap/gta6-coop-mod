//! Continuous per-segment interpolation between the two latest packets (`Glide`)
//! and `carrot(metres)` projection to keep `TASK_GO_STRAIGHT_TO_COORD` walking
//! naturally, with no T-pose and no abrupt stops.

use std::f32::consts::TAU;
use std::time::Instant;

const LEAD: f32 = 0.25;
/// How long the velocity prediction keeps going without a new packet.
const MAX_EXTRAPOLATE: f32 = 0.30;
/// Time to dissolve the error between the shown position and the received one.
const BLEND: f32 = 0.15;
/// Error above this is not smoothed (a real jump / teleport).
const MAX_BLEND_ERR: f32 = 3.0;

#[derive(Debug, Clone, Copy)]
pub struct Glide {
    pub from: [f32; 3],
    pub from_h: f32,
    pub to: [f32; 3],
    pub to_h: f32,
    pub at: Instant,
    pub span: f32,
    pub seen: bool,
    /// Real velocity reported by the sender game (`push_state`).
    pub vel: Option<[f32; 3]>,
    /// Error of the shown position at the packet instant, dissolved over `BLEND`.
    pub offset: [f32; 3],
}

impl Glide {
    pub fn new(pos: [f32; 3], heading: f32, now: Instant) -> Self {
        Self {
            from: pos,
            from_h: heading,
            to: pos,
            to_h: heading,
            at: now,
            span: 0.05,
            seen: false,
            vel: None,
            offset: [0.0; 3],
        }
    }

    pub fn push_packet(&mut self, pos: [f32; 3], heading: f32, now: Instant) {
        if self.seen {
            self.from = self.to;
            self.from_h = self.to_h;
            self.span = now.duration_since(self.at).as_secs_f32().clamp(0.01, 0.5);
        }
        self.to = pos;
        self.to_h = heading;
        self.at = now;
        self.seen = true;
    }

    /// Packet with the real velocity: velocity prediction (*dead reckoning*) and the error
    /// of the position already on screen dissolved over `BLEND`, with no step.
    pub fn push_state(&mut self, pos: [f32; 3], heading: f32, vel: [f32; 3], now: Instant) {
        let shown = self.seen.then(|| self.sample(now).0);
        self.push_packet(pos, heading, now);
        let ok = vel.iter().all(|v| v.is_finite() && v.abs() < 120.0);
        self.vel = ok.then_some(vel);
        self.offset = match shown {
            Some(p) if self.vel.is_some() => {
                let o = [p[0] - pos[0], p[1] - pos[1], p[2] - pos[2]];
                if (o[0] * o[0] + o[1] * o[1] + o[2] * o[2]).sqrt() < MAX_BLEND_ERR {
                    o
                } else {
                    [0.0; 3]
                }
            }
            _ => [0.0; 3],
        };
    }

    pub fn sample(&self, now: Instant) -> ([f32; 3], f32) {
        if !self.seen {
            return (self.to, self.to_h);
        }
        if let Some(v) = self.vel {
            let age = now.duration_since(self.at).as_secs_f32().max(0.0);
            let ex = age.min(MAX_EXTRAPOLATE);
            let k = (1.0 - age / BLEND).max(0.0);
            let p = [
                self.to[0] + v[0] * ex + self.offset[0] * k,
                self.to[1] + v[1] * ex + self.offset[1] * k,
                self.to[2] + v[2] * ex + self.offset[2] * k,
            ];
            let t = (age / BLEND).min(1.0);
            let h = (self.from_h + shortest_angle(self.to_h - self.from_h) * t).rem_euclid(TAU);
            return (p, h);
        }
        let age = now.duration_since(self.at).as_secs_f32().max(0.0);
        let t = (age / self.span.max(0.01)).min(1.0 + LEAD);
        let p = [
            self.from[0] + (self.to[0] - self.from[0]) * t,
            self.from[1] + (self.to[1] - self.from[1]) * t,
            self.from[2] + (self.to[2] - self.from[2]) * t,
        ];
        let mut h = self.from_h + shortest_angle(self.to_h - self.from_h) * t;
        h = h.rem_euclid(TAU);
        (p, h)
    }

    pub fn velocity(&self) -> [f32; 3] {
        if let Some(v) = self.vel {
            return v;
        }
        let s = self.span.max(0.01);
        [
            (self.to[0] - self.from[0]) / s,
            (self.to[1] - self.from[1]) / s,
            (self.to[2] - self.from[2]) / s,
        ]
    }

    pub fn speed(&self) -> f32 {
        let v = self.velocity();
        (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt()
    }

    /// Projects a target `metres` (e.g. 30 m) ahead along the horizontal direction of travel,
    /// preventing `TASK_GO_STRAIGHT_TO_COORD` from completing and stopping the walking animation.
    pub fn carrot(&self, metres: f32) -> Option<[f32; 3]> {
        let (dx, dy) = match self.vel {
            Some(v) => (v[0], v[1]),
            None => (self.to[0] - self.from[0], self.to[1] - self.from[1]),
        };
        let len = (dx * dx + dy * dy).sqrt();
        if len < 1e-3 {
            return None;
        }
        Some([
            self.to[0] + (dx / len) * metres,
            self.to[1] + (dy / len) * metres,
            self.to[2],
        ])
    }
}

fn shortest_angle(diff: f32) -> f32 {
    let mut d = (diff + std::f32::consts::PI).rem_euclid(TAU) - std::f32::consts::PI;
    if d < -std::f32::consts::PI {
        d += TAU;
    }
    d
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn glide_interpolates_and_projects_carrot() {
        let t0 = Instant::now();
        let mut g = Glide::new([0.0, 0.0, 10.0], 0.0, t0);
        g.push_packet([0.0, 0.0, 10.0], 0.0, t0);
        let t1 = t0 + Duration::from_millis(100);
        g.push_packet([1.0, 0.0, 10.0], 0.2, t1);
        let (mid, _) = g.sample(t1 + Duration::from_millis(50));
        assert!((mid[0] - 0.5).abs() < 0.05);
        let c = g.carrot(30.0).unwrap();
        assert!((c[0] - 31.0).abs() < 0.01);
        assert!((g.speed() - 10.0).abs() < 0.1);
    }

    #[test]
    fn dead_reckoning_preve_e_dissolve_o_erro() {
        let t0 = Instant::now();
        let mut g = Glide::new([0.0; 3], 0.0, t0);
        g.push_state([0.0; 3], 0.0, [5.0, 0.0, 0.0], t0);
        // 100 ms later with no packet: predicted 0.5 m ahead.
        let (p, _) = g.sample(t0 + Duration::from_millis(100));
        assert!((p[0] - 0.5).abs() < 0.01);
        // Packet arrives 0.2 m behind what is shown: the screen does not jump, it dissolves over 150 ms.
        let t1 = t0 + Duration::from_millis(100);
        g.push_state([0.3, 0.0, 0.0], 0.0, [5.0, 0.0, 0.0], t1);
        let (p, _) = g.sample(t1);
        assert!((p[0] - 0.5).abs() < 0.01);
        let (p, _) = g.sample(t1 + Duration::from_millis(200));
        assert!((p[0] - (0.3 + 1.0)).abs() < 0.01);
        // Stopped beyond the limit: it does not run off to infinity.
        let (p, _) = g.sample(t1 + Duration::from_secs(5));
        assert!((p[0] - (0.3 + 1.5)).abs() < 0.01);
    }
}
