//! What to show as the cover while songs change.
//!
//! Players publish a new song in pieces: the title first, the cover later, and
//! for a while the old cover under the new title. Some also say "nothing is
//! playing" for a moment in between. These rules only look at what the player
//! said and when, so every timing can be tested without a player.

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

/// How long after a song change the cover is read again and again. Until then
/// a cover that matches the last song's may just be late.
const SETTLE: Duration = Duration::from_secs(8);
/// How long the old picture stays while the player offers no cover at all.
const WAIT: Duration = Duration::from_secs(2);
/// How long "nothing playing" has to last before the song is cleared.
const GAP: Duration = Duration::from_millis(1500);

/// The picture for the current song.
#[derive(Clone, Default, Debug, PartialEq)]
pub enum Cover {
    /// There is none: show the music note.
    #[default]
    None,
    /// Not known yet: whatever is on screen stays.
    Wait,
    /// The image file, with a number that changes whenever the image does.
    Art(u64, Arc<Vec<u8>>),
}

impl Cover {
    pub fn same(&self, other: &Cover) -> bool {
        match (self, other) {
            (Cover::Art(a, _), Cover::Art(b, _)) => a == b,
            _ => std::mem::discriminant(self) == std::mem::discriminant(other),
        }
    }
}

pub struct CoverRules {
    app: String,
    key: Option<u64>,
    art: Option<Arc<Vec<u8>>>,
    id: u64,
    /// The last song's cover, to recognize a late one.
    old: Option<Arc<Vec<u8>>>,
    /// The last song in this player is still on screen.
    keep: bool,
    changed: Instant,
    /// When the player last offered the old cover for this song.
    held: Option<Instant>,
    /// Since when nothing has been playing.
    gone: Option<Instant>,
    cleared: bool,
}

impl CoverRules {
    pub fn new(now: Instant) -> Self {
        Self {
            app: String::new(),
            key: None,
            art: None,
            id: 0,
            old: None,
            keep: false,
            changed: now,
            held: None,
            gone: None,
            cleared: true,
        }
    }

    /// The player says this song is on.
    pub fn song(&mut self, app: &str, key: u64, now: Instant) {
        self.gone = None;
        let cleared = std::mem::take(&mut self.cleared);
        if self.key == Some(key) {
            return;
        }
        let same_player = self.app == app;
        self.old = if same_player { self.art.take().or(self.old.take()) } else { None };
        self.art = None;
        self.keep = same_player && !cleared;
        self.held = None;
        self.changed = now;
        self.key = Some(key);
        if !same_player {
            self.app = app.to_string();
        }
    }

    fn settling(&self, now: Instant) -> bool {
        self.key.is_some() && now.saturating_duration_since(self.changed) < SETTLE
    }

    /// Whether the cover is worth reading: it is still new, or there is none.
    pub fn wants_art(&self, now: Instant) -> bool {
        self.art.is_none() || self.settling(now)
    }

    /// What the player offers as this song's cover right now.
    pub fn offered(&mut self, bytes: Option<Vec<u8>>, now: Instant) {
        let Some(bytes) = bytes else { return };
        // Songs from one album share a cover, so the old one is this song's too
        // if it is still there once things have settled.
        if self.settling(now) && self.old.as_ref().is_some_and(|o| **o == bytes) {
            self.held = Some(now);
            return;
        }
        if self.art.as_ref().is_none_or(|a| **a != bytes) {
            self.id += 1;
            self.art = Some(Arc::new(bytes));
        }
    }

    /// When the old picture has to go if nothing new came.
    fn deadline(&self) -> Instant {
        self.held.unwrap_or(self.changed) + WAIT
    }

    /// The picture to show now.
    pub fn cover(&mut self, now: Instant) -> Cover {
        if let Some(art) = &self.art {
            return Cover::Art(self.id, art.clone());
        }
        if now >= self.deadline() {
            // The player stopped offering it, so if it comes back it is meant.
            self.old = None;
        }
        if self.keep && self.old.is_some() {
            Cover::Wait
        } else {
            Cover::None
        }
    }

