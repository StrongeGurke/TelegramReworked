//! Springs. Solved exactly, so they look the same at 60 and 240 Hz, keep their
//! speed when the target moves, and come to a full stop: a resting UI draws nothing.

use std::f32::consts::TAU;

/// How much moves on screen.
#[derive(Clone, Copy, PartialEq, PartialOrd, Debug)]
pub enum Motion {
    Full,
    /// Fades only: nothing slides, grows or bounces.
    Calm,
    Off,
}

/// Speeds, as one full swing per so many seconds.
pub const QUICK: f32 = TAU / 0.22;
pub const SCROLL: f32 = TAU / 0.3;
pub const SMOOTH: f32 = TAU / 0.38;
const LIVELY: f32 = TAU / 0.46;

/// Fast off the mark, then a long soft landing. For things that appear.
pub fn ease_out(t: f32) -> f32 {
    1.0 - (1.0 - t.clamp(0.0, 1.0)).powi(4)
}

#[derive(Clone, Copy, Default, Debug)]
pub struct Spring {
    pub at: f32,
    v: f32,
}

impl Spring {
    pub fn rest(at: f32) -> Self {
        Self { at, v: 0.0 }
    }

    /// Critically damped: the quickest way there without overshoot.
    /// Returns whether it is still moving. `eps` is the distance nobody can see.
    pub fn glide(&mut self, to: f32, dt: f32, speed: f32, eps: f32) -> bool {
        let x = self.at - to;
        let c = self.v + speed * x;
        let e = (-speed * dt).exp();
        self.at = to + (x + c * dt) * e;
        self.v = (self.v - speed * c * dt) * e;
        self.settle(to, speed, eps)
    }

    /// Under-damped: arrives with a hint of overshoot.
    pub fn bounce(&mut self, to: f32, dt: f32, eps: f32) -> bool {
        const SPEED: f32 = LIVELY;
        const DAMPING: f32 = 0.76;
        let x = self.at - to;
        let swing = SPEED * (1.0f32 - DAMPING * DAMPING).sqrt();
        let c = (self.v + DAMPING * SPEED * x) / swing;
        let e = (-DAMPING * SPEED * dt).exp();
        let (s, k) = (swing * dt).sin_cos();
        let next = e * (x * k + c * s);
        self.v = e * swing * (c * k - x * s) - DAMPING * SPEED * next;
        self.at = to + next;
        self.settle(to, SPEED, eps)
    }

    fn settle(&mut self, to: f32, speed: f32, eps: f32) -> bool {
        if (self.at - to).abs() < eps && self.v.abs() < eps * speed {
            *self = Self::rest(to);
        }
        self.at != to
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(hz: f32, secs: f32, f: impl Fn(&mut Spring, f32)) -> Spring {
        let mut s = Spring::default();
        (0..(hz * secs).round() as usize).for_each(|_| f(&mut s, 1.0 / hz));
        s
    }

    #[test]
    fn same_path_at_any_refresh_rate() {
        for t in [0.05, 0.1, 0.2] {
            let glide = |hz| run(hz, t, |s, dt| _ = s.glide(100.0, dt, 24.0, 0.01)).at;
            let bounce = |hz| run(hz, t, |s, dt| _ = s.bounce(100.0, dt, 0.01)).at;
            assert!((glide(60.0) - glide(240.0)).abs() < 0.05);
            assert!((bounce(60.0) - bounce(240.0)).abs() < 0.05);
        }
    }

    #[test]
    fn stops_completely() {
        let (mut a, mut b) = (Spring::default(), Spring::default());
        let frames = (1..).find(|_| !(a.glide(1.0, 1.0 / 144.0, 24.0, 0.002) | b.bounce(1.0, 1.0 / 144.0, 0.002))).unwrap();
        assert!(frames < 144, "{frames}");
        assert_eq!((a.at, b.at), (1.0, 1.0));
    }

    #[test]
    fn glide_never_overshoots_and_bounce_barely() {
        let (mut a, mut b, mut top) = (Spring::default(), Spring::default(), 0.0f32);
        for _ in 0..200 {
            a.glide(1.0, 0.005, 24.0, 0.0001);
            b.bounce(1.0, 0.005, 0.0001);
            assert!(a.at <= 1.0);
            top = top.max(b.at);
        }
        assert!(top > 1.005 && top < 1.05, "{top}");
    }

    #[test]
    fn keeps_its_speed_when_the_target_moves() {
        let mut s = Spring::default();
        (0..10).for_each(|_| _ = s.glide(100.0, 0.004, 24.0, 0.01));
        let (before, v) = (s.at, s.v);
        s.glide(300.0, 0.0001, 24.0, 0.01);
        assert!((s.at - before - v * 0.0001).abs() < 0.01);
    }
}
