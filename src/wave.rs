//! What the writing waveform knows about a song: the sound heard at each part
//! of it, and the shape it had the last time it played.
//!
//! Shapes live in memory only. Nothing is written to disk, and closing the app
//! forgets them.

use crate::anim::{clamp01, lerp};

/// Parts of a song the waveform remembers the sound of.
pub const PARTS: usize = 120;
/// Songs remembered at once.
const SONGS: usize = 50;
/// How many fresh readings a remembered part counts as.
const PAST_WEIGHT: u32 = 10;

type Shape = [f32; PARTS];
/// The level drawn as the lowest bar, and the span up to the tallest.
type Fit = (f32, f32);
const UNHEARD: Shape = [-1.0; PARTS];

/// A song's waveform as it looked at one moment.
pub struct Look(Shape, Fit);

impl Look {
    /// Bar height (0..1) at `frac` of the song, if it was ever heard there.
    pub fn bar(&self, frac: f32) -> Option<f32> {
        height(self.0[Wave::part(frac as f64)], self.1)
    }
}

pub struct Wave {
    key: u64,
    /// Sound level heard at each part of this play (below 0 = not yet).
    heard: Shape,
    /// How many readings each part of `heard` averages.
    readings: [u32; PARTS],
    /// The same from an earlier play.
    past: Shape,
    fit: Fit,
    /// Other songs' shapes, the latest last.
    songs: Vec<(u64, Shape)>,
}

impl Wave {
    pub fn new() -> Self {
        Self { key: 0, heard: UNHEARD, readings: [0; PARTS], past: UNHEARD, fit: (0.0, 1.0), songs: Vec::new() }
    }

    /// Another song starts: puts this one away and looks the new one up.
    pub fn start(&mut self, key: u64) {
        let shape = self.shape();
        if shape.iter().any(|v| *v >= 0.0) {
            self.songs.retain(|s| s.0 != self.key);
            if self.songs.len() >= SONGS {
                self.songs.remove(0);
            }
            self.songs.push((self.key, shape));
        }
        self.key = key;
        self.heard = UNHEARD;
        self.readings = [0; PARTS];
        self.past = self.songs.iter().find(|s| s.0 == key).map_or(UNHEARD, |s| s.1);
        // A known song starts at the scale it will have, so nothing has to move.
        self.fit = range(&self.past, PARTS);
    }

    /// Everything known: this play where it was heard, else the last one.
    fn shape(&self) -> Shape {
        std::array::from_fn(|i| if self.heard[i] >= 0.0 { self.heard[i] } else { self.past[i] })
    }

    /// The part of the song at `frac` (0..1) of its length.
    fn part(frac: f64) -> usize {
        ((frac * PARTS as f64) as usize).min(PARTS - 1)
    }

    /// Listens for `dt` seconds at `frac` of the song.
    pub fn hear(&mut self, frac: f64, level: f32, dt: f32) {
        let i = Self::part(frac);
        if self.heard[i] < 0.0 && self.past[i] >= 0.0 {
            // Carry on from the remembered level, so its bar doesn't jump as
            // the playhead gets there.
            (self.heard[i], self.readings[i]) = (self.past[i], PAST_WEIGHT);
        }
        // The average, not the loudest moment: every slice of a loud song has a
        // loud moment, which would draw a solid block.
        self.readings[i] = self.readings[i].saturating_add(1);
        let old = self.heard[i].max(0.0);
        self.heard[i] = old + (level - old) / self.readings[i] as f32;
        // Ease toward the new range, so finished bars never jump.
        let (low, span) = range(&self.shape(), i);
        let k = 1.0 - (-dt / 1.2).exp();
        self.fit = (lerp(self.fit.0, low, k), lerp(self.fit.1, span, k));
    }

    /// Bar height (0..1) at `frac` of the song, if it was ever heard there.
    pub fn bar(&self, frac: f32) -> Option<f32> {
        let i = Self::part(frac as f64);
        let v = if self.heard[i] >= 0.0 { self.heard[i] } else { self.past[i] };
        height(v, self.fit)
    }

    /// Keeps how it looks now, for the moment after the song changed.
    pub fn look(&self) -> Look {
        Look(self.shape(), self.fit)
    }
}

fn height(v: f32, fit: Fit) -> Option<f32> {
    (v >= 0.0).then(|| clamp01((v - fit.0) / fit.1))
}