    /// The player says nothing is playing. Returns whether to clear the song:
    /// some players do this for a moment between two songs.
    pub fn nothing(&mut self, now: Instant) -> bool {
        let since = *self.gone.get_or_insert(now);
        self.cleared |= now.saturating_duration_since(since) >= GAP;
        self.cleared
    }

    /// Clears the song without the usual wait (its app was turned off).
    pub fn clear_now(&mut self) {
        self.cleared = true;
    }

    /// How long until something here may change without the player saying so.
    pub fn next_check(&self, now: Instant) -> Duration {
        let mut wait = Duration::from_secs(4);
        if self.settling(now) {
            wait = Duration::from_millis(700);
            if self.art.is_none() && self.deadline() > now {
                wait = wait.min(self.deadline() - now);
            }
        }
        if let (Some(since), false) = (self.gone, self.cleared) {
            wait = wait.min((since + GAP).saturating_duration_since(now));
        }
        // Never spin, even if a deadline is due this very moment.
        wait.max(Duration::from_millis(10))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: &[u8] = b"cover a";
    const B: &[u8] = b"cover b";

    /// A player with a made-up clock, read at the times the app would read it.
    struct Script {
        rules: CoverRules,
        start: Instant,
        ms: u64,
        app: &'static str,
        key: u64,
        offer: Option<&'static [u8]>,
        /// Each change of the picture: "a", "b", "wait" or "note", and when.
        log: Vec<(u64, &'static str)>,
    }

    impl Script {
        /// Song 1 with cover A, on for a minute.
        fn new() -> Self {
            let start = Instant::now();
            let mut s = Script {
                rules: CoverRules::new(start),
                start,
                ms: 0,
                app: "Spotify.exe",
                key: 1,
                offer: Some(A),
                log: Vec::new(),
            };
            s.run(60_000);
            assert_eq!(s.log, [(0, "a")]);
            (s.ms, s.start) = (0, s.now());
            s.log.clear();
            s
        }

        fn now(&self) -> Instant {
            self.start + Duration::from_millis(self.ms)
        }

        fn look(&mut self) {
            let now = self.now();
            self.rules.song(self.app, self.key, now);
            if self.rules.wants_art(now) {
                self.rules.offered(self.offer.map(Vec::from), now);
            }
            let seen = match self.rules.cover(now) {
                Cover::None => "note",
                Cover::Wait => "wait",
                Cover::Art(_, b) if *b == A => "a",
                Cover::Art(..) => "b",
            };
            if self.log.last().is_none_or(|l| l.1 != seen) {
                self.log.push((self.ms, seen));
            }
        }

        /// Reads now, then keeps checking back until `ms`.
        fn run(&mut self, ms: u64) {
            self.look();
            loop {
                let wait = self.rules.next_check(self.now()).as_millis() as u64;
                if self.ms + wait > ms {
                    break;
                }
                self.ms += wait;
                self.look();
            }
            self.ms = ms;
        }

        fn song(&mut self, key: u64, offer: Option<&'static [u8]>) -> &mut Self {
            (self.key, self.offer) = (key, offer);
            self
        }
    }

    #[test]
    fn same_album_keeps_the_cover() {
        let mut s = Script::new();
        s.song(2, Some(A)).run(30_000);
        assert_eq!(s.log.len(), 2);
        assert_eq!(s.log[0], (0, "wait"));
        assert!((8000..8700).contains(&s.log[1].0) && s.log[1].1 == "a", "{:?}", s.log);
    }

    #[test]
    fn new_art_at_once() {
        let mut s = Script::new();
        s.song(2, Some(B)).run(30_000);
        assert_eq!(s.log, [(0, "b")]);
    }

    #[test]
    fn new_art_after_a_second() {
        for before in [None, Some(A)] {
            let mut s = Script::new();
            s.song(2, before).run(1000);
            s.song(2, Some(B)).run(30_000);
            assert_eq!(s.log, [(0, "wait"), (1000, "b")]);
        }
    }

    #[test]
    fn new_art_after_three_seconds() {
        // The old cover was there all along: it stays until the new one.
        let mut s = Script::new();
        s.song(2, Some(A)).run(3000);
        s.song(2, Some(B)).run(30_000);
        assert_eq!(s.log, [(0, "wait"), (3000, "b")]);
        // No cover at all: the note after two seconds, then the new cover.
        let mut s = Script::new();
        s.song(2, None).run(3000);
        s.song(2, Some(B)).run(30_000);
        assert_eq!(s.log, [(0, "wait"), (2000, "note"), (3000, "b")]);
    }

    #[test]
    fn no_art() {
        let mut s = Script::new();
        s.song(2, None).run(30_000);
        assert_eq!(s.log, [(0, "wait"), (2000, "note")]);
    }

    #[test]
    fn old_art_offered_briefly_then_nothing() {
        let mut s = Script::new();
        s.song(2, Some(A)).run(1000);
        s.song(2, None).run(30_000);
        assert_eq!(s.log.len(), 2);
        // Two seconds after it was last seen (read every 0.7 s), not ten.
        assert!((2000..=3000).contains(&s.log[1].0) && s.log[1].1 == "note", "{:?}", s.log);
        // Offered again later, it is this song's own.
        s.song(2, Some(A)).run(31_000);
        assert_eq!(s.log[2].1, "a");
    }

    #[test]
    fn a_short_gap_keeps_the_song() {
        let mut s = Script::new();
        assert!(!s.rules.nothing(s.now()));
        s.ms = 1400;
        assert!(!s.rules.nothing(s.now()));
        s.song(2, None).run(2000); // the next song: the old cover is still up
        assert_eq!(s.log, [(1400, "wait")]);
        assert!(!s.rules.nothing(s.now())); // counts from zero again
    }

    #[test]
    fn a_long_gap_clears_the_song() {
        let mut s = Script::new();
        assert!(!s.rules.nothing(s.now()));
        assert_eq!(s.rules.next_check(s.now()), GAP);
        s.ms = 1500;
        assert!(s.rules.nothing(s.now()));
        // The old picture is gone, so it does not come back for a new song,
        // not even while the player still offers it.
        s.song(2, Some(A)).run(3000);
        assert_eq!(s.log, [(1500, "note")]);
        // The same song coming back has its cover at once.
        let mut s = Script::new();
        s.rules.nothing(s.now());
        s.ms = 5000;
        s.rules.nothing(s.now());
        s.run(6000);
        assert_eq!(s.log, [(5000, "a")]);
    }

    #[test]
    fn turning_an_app_off_does_not_wait() {
        let mut s = Script::new();
        s.rules.clear_now();
        assert!(s.rules.nothing(s.now()));
    }

    #[test]
    fn fast_skips() {
        let mut s = Script::new();
        for (i, at) in [500, 1000, 1500, 2000, 2500, 3000].into_iter().enumerate() {
            s.song(i as u64 + 2, None).run(at);
        }
        s.song(9, Some(A)).run(4000); // the late cover is still song 1's
        s.song(9, Some(B)).run(30_000);
        assert_eq!(s.log, [(0, "wait"), (4000, "b")]);
    }

    #[test]
    fn another_player_starts_fresh() {
        let mut s = Script::new();
        s.app = "Chrome";
        s.song(2, None).run(1000);
        s.song(2, Some(A)).run(30_000); // the same picture, but not a late one
        assert_eq!(s.log, [(0, "note"), (1000, "a")]);
    }

    #[test]
    fn checks_back_quickly_only_while_settling() {
        let mut s = Script::new();
        assert_eq!(s.rules.next_check(s.now()), Duration::from_secs(4));
        s.song(2, Some(B)).look();
        assert!(s.rules.next_check(s.now()) <= Duration::from_millis(700));
    }
}
