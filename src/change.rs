//! The timing of a song change in the open player: the record slips behind the
//! cover and comes back with a new label, the old title makes room for the new
//! one, and the timeline runs back to the start.
//!
//! Nothing here draws or reads the clock, so every moment can be tested. Songs
//! can be skipped at any point: everything carries on from where it is.

use std::{
    f32::consts::TAU,
    time::{Duration, Instant},
};

use crate::anim::{clamp01, in_out, lerp, part};

/// The record behind the cover again (from fully out).
const IN_MS: f32 = 180.0;
const IN_MIN_MS: f32 = 60.0;
const OUT_MS: f32 = 230.0;
/// The shortest time it stays hidden.
const HIDDEN: Duration = Duration::from_millis(40);
/// It comes out this long before the new cover has faded in.
const EARLY: Duration = Duration::from_millis(50);
/// When the new cover starts fading in, so the record has a head start.
pub const COVER_DELAY: Duration = Duration::from_millis(90);
pub const COVER_MS: f32 = 180.0;
const TURN_MS: f32 = 450.0;
const TEXT_OUT_MS: f32 = 100.0;
const TEXT_GAP: Duration = Duration::from_millis(105);
const TEXT_IN_MS: f32 = 195.0;
const BACK_MS: f32 = 300.0;

enum Record {
    Out,
    GoingIn {
        at: Instant,
        from: f32,
        ms: f32,
    },
    /// Hidden until `at`, then on its way out.
    ComingOut {
        at: Instant,
    },
}

pub struct Change {
    record: Record,
    /// When the newest cover has faded in.
    faded: Option<Instant>,
    /// One extra turn of the record: since when, and from which part of it.
    turn: Option<(Instant, f32)>,
    /// The title change: since when, and how visible the old title was.
    text: Option<(Instant, f32)>,
    /// The timeline running back: since when, and from where (0..1).
    back: Option<(Instant, f32)>,
}

impl Change {
    pub fn new() -> Self {
        Self { record: Record::Out, faded: None, turn: None, text: None, back: None }
    }

    /// Moves on to `now`. Returns whether the record just got out of sight, so
    /// its label can change.
    pub fn step(&mut self, now: Instant) -> bool {
        let mut hidden = false;
        if let Record::GoingIn { at, ms, .. } = self.record {
            if part(now, at, ms) >= 1.0 {
                let mut out = at + Duration::from_secs_f32(ms / 1000.0) + HIDDEN;
                if let Some(faded) = self.faded {
                    out = out.max(faded - EARLY);
                }
                self.record = Record::ComingOut { at: out };
                hidden = true;
            }
        }
        if matches!(self.record, Record::ComingOut { at } if part(now, at, OUT_MS) >= 1.0) {
            self.record = Record::Out;
        }
        let running = |x: Option<(Instant, f32)>, ms| x.filter(|(at, _)| part(now, *at, ms) < 1.0);
        self.turn = running(self.turn, TURN_MS);
        self.text = self.text.filter(|(at, _)| part(now, *at + TEXT_GAP, TEXT_IN_MS) < 1.0);
        self.back = running(self.back, BACK_MS);
        hidden
    }

    pub fn moving(&self) -> bool {
        !matches!(self.record, Record::Out) || self.turn.is_some() || self.text.is_some() || self.back.is_some()
    }

    /// Another cover starts to fade in (after `COVER_DELAY`). Returns whether
    /// the record is out of sight, so the label can change right away.
    pub fn cover(&mut self, now: Instant) -> bool {
        let hidden = self.step(now);
        let faded = now + COVER_DELAY + Duration::from_secs_f32(COVER_MS / 1000.0);
        self.faded = Some(faded);
        match &mut self.record {
            Record::GoingIn { .. } => hidden,
            Record::ComingOut { at } if now < *at => {
                *at = (*at).max(faded - EARLY);
                true
            }
            _ => {
                let from = self.slide(now);
                self.record = Record::GoingIn { at: now, from, ms: (IN_MS * from.min(1.0)).max(IN_MIN_MS) };
                hidden
            }
        }
    }

