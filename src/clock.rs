//! Whether a song that is "playing" really moves.
//!
//! Between a player's reports the notch runs the song's clock by itself. But
//! players also say "playing" while a song is still loading. Many report the
//! position several times a second, and for those it shows: the position stands
//! still, or the reports stop coming.

use std::time::Duration;

/// Standing still for this long (in reported time) means it's loading.
const FROZEN: f64 = 0.6;
/// Reports at least this often count as regular...
const OFTEN: f64 = 2.0;
/// ...after this many in a row.
const ENOUGH: u32 = 8;

/// One look at what a player reports.
#[derive(Clone, Copy)]
pub struct Report {
    pub playing: bool,
    /// Position in the song.
    pub pos: f64,
    /// When the player reported that. Same clock as `now`, all in seconds.
    pub updated: f64,
    pub now: f64,
}

#[derive(Default)]
pub struct Clock {
    app: String,
    song: u64,
    last: Option<Report>,
    /// Reported time that passed without the song moving.
    frozen: f64,
    /// The song was seen moving since it started or was resumed.
    moved: bool,
    /// Regular reports in a row, and the usual time between them.
    regular: u32,
    gap: f64,
    /// It once went quiet while the song played on: its silence means nothing.
    unsteady: bool,
}

impl Clock {
    /// Whether the song's clock runs, going by this report.
    pub fn runs(&mut self, app: &str, song: u64, r: Report) -> bool {
        if self.app != app {
            *self = Self { app: app.to_string(), ..Default::default() };
        }
        if self.song != song || !r.playing {
            (self.song, self.last, self.frozen, self.moved) = (song, None, 0.0, false);
        }
        if !r.playing {
            return false;
        }
        match self.last {
            Some(last) if r.updated > last.updated => {
                let (gap, went) = (r.updated - last.updated, r.pos - last.pos);
                if went.abs() < gap * 0.25 {
                    self.frozen += gap;
                    if self.frozen >= FROZEN {
                        self.moved = false;
                    }
                } else {
                    // On its way (or somewhere else in the song).
                    let on = went > 0.0 && went < gap * 5.0 + 1.0;
                    if on && self.quiet(r.updated) {
                        self.unsteady = true;
                    }
                    self.regular = if on && gap <= OFTEN { self.regular + 1 } else { 0 };
                    self.gap = if self.regular <= 1 { gap } else { self.gap.max(gap) };
                    (self.frozen, self.moved) = (0.0, true);
                }
                self.last = Some(r);
            }
            None => self.last = Some(r),
            _ => {}
        }
        if self.steady() {
            self.moved && !self.quiet(r.now)
        } else {
            self.frozen < FROZEN
        }
    }

    fn steady(&self) -> bool {
        self.regular >= ENOUGH && !self.unsteady
    }

    fn patience(&self) -> f64 {
        (self.gap * 3.0).max(1.0)
    }

    /// A player that reports regularly has stopped doing so.
    fn quiet(&self, now: f64) -> bool {
        self.steady() && self.last.is_some_and(|l| now - l.updated > self.patience())
    }

