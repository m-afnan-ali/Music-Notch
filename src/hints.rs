//! When the one-time "Scroll for volume" line shows. The clock and the pointer
//! are handed in, so every moment can be tested.

use std::time::{Duration, Instant};

use crate::anim::Fade;

/// How long the pointer has to rest on the open player.
const REST: Duration = Duration::from_millis(1200);
const SHOW: Duration = Duration::from_millis(2400);
const FADE_MS: f32 = 180.0;
/// Moving the pointer this far (logical px) starts the wait again.
const STILL: f32 = 4.0;

pub struct VolumeLine {
    fade: Fade,
    /// Where and since when the pointer rests.
    rest: Option<((f32, f32), Instant)>,
    until: Option<Instant>,
    done: bool,
}

impl VolumeLine {
    pub fn new() -> Self {
        Self { fade: Fade::new(0.0), rest: None, until: None, done: false }
    }

    /// `at`: the pointer, if it is on the fully open player and the line may
    /// show. Returns whether the line starts to show now.
    pub fn step(&mut self, at: Option<(f32, f32)>, now: Instant) -> bool {
        if let Some(t) = self.until {
            if at.is_none() || now >= t {
                self.end(now);
            }
            return false;
        }
        let Some(p) = at.filter(|_| !self.done) else {
            self.rest = None;
            return false;
        };
        let (from, since) = *self.rest.get_or_insert((p, now));
        if (p.0 - from.0).hypot(p.1 - from.1) > STILL {
            self.rest = Some((p, now));
        } else if now.saturating_duration_since(since) >= REST {
            self.done = true;
            self.rest = None;
            self.until = Some(now + SHOW);
            self.fade.go(1.0, FADE_MS, now);
            return true;
        }
        false
    }

    /// The user scrolled, so there is nothing left to tell.
    pub fn end(&mut self, now: Instant) {
        self.done = true;
        self.rest = None;
        self.until = None;
        self.fade.go(0.0, FADE_MS, now);
    }

    /// Something will happen later without the pointer moving.
    pub fn waiting(&self) -> bool {
        self.rest.is_some() || self.until.is_some()
    }

    pub fn moving(&self, now: Instant) -> bool {
        self.fade.moving(now)
    }

    /// How visible the line is.
    pub fn value(&self, now: Instant) -> f32 {
        self.fade.value(now)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const P: Option<(f32, f32)> = Some((100.0, 40.0));

    fn ms(start: Instant, ms: u64) -> Instant {
        start + Duration::from_millis(ms)
    }

    /// Rests at `P` from `t`, with the line just shown at 1200 ms.
    fn shown(t: Instant) -> VolumeLine {
        let mut l = VolumeLine::new();
        assert!(!l.step(P, t) && !l.step(P, ms(t, 1199)) && l.waiting());
        assert!(l.step(P, ms(t, 1200)));
        l
    }

    #[test]
    fn shows_once_after_a_rest() {
        let t = Instant::now();
        let mut l = shown(t);
        assert!(!l.step(P, ms(t, 1380)));
        assert_eq!(l.value(ms(t, 1380)), 1.0);
        l.step(P, ms(t, 3599));
        assert_eq!(l.value(ms(t, 3599)), 1.0);
        l.step(P, ms(t, 3600));
        assert!(l.value(ms(t, 3780)) == 0.0 && !l.waiting());
        assert!((0..100).all(|i| !l.step(P, ms(t, 4000 + i * 100)) && l.value(ms(t, 4000 + i * 100)) == 0.0));
    }

    #[test]
    fn moving_or_leaving_starts_over() {
        let t = Instant::now();
        let mut l = VolumeLine::new();
        l.step(P, t);
        l.step(Some((103.0, 40.0)), ms(t, 600)); // still the same rest
        l.step(Some((105.0, 40.0)), ms(t, 1000));
        assert!(!l.step(Some((105.0, 40.0)), ms(t, 2199)));
        l.step(None, ms(t, 2199));
        assert!(!l.waiting());
        assert!(!l.step(P, ms(t, 2300)) && l.step(P, ms(t, 3500)));
    }

    #[test]
    fn ends_early() {
        let t = Instant::now();
        let mut l = shown(t);
        l.step(None, ms(t, 1500)); // the pointer left
        assert!(l.value(ms(t, 1680)) == 0.0 && !l.waiting());
        let mut l = shown(t);
        l.end(ms(t, 1290)); // scrolled while it was still fading in
        assert_eq!(l.value(ms(t, 1290)), 0.5);
        assert!(l.value(ms(t, 1470)) == 0.0);
    }

    #[test]
    fn never_shows_after_scrolling() {
        let t = Instant::now();
        let mut l = VolumeLine::new();
        l.end(t);
        assert!((0..100).all(|i| !l.step(P, ms(t, i * 100))) && l.value(ms(t, 5000)) == 0.0 && !l.waiting());
    }
}