    /// How far out the record is: 0 = behind the cover, 1 = in its place.
    pub fn slide(&self, now: Instant) -> f32 {
        match self.record {
            Record::Out => 1.0,
            Record::GoingIn { at, from, ms } => from * (1.0 - in_out(part(now, at, ms))),
            Record::ComingOut { at } => {
                // Goes a little too far, so the label shows before it settles.
                let p = part(now, at, OUT_MS) - 1.0;
                1.0 + 3.9 * p * p * p + 2.9 * p * p
            }
        }
    }

    /// The same cover again: the record makes one extra turn.
    pub fn start_turn(&mut self, now: Instant) {
        self.turn = Some((now, self.turned(now)));
    }

    fn turned(&self, now: Instant) -> f32 {
        self.turn.map_or(0.0, |(at, from)| lerp(from, 1.0, 1.0 - (1.0 - part(now, at, TURN_MS)).powi(3)))
    }

    /// The extra turn so far, in radians.
    pub fn turn(&self, now: Instant) -> f32 {
        self.turned(now) * TAU
    }

    /// The title changes. Returns whether the title that was on its way out
    /// still is: the one in between never showed, so it is left out.
    pub fn start_text(&mut self, now: Instant) -> bool {
        let (old, new) = self.text(now);
        let keep = self.text.is_some_and(|(at, _)| now < at + TEXT_GAP);
        self.text = Some((now, if keep { old } else { new }));
        keep
    }

    /// How visible the old and the new title are.
    pub fn text(&self, now: Instant) -> (f32, f32) {
        let Some((at, from)) = self.text else { return (0.0, 1.0) };
        (from * (1.0 - part(now, at, TEXT_OUT_MS)), part(now, at + TEXT_GAP, TEXT_IN_MS))
    }

    /// The timeline, shown at `from`, starts to run back.
    pub fn start_back(&mut self, now: Instant, from: f32) {
        self.back = Some((now, clamp01(from)));
    }

    /// How much of the way back is done, while it runs.
    pub fn back(&self, now: Instant) -> Option<f32> {
        self.back.map(|(at, _)| in_out(part(now, at, BACK_MS)))
    }