    /// When to look again although nothing was reported.
    pub fn next_check(&self) -> Option<Duration> {
        (self.steady() && self.moved).then(|| Duration::from_secs_f64(self.patience().min(4.0) + 0.05))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Feeds reports `(updated, pos)`, each seen 50 ms later.
    fn feed(c: &mut Clock, song: u64, reports: impl IntoIterator<Item = (f64, f64)>) -> Vec<bool> {
        let look = |(updated, pos)| c.runs("app", song, Report { playing: true, pos, updated, now: updated + 0.05 });
        reports.into_iter().map(look).collect()
    }

    /// A player that reports every 0.27 s, like YouTube Music's.
    fn steady(from: f64, pos: f64, n: usize) -> impl Iterator<Item = (f64, f64)> {
        (0..n).map(move |i| (from + i as f64 * 0.27, pos + i as f64 * 0.27))
    }

    fn silent(c: &mut Clock, song: u64, at: (f64, f64), now: f64) -> bool {
        c.runs("app", song, Report { playing: true, pos: at.1, updated: at.0, now })
    }

    #[test]
    fn runs_while_the_song_moves() {
        let mut c = Clock::default();
        assert!(feed(&mut c, 1, steady(100.0, 0.0, 60)).into_iter().all(|on| on));
        // Late by a few reports is still fine.
        assert!(silent(&mut c, 1, (100.0 + 59.0 * 0.27, 59.0 * 0.27), 100.0 + 59.0 * 0.27 + 0.9));
    }

    #[test]
    fn stops_while_a_song_is_loading() {
        // Reports keep coming, the position stands still.
        let mut c = Clock::default();
        let loading = feed(&mut c, 1, (0..20).map(|i| (100.0 + i as f64 * 0.27, 0.0)));
        assert!(!loading[3] && loading[3..].iter().all(|on| !on));
        // Then it starts.
        assert!(feed(&mut c, 1, steady(106.0, 0.27, 5)).into_iter().all(|on| on));
    }

    #[test]
    fn a_known_player_has_to_get_going_first() {
        let mut c = Clock::default();
        feed(&mut c, 1, steady(100.0, 0.0, 30));
        // The next song says "playing" once and nothing more.
        assert!(!silent(&mut c, 2, (110.0, 0.0), 110.0));
        assert!(!silent(&mut c, 2, (110.0, 0.0), 140.0));
        let on = feed(&mut c, 2, steady(140.27, 0.1, 4));
        assert!(on[1..].iter().all(|on| *on));
    }

    #[test]
    fn stops_when_the_reports_stop() {
        let mut c = Clock::default();
        feed(&mut c, 1, steady(100.0, 0.0, 30));
        let last = (100.0 + 29.0 * 0.27, 29.0 * 0.27);
        assert!(!silent(&mut c, 1, last, last.0 + 1.2));
        // Pressing play on a song that was paused long ago: not until it moves.
        c.runs("app", 1, Report { playing: false, pos: 7.8, updated: 108.0, now: 108.0 });
        assert!(!silent(&mut c, 1, (108.0, 7.8), 400.0));
        assert!(feed(&mut c, 1, steady(400.1, 7.9, 3))[1..].iter().all(|on| *on));
    }

    #[test]
    fn players_that_seldom_report_are_trusted() {
        // Once at the start, then nothing.
        let mut c = Clock::default();
        assert!(silent(&mut c, 1, (100.0, 0.0), 100.0) && silent(&mut c, 1, (100.0, 0.0), 300.0));
        // Every five seconds.
        assert!(feed(&mut c, 1, (0..20).map(|i| (100.0 + i as f64 * 5.0, i as f64 * 5.0))).into_iter().all(|on| on));
        // A few quick ones at the start of a song, then nothing.
        let mut c = Clock::default();
        feed(&mut c, 1, steady(100.0, 0.0, 6));
        assert!(silent(&mut c, 1, (101.35, 1.35), 160.0));
    }

    #[test]
    fn learns_that_silence_means_nothing() {
        let mut c = Clock::default();
        feed(&mut c, 1, steady(100.0, 0.0, 30));
        // Quiet for 20 s, but the song had played on.
        assert!(!silent(&mut c, 1, (107.83, 7.83), 120.0));
        assert!(feed(&mut c, 1, [(127.83, 27.83)])[0]);
        feed(&mut c, 1, steady(128.1, 28.1, 30));
        assert!(silent(&mut c, 1, (135.93, 35.93), 200.0));
    }

    #[test]
    fn seeking_is_not_loading() {
        let mut c = Clock::default();
        feed(&mut c, 1, steady(100.0, 100.0, 30));
        assert!(feed(&mut c, 1, steady(108.1, 20.0, 5)).into_iter().all(|on| on));
        assert!(feed(&mut c, 1, steady(109.5, 150.0, 5)).into_iter().all(|on| on));
    }
}