/// The quietest level heard and the span up to the loudest, so each song uses
/// the timeline's full height. A very even song keeps its bars near the middle.
/// Skips silence and part `now`, which is still being recorded.
fn range(wave: &[f32], now: usize) -> Fit {
    let heard = wave.iter().enumerate().filter(|(i, v)| *i != now && **v > 0.05).map(|(_, v)| v);
    let (lo, hi) = heard.fold((f32::MAX, f32::MIN), |(lo, hi), v| (lo.min(*v), hi.max(*v)));
    if lo > hi {
        return (0.0, 1.0);
    }
    let span = (hi - lo).max(0.25);
    ((lo + hi - span) / 2.0, span)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A song's level at part `i`.
    fn song(i: usize) -> f32 {
        0.5 + 0.35 * (i as f32 * 0.4).sin()
    }

    /// Plays parts `from..to`, 1.8 s each at 30 readings a second.
    fn play(w: &mut Wave, from: usize, to: usize) {
        for i in from..to {
            for _ in 0..54 {
                w.hear((i as f64 + 0.5) / PARTS as f64, song(i), 1.0 / 30.0);
            }
        }
    }

    fn at(i: usize) -> f32 {
        (i as f32 + 0.5) / PARTS as f32
    }

    #[test]
    fn uses_the_songs_own_range() {
        assert_eq!(range(&[-1.0; 4], 0), (0.0, 1.0)); // nothing heard yet
        let (low, span) = range(&[0.0, 0.3, 0.9, 0.5, 0.1], 4); // silence and the part being recorded don't count
        assert!((low - 0.3).abs() < 1e-5 && (span - 0.6).abs() < 1e-5);
        let (low, span) = range(&[0.8, 0.8, -1.0], 2); // an even song: mid height, no blow-up
        assert!(((0.8 - low) / span - 0.5).abs() < 1e-5);
    }

    #[test]
    fn remembers_a_song_that_plays_again() {
        let mut w = Wave::new();
        w.start(1);
        assert_eq!(w.bar(at(5)), None);
        play(&mut w, 0, 60);
        w.start(2);
        assert_eq!(w.bar(at(5)), None); // another song
        w.start(1);
        assert!(w.bar(at(5)).is_some() && w.bar(at(59)).is_some());
        assert_eq!(w.bar(at(60)), None); // never heard
    }

    #[test]
    fn bars_do_not_jump_when_the_song_plays_again() {
        let mut w = Wave::new();
        w.start(1);
        play(&mut w, 0, PARTS);
        w.start(2);
        w.start(1);
        let before: Vec<f32> = (0..PARTS).map(|i| w.bar(at(i)).unwrap()).collect();
        for i in 0..PARTS {
            play(&mut w, i, i + 1);
            for (j, b) in before.iter().enumerate() {
                assert!((w.bar(at(j)).unwrap() - b).abs() < 0.05, "bar {j} moved while part {i} played");
            }
        }
    }

    #[test]
    fn seeking_keeps_what_was_heard() {
        let mut w = Wave::new();
        w.start(1);
        play(&mut w, 0, 30);
        play(&mut w, 80, 90); // skipped ahead
        assert_eq!(w.bar(at(50)), None);
        play(&mut w, 0, 2); // and back to the start
        assert!(w.bar(at(20)).is_some() && w.bar(at(85)).is_some());
        // The next play fills the hole and keeps the rest.
        w.start(2);
        w.start(1);
        play(&mut w, 40, 60);
        w.start(2);
        w.start(1);
        assert!([20, 50, 85].iter().all(|i| w.bar(at(*i)).is_some()));
        assert_eq!(w.bar(at(100)), None);
    }

    #[test]
    fn forgets_the_oldest_song() {
        let mut w = Wave::new();
        for key in 0..SONGS as u64 + 1 {
            w.start(key);
            play(&mut w, 0, 3);
            if key == 10 {
                w.start(0); // played again, so song 1 is now the oldest
                play(&mut w, 0, 3);
            }
        }
        w.start(999);
        assert_eq!(w.songs.len(), SONGS);
        w.start(1);
        assert_eq!(w.bar(at(0)), None);
        w.start(0);
        assert!(w.bar(at(0)).is_some());
    }
}