    /// Where the playhead is drawn when the song is at `frac`.
    pub fn playhead(&self, now: Instant, frac: f32) -> f32 {
        self.back.map_or(frac, |(at, from)| lerp(from, frac, in_out(part(now, at, BACK_MS))))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(start: Instant, ms: u64) -> Instant {
        start + Duration::from_millis(ms)
    }

    #[test]
    fn the_record_goes_in_and_comes_back() {
        let (mut c, t) = (Change::new(), Instant::now());
        assert!(!c.moving() && c.slide(t) == 1.0);
        assert!(!c.cover(t)); // still in sight: the label has to wait
        assert!((c.slide(ms(t, 90)) - 0.5).abs() < 0.01);
        assert!(!c.step(ms(t, 179)));
        assert!(c.step(ms(t, 180)) && !c.step(ms(t, 181))); // the label changes once
        assert_eq!((c.slide(ms(t, 180)), c.slide(ms(t, 220))), (0.0, 0.0));
        let most = (220..450).map(|i| c.slide(ms(t, i))).fold(0.0, f32::max);
        assert!((1.1..1.3).contains(&most), "{most}");
        c.step(ms(t, 449));
        assert!(c.moving());
        c.step(ms(t, 450));
        assert!(!c.moving() && c.slide(ms(t, 450)) == 1.0);
    }

    /// Covers at these times: the record never jumps, the label only changes
    /// out of sight, and the last cover ends up on it.
    #[test]
    fn skipping_at_any_moment_never_jumps() {
        let mut seed = 7u64;
        for _ in 0..500 {
            let (mut c, t) = (Change::new(), Instant::now());
            let mut next = 0;
            let (mut newest, mut label, mut left) = (0, 0, 6);
            let mut before = 1.0;
            let mut now = 0;
            while left > 0 || c.moving() {
                if left > 0 && now >= next {
                    newest += 1;
                    if c.cover(ms(t, now)) {
                        label = newest;
                        assert_eq!(c.slide(ms(t, now)), 0.0);
                    }
                    left -= 1;
                    seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                    next = now + 20 + (seed >> 33) % 500;
                }
                if c.step(ms(t, now)) {
                    label = newest;
                    assert!(c.slide(ms(t, now)) < 0.01);
                }
                let s = c.slide(ms(t, now));
                assert!((s - before).abs() < 0.05, "{before} to {s} at {now}");
                before = s;
                now += 1;
                assert!(now < 10_000);
            }
            assert_eq!((label, before), (newest, 1.0));
        }
    }

    #[test]
    fn turning_around_takes_less_time_from_nearer() {
        let (mut c, t) = (Change::new(), Instant::now());
        c.cover(t);
        c.step(ms(t, 180));
        let turn = (221..300).find(|i| c.slide(ms(t, *i)) > 0.5).unwrap();
        let from = c.slide(ms(t, turn));
        c.cover(ms(t, turn));
        assert_eq!(c.slide(ms(t, turn)), from);
        let hidden = (turn..turn + 200).find(|i| c.slide(ms(t, *i)) == 0.0).unwrap() - turn;
        assert!((hidden as f32 - 180.0 * from).abs() < 2.0, "{hidden}");
    }

    #[test]
    fn waits_for_a_cover_that_is_still_fading() {
        let (mut c, t) = (Change::new(), Instant::now());
        c.cover(t);
        c.step(ms(t, 190));
        assert!(c.cover(ms(t, 200))); // hidden: straight to the newest label
        assert_eq!(c.slide(ms(t, 420)), 0.0); // faded in at 470, so out from 420
        assert!(c.slide(ms(t, 440)) > 0.0);
        // Also when it came while the record was still going in.
        let mut c = Change::new();
        c.cover(t);
        assert!(!c.cover(ms(t, 170)));
        assert!(c.step(ms(t, 180)));
        assert!(c.slide(ms(t, 390)) == 0.0 && c.slide(ms(t, 410)) > 0.0);
    }

    #[test]
    fn a_long_frame_still_changes_the_label() {
        let (mut c, t) = (Change::new(), Instant::now());
        c.cover(t);
        assert!(c.step(ms(t, 2000)) && !c.moving());
        c.cover(ms(t, 3000));
        assert!(c.cover(ms(t, 9000)));
    }

    #[test]
    fn one_extra_turn() {
        let (mut c, t) = (Change::new(), Instant::now());
        c.start_turn(t);
        assert_eq!(c.turn(t), 0.0);
        let half = c.turn(ms(t, 200));
        c.start_turn(ms(t, 200)); // again: from where it is
        assert_eq!(c.turn(ms(t, 200)), half);
        assert!((c.turn(ms(t, 649)) - TAU).abs() < 0.01);
        c.step(ms(t, 650));
        assert!(!c.moving() && c.turn(ms(t, 650)) == 0.0 && c.slide(t) == 1.0);
    }

    #[test]
    fn the_old_title_fades_from_where_it_was() {
        let (mut c, t) = (Change::new(), Instant::now());
        assert_eq!(c.text(t), (0.0, 1.0));
        assert!(!c.start_text(t));
        assert_eq!(c.text(t), (1.0, 0.0));
        assert_eq!(c.text(ms(t, 100)), (0.0, 0.0));
        // Skipped while the first title still fades: it stays the old one.
        let (old, _) = c.text(ms(t, 40));
        assert!(c.start_text(ms(t, 40)));
        assert_eq!(c.text(ms(t, 40)), (old, 0.0));
        // Skipped while the new title fades in: that one is the old one now.
        let (_, new) = c.text(ms(t, 240));
        assert!(new > 0.3 && new < 0.8);
        assert!(!c.start_text(ms(t, 240)));
        assert_eq!(c.text(ms(t, 240)), (new, 0.0));
        c.step(ms(t, 540));
        assert!(!c.moving());
    }

    #[test]
    fn the_timeline_runs_back() {
        let (mut c, t) = (Change::new(), Instant::now());
        assert_eq!(c.playhead(t, 0.3), 0.3);
        c.start_back(t, 0.8);
        assert_eq!((c.playhead(t, 0.0), c.playhead(ms(t, 150), 0.0)), (0.8, 0.4));
        c.start_back(ms(t, 150), c.playhead(ms(t, 150), 0.0)); // skipped again
        assert_eq!(c.playhead(ms(t, 150), 0.0), 0.4);
        c.step(ms(t, 450));
        assert!(c.back(ms(t, 450)).is_none() && c.playhead(ms(t, 450), 0.01) == 0.01);
    }
}
