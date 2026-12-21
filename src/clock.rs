//! Whether a song that is "playing" really moves.
//!
//! Between a player's reports the notch runs the song's clock by itself. But
//! players also say "playing" while a song is still loading. Many report the
//! position several times a second, and for those it shows: the position stands
//! still, or the reports stop coming.

use std::time::Duration;

/// Standing still for this long (in reported time) means it's loading. More
/// than a second, since some players only report whole seconds.
const FROZEN: f64 = 1.3;
/// And over this many reports: one or two are no proof.
const STILL: u32 = 3;
/// After this much silence the song is given the benefit of the doubt.
const GIVE_UP: f64 = 60.0;
/// The same for a player that isn't known to report regularly.
const GIVE_UP_SOON: f64 = 5.0;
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
    /// When it was first seen playing. The report may be older than that.
    since: f64,
    /// Reported time that passed without the song moving.
    frozen: f64,
    still: u32,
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
            (self.song, self.last, self.frozen, self.still, self.moved) = (song, None, 0.0, 0, false);
        }
        if !r.playing {
            return false;
        }
        match self.last {
            Some(last) if r.updated > last.updated => {
                let (gap, went) = (r.updated - last.updated, r.pos - last.pos);
                // Only quick reports show that a song stands still. After a long
                // gap the same position means it started over.
                if gap <= OFTEN && went.abs() < gap * 0.25 {
                    self.frozen += gap;
                    self.still += 1;
                    if self.stands_still() {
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
                    (self.frozen, self.still, self.moved) = (0.0, 0, true);
                }
                self.last = Some(r);
            }
            None => (self.last, self.since) = (Some(r), r.now),
            _ => {}
        }
        let silent = self.last.map_or(0.0, |l| r.now - l.updated.max(self.since));
        if self.steady() {
            (self.moved && !self.quiet(r.now)) || silent > GIVE_UP
        } else {
            !self.stands_still() || silent > GIVE_UP_SOON
        }
    }

    fn stands_still(&self) -> bool {
        self.still >= STILL && self.frozen >= FROZEN
    }

    fn steady(&self) -> bool {
        self.regular >= ENOUGH && !self.unsteady
    }

    fn patience(&self) -> f64 {
        (self.gap * 3.0).max(2.0)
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
        assert!(silent(&mut c, 1, (100.0 + 59.0 * 0.27, 59.0 * 0.27), 100.0 + 59.0 * 0.27 + 1.9));
    }

    #[test]
    fn stops_while_a_song_is_loading() {
        // Reports keep coming, the position stands still.
        let mut c = Clock::default();
        let loading = feed(&mut c, 1, (0..20).map(|i| (100.0 + i as f64 * 0.27, 0.0)));
        assert!(!loading[5] && loading[5..].iter().all(|on| !on));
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
        // But not forever: then it just doesn't report any more.
        assert!(silent(&mut c, 2, (110.0, 0.0), 171.0));
        let on = feed(&mut c, 2, steady(140.27, 0.1, 4));
        assert!(on[1..].iter().all(|on| *on));
    }

    #[test]
    fn stops_when_the_reports_stop() {
        let mut c = Clock::default();
        feed(&mut c, 1, steady(100.0, 0.0, 30));
        let last = (100.0 + 29.0 * 0.27, 29.0 * 0.27);
        assert!(!silent(&mut c, 1, last, last.0 + 2.2));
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

    /// These all kept playing, so the clock must never stop for long.
    #[test]
    fn songs_that_play_do_not_freeze() {
        // One report per start: the song repeats, or is started over.
        let mut c = Clock::default();
        assert!(silent(&mut c, 1, (100.0, 0.0), 100.0));
        for t in [300.0, 301.0, 350.0, 499.0] {
            assert!(silent(&mut c, 1, (300.0, 0.0), t));
        }
        assert!(silent(&mut c, 1, (360.0, 5.0), 400.0)); // back to 0:05
                                                         // Two reports at the start, then nothing.
        let mut c = Clock::default();
        assert!(feed(&mut c, 1, [(100.0, 0.0), (101.0, 0.0)]).into_iter().all(|on| on));
        assert!(silent(&mut c, 1, (101.0, 0.0), 200.0));
        // A few at the same spot, then nothing.
        let mut c = Clock::default();
        feed(&mut c, 1, (0..6).map(|i| (100.0 + i as f64 * 0.5, 0.0)));
        assert!(silent(&mut c, 1, (102.5, 0.0), 108.0));
        // Whole seconds, reported often.
        for step in [0.1, 0.27, 0.5] {
            let mut c = Clock::default();
            let whole = (0..400).map(|i| (100.0 + i as f64 * step, (i as f64 * step).floor()));
            assert!(feed(&mut c, 1, whole).into_iter().all(|on| on), "{step}");
        }
    }

    #[test]
    fn seeking_is_not_loading() {
        let mut c = Clock::default();
        feed(&mut c, 1, steady(100.0, 100.0, 30));
        assert!(feed(&mut c, 1, steady(108.1, 20.0, 5)).into_iter().all(|on| on));
        assert!(feed(&mut c, 1, steady(109.5, 150.0, 5)).into_iter().all(|on| on));
    }
}
