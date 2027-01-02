//! Tiny animation helpers.

use std::{cell::Cell, time::Instant};

use windows::Win32::UI::WindowsAndMessaging::{
    SystemParametersInfoW, SPI_GETCLIENTAREAANIMATION, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
};

thread_local! {
    /// Windows' "Animation effects" are off. Only the UI thread animates.
    static REDUCED: Cell<bool> = const { Cell::new(false) };
}

/// Whether to show changes without movement. Read once, not per frame.
pub fn reduced() -> bool {
    REDUCED.get()
}

/// Asks Windows whether the user wants animation.
pub fn read_reduced() {
    let mut on = windows::core::BOOL(1);
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some(&mut on as *mut _ as *mut _),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    REDUCED.set(ok.is_ok() && !on.as_bool());
}

#[cfg(any(test, feature = "dev"))]
pub fn set_reduced(on: bool) {
    REDUCED.set(on);
}

/// A slightly under-damped spring. Gives motion that feels physical: quick to
/// start, soft to land, with a hint of overshoot.
#[derive(Clone, Copy)]
pub struct Spring {
    pub value: f32,
    pub target: f32,
    vel: f32,
    k: f32,
    d: f32,
    /// Below this distance (and eps/0.1 per second of speed) it snaps to rest.
    eps: f32,
    /// Only changes how visible something is, so it also runs with reduced motion.
    fade: bool,
}

impl Spring {
    pub fn new(value: f32, stiffness: f32) -> Self {
        Self { value, target: value, vel: 0.0, k: stiffness, d: 2.0 * stiffness.sqrt() * 0.82, eps: 1e-3, fade: false }
    }

    /// A spring measured in pixels: it rests once within 1/20 px, so it stops
    /// redrawing as soon as further motion would be invisible.
    pub fn px(value: f32, stiffness: f32) -> Self {
        Self { eps: 0.05, ..Self::new(value, stiffness) }
    }

    /// A spring for how visible something is.
    pub fn fade(value: f32, stiffness: f32) -> Self {
        Self { fade: true, ..Self::new(value, stiffness) }
    }

    /// Advance the simulation. Returns `true` while still moving.
    pub fn step(&mut self, dt: f32) -> bool {
        if self.settled() {
            return false;
        }
        if !self.fade && reduced() {
            self.snap();
            return true; // this frame still has to be drawn
        }
        // Sub-step for stability when frames are long.
        let n = ((dt / 0.008).ceil() as i32).clamp(1, 8);
        let h = dt / n as f32;
        for _ in 0..n {
            let a = self.k * (self.target - self.value) - self.d * self.vel;
            self.vel += a * h;
            self.value += self.vel * h;
        }
        if (self.target - self.value).abs() < self.eps && self.vel.abs() < self.eps * 10.0 {
            self.snap();
            return false;
        }
        true
    }

    pub fn settled(&self) -> bool {
        self.value == self.target && self.vel == 0.0
    }

    pub fn snap(&mut self) {
        self.value = self.target;
        self.vel = 0.0;
    }

    /// At rest at a value.
    pub fn place(&mut self, value: f32) {
        self.reset(value, value);
    }

    pub fn reset(&mut self, value: f32, target: f32) {
        self.value = value;
        self.target = target;
        self.vel = 0.0;
    }
}

/// A timed fade. It always starts from where the value is.
#[derive(Clone, Copy)]
pub struct Fade {
    from: f32,
    to: f32,
    start: Option<(Instant, f32)>,
}

impl Fade {
    pub fn new(value: f32) -> Self {
        Self { from: value, to: value, start: None }
    }

    /// Fades to `to` over `ms`, unless it is already on its way there.
    pub fn go(&mut self, to: f32, ms: f32, now: Instant) {
        if self.to != to {
            *self = Self { from: self.value(now), to, start: Some((now, ms)) };
        }
    }

    pub fn value(&self, now: Instant) -> f32 {
        self.start.map_or(self.to, |(at, ms)| lerp(self.from, self.to, ease(part(now, at, ms))))
    }

    pub fn moving(&self, now: Instant) -> bool {
        self.start.is_some_and(|(at, ms)| part(now, at, ms) < 1.0)
    }
}

/// How much (0..1) of the `ms` after `at` has passed.
pub fn part(now: Instant, at: Instant, ms: f32) -> f32 {
    clamp01(now.saturating_duration_since(at).as_secs_f32() * 1000.0 / ms)
}

pub fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

pub fn clamp01(v: f32) -> f32 {
    v.clamp(0.0, 1.0)
}

pub fn ease(t: f32) -> f32 {
    let t = clamp01(t);
    t * t * (3.0 - 2.0 * t)
}

/// Quadratic ease in and out.
pub fn in_out(t: f32) -> f32 {
    if t < 0.5 {
        2.0 * t * t
    } else {
        1.0 - 2.0 * (1.0 - t) * (1.0 - t)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn fades_turn_around_without_a_jump() {
        let t = Instant::now();
        let ms = |v| t + Duration::from_millis(v);
        let mut f = Fade::new(0.0);
        f.go(1.0, 140.0, t);
        f.go(1.0, 140.0, ms(50)); // asked again: carries on
        assert_eq!(f.value(ms(70)), 0.5);
        f.go(0.0, 100.0, ms(70));
        assert_eq!(f.value(ms(70)), 0.5);
        assert!(f.moving(ms(169)) && !f.moving(ms(171)) && f.value(ms(171)) == 0.0);
    }

    #[test]
    fn reduced_motion_jumps_but_still_fades() {
        set_reduced(true);
        let (mut size, mut seen) = (Spring::px(310.0, 170.0), Spring::fade(0.0, 120.0));
        (size.target, seen.target) = (420.0, 1.0);
        assert!(size.step(0.016) && seen.step(0.016));
        assert!(size.value == 420.0 && !size.step(0.016));
        assert!(seen.value > 0.0 && seen.value < 0.5);
        set_reduced(false);
    }
}
