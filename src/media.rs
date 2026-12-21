//! Reads "now playing" info from Windows' Global System Media Transport Controls.
//!
//! Runs on its own small thread and is event driven: Windows tells us when the
//! track, playback state or timeline changes, so there is no busy polling. A
//! slow safety refresh (every few seconds) catches apps that forget to notify.

use std::{
    collections::hash_map::DefaultHasher,
    hash::{Hash, Hasher},
    sync::{mpsc, Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

use windows::{
    Foundation::TypedEventHandler,
    Media::Control::*,
    Media::MediaPlaybackAutoRepeatMode,
    Storage::Streams::{Buffer, DataReader, InputStreamOptions},
    Win32::Foundation::{HWND, LPARAM, WPARAM},
    Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED},
    Win32::System::SystemInformation::GetSystemTimePreciseAsFileTime,
    Win32::UI::WindowsAndMessaging::PostMessageW,
};

use crate::{
    clock::{Clock, Report},
    config::MAX_APPS,
    cover::{Cover, CoverRules},
};

type Session = GlobalSystemMediaTransportControlsSession;
type Manager = GlobalSystemMediaTransportControlsSessionManager;

#[derive(Clone, Default)]
pub struct Track {
    pub active: bool,
    pub title: String,
    pub artist: String,
    /// Empty when the player doesn't say.
    pub album: String,
    pub playing: bool,
    /// Says it's playing, but the song doesn't move: still loading.
    pub stalled: bool,
    /// Position in seconds at the moment `at` was captured.
    pub pos: f64,
    pub dur: f64,
    pub at: Option<Instant>,
    pub key: u64,
    pub cover: Cover,
    /// Which app is playing (its AppUserModelID, e.g. "Spotify.exe" or "Chrome").
    pub app: String,
    /// The player lets us jump to a position.
    pub can_seek: bool,
    /// Shuffle on/off, or `None` if the player doesn't support it.
    pub shuffle: Option<bool>,
    /// Repeat mode (0 off, 1 one song, 2 all), or `None` if unsupported.
    pub repeat: Option<u8>,
    /// The followed apps currently offering media controls (for switching players).
    pub players: Vec<String>,
    /// Every app currently offering media controls, followed or not.
    pub apps: Vec<String>,
}

impl Track {
    pub fn position(&self) -> f64 {
        let mut p = self.pos;
        if self.playing && !self.stalled {
            if let Some(at) = self.at {
                p += at.elapsed().as_secs_f64();
            }
        }
        if self.dur > 0.0 {
            p.clamp(0.0, self.dur)
        } else {
            p.max(0.0)
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Cmd {
    Toggle,
    Next,
    Prev,
    Shuffle,
    Repeat,
}

enum Msg {
    Refresh,
    Resubscribe,
    Cmd(Cmd),
    /// Jump to this many seconds into the track.
    Seek(f64),
    /// Show this app's media (by app id), or follow Windows' choice (`None`).
    Prefer(Option<String>),
    /// Only ever show these apps, or any app (`None`).
    Follow(Option<Vec<String>>),
}

pub struct Media {
    pub shared: Arc<Mutex<Track>>,
    tx: mpsc::Sender<Msg>,
}

impl Media {
    pub fn command(&self, c: Cmd) {
        let _ = self.tx.send(Msg::Cmd(c));
    }

    pub fn seek(&self, secs: f64) {
        let _ = self.tx.send(Msg::Seek(secs));
    }

    pub fn prefer(&self, app: Option<String>) {
        let _ = self.tx.send(Msg::Prefer(app));
    }

    pub fn follow(&self, apps: Option<Vec<String>>) {
        let _ = self.tx.send(Msg::Follow(apps));
    }
}

/// Starts the media thread. `msg` is posted to `hwnd` whenever the track changes.
/// `follow`: the only apps to show, or `None` for any app.
pub fn start(hwnd: HWND, msg: u32, follow: Option<Vec<String>>) -> Media {
    let shared = Arc::new(Mutex::new(Track::default()));
    let (tx, rx) = mpsc::channel();
    let raw = hwnd.0 as isize;
    let (s2, tx2) = (shared.clone(), tx.clone());
    let _ = thread::Builder::new()
        .name("media".into())
        .stack_size(512 * 1024)
        .spawn(move || worker(raw, msg, s2, tx2, rx, Choice { preferred: None, follow }));
    Media { shared, tx }
}

struct Sub {
    s: Session,
    tokens: [i64; 3],
}

/// Which app to show.
struct Choice {
    /// The player the user picked in the menu.
    preferred: Option<String>,
    /// The only apps allowed on the notch, or `None` for any app.
    follow: Option<Vec<String>>,
}

impl Choice {
    fn allows(&self, app: &str) -> bool {
        self.follow.as_ref().is_none_or(|f| f.iter().any(|a| a == app))
    }

    /// Which of `apps` to show. `current` is Windows' own choice and `shown`
    /// what the notch has now; `playing` is only asked when it matters.
    fn pick(
        &self,
        apps: &[String],
        current: Option<&str>,
        shown: Option<&str>,
        playing: impl Fn(usize) -> bool,
    ) -> Option<usize> {
        let find = |want: Option<&str>| apps.iter().position(|a| Some(a.as_str()) == want && self.allows(a));
        let allowed = || (0..apps.len()).filter(|&i| self.allows(&apps[i]));
        // Windows' choice may be an app the notch leaves out. Then: what plays,
        // what is already shown, or any allowed app, in that order.
        find(self.preferred.as_deref()).or_else(|| find(current)).or_else(|| {
            let shown = find(shown);
            shown.filter(|&i| playing(i)).or_else(|| allowed().find(|&i| playing(i))).or(shown).or(allowed().next())
        })
    }
}

fn worker(
    raw: isize,
    msg: u32,
    shared: Arc<Mutex<Track>>,
    tx: mpsc::Sender<Msg>,
    rx: mpsc::Receiver<Msg>,
    mut choice: Choice,
) {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    let notify = || unsafe {
        let _ = PostMessageW(Some(HWND(raw as *mut _)), msg, WPARAM(0), LPARAM(0));
    };

    let mgr = loop {
        match Manager::RequestAsync().and_then(|op| op.join()) {
            Ok(m) => break m,
            Err(_) => thread::sleep(Duration::from_secs(3)),
        }
    };
    // Re-pick the session when Windows' current one changes or players come and go.
    macro_rules! resub {
        () => {{
            let tx = tx.clone();
            TypedEventHandler::new(move |_, _| {
                let _ = tx.send(Msg::Resubscribe);
                Ok(())
            })
        }};
    }
    let _ = mgr.CurrentSessionChanged(&resub!());
    let _ = mgr.SessionsChanged(&resub!());

    let mut sub: Option<Sub> = None;
    let mut st = Rules { cover: CoverRules::new(Instant::now()), clock: Clock::default() };
    resubscribe(&mgr, &mut sub, &tx, &choice);
    refresh(&mgr, &sub, &mut st, &choice, &shared, &notify);

    loop {
        let wait = st.cover.next_check(Instant::now());
        let wait = st.clock.next_check().map_or(wait, |c| wait.min(c));
        let mut handle = |m: Msg, sub: &mut Option<Sub>| match m {
            Msg::Cmd(c) => run_cmd(sub, c),
            Msg::Seek(secs) => seek(sub, secs),
            Msg::Resubscribe => resubscribe(&mgr, sub, &tx, &choice),
            Msg::Prefer(app) => {
                choice.preferred = app;
                resubscribe(&mgr, sub, &tx, &choice);
            }
            Msg::Follow(apps) => {
                choice.follow = apps;
                resubscribe(&mgr, sub, &tx, &choice);
                if sub.is_none() {
                    st.cover.clear_now();
                }
            }
            Msg::Refresh => {}
        };
        match rx.recv_timeout(wait) {
            Ok(Msg::Refresh) => {
                // Apps often fire several events at once - coalesce them.
                thread::sleep(Duration::from_millis(40));
                while let Ok(m) = rx.try_recv() {
                    handle(m, &mut sub);
                }
            }
            Ok(m) => handle(m, &mut sub),
            Err(mpsc::RecvTimeoutError::Timeout) => {
                // Windows only says when its own choice changes, which can be an
                // app the notch leaves out: look for a better one now and then.
                if choice.follow.is_some() {
                    let best = choose(&mgr, &choice, sub.as_ref()).map(|s| app_id(&s));
                    if best != sub.as_ref().map(|s| app_id(&s.s)) {
                        resubscribe(&mgr, &mut sub, &tx, &choice);
                    }
                }
            }
            Err(_) => break,
        }
        refresh(&mgr, &sub, &mut st, &choice, &shared, &notify);
    }
}

fn run_cmd(sub: &Option<Sub>, c: Cmd) {
    let Some(sub) = sub else { return };
    let s = &sub.s;
    let _ = match c {
        Cmd::Toggle => s.TryTogglePlayPauseAsync(),
        Cmd::Next => s.TrySkipNextAsync(),
        Cmd::Prev => s.TrySkipPreviousAsync(),
        Cmd::Shuffle => {
            let on = s.GetPlaybackInfo().and_then(|i| i.IsShuffleActive()).and_then(|v| v.Value()).unwrap_or(false);
            s.TryChangeShuffleActiveAsync(!on)
        }
        Cmd::Repeat => {
            // Off -> all -> one song -> off, like most players.
            let mode = s.GetPlaybackInfo().and_then(|i| i.AutoRepeatMode()).and_then(|v| v.Value()).unwrap_or_default();
            let next = match mode {
                MediaPlaybackAutoRepeatMode::None => MediaPlaybackAutoRepeatMode::List,
                MediaPlaybackAutoRepeatMode::List => MediaPlaybackAutoRepeatMode::Track,
                _ => MediaPlaybackAutoRepeatMode::None,
            };
            s.TryChangeAutoRepeatModeAsync(next)
        }
    }
    .and_then(|op| op.join());
}

fn seek(sub: &Option<Sub>, secs: f64) {
    let Some(sub) = sub else { return };
    let start = sub.s.GetTimelineProperties().and_then(|t| t.StartTime()).map(|t| t.Duration).unwrap_or(0);
    let ticks = start.saturating_add((secs.max(0.0) * 1e7) as i64);
    let _ = sub.s.TryChangePlaybackPositionAsync(ticks).and_then(|op| op.join());
}

fn app_id(s: &Session) -> String {
    clean_app_id(&s.SourceAppUserModelId().map(|h| h.to_string()).unwrap_or_default())
}

/// An app id as we keep it. `|` separates ids in the settings file; no real
/// id has one.
pub fn clean_app_id(id: &str) -> String {
    clean(&id.replace('|', ""), MAX_APP_ID)
}

fn is_playing(s: &Session) -> bool {
    s.GetPlaybackInfo()
        .and_then(|i| i.PlaybackStatus())
        .is_ok_and(|p| p == GlobalSystemMediaTransportControlsSessionPlaybackStatus::Playing)
}

/// The session to show: the player the user picked if it's still around,
/// otherwise Windows' choice, but never an app the user left out.
fn choose(mgr: &Manager, choice: &Choice, sub: Option<&Sub>) -> Option<Session> {
    let current = mgr.GetCurrentSession().ok();
    if choice.follow.is_none() && choice.preferred.is_none() {
        return current;
    }
    let list: Vec<Session> = mgr.GetSessions().map(|l| l.into_iter().collect()).unwrap_or_default();
    let apps: Vec<String> = list.iter().map(app_id).collect();
    let (cur, shown) = (current.as_ref().map(app_id), sub.map(|s| app_id(&s.s)));
    match choice.pick(&apps, cur.as_deref(), shown.as_deref(), |i| is_playing(&list[i])) {
        // The very session Windows chose, in case its app has several.
        Some(i) if Some(&apps[i]) == cur.as_ref() => current,
        Some(i) => list.into_iter().nth(i),
        None => None,
    }
}

fn resubscribe(mgr: &Manager, sub: &mut Option<Sub>, tx: &mpsc::Sender<Msg>, choice: &Choice) {
    let next = choose(mgr, choice, sub.as_ref());
    if let Some(old) = sub.take() {
        let _ = old.s.RemoveMediaPropertiesChanged(old.tokens[0]);
        let _ = old.s.RemovePlaybackInfoChanged(old.tokens[1]);
        let _ = old.s.RemoveTimelinePropertiesChanged(old.tokens[2]);
    }
    let Some(s) = next else { return };
    macro_rules! handler {
        () => {{
            let tx = tx.clone();
            TypedEventHandler::new(move |_, _| {
                let _ = tx.send(Msg::Refresh);
                Ok(())
            })
        }};
    }
    let t0 = s.MediaPropertiesChanged(&handler!()).unwrap_or(0);
    let t1 = s.PlaybackInfoChanged(&handler!()).unwrap_or(0);
    let t2 = s.TimelinePropertiesChanged(&handler!()).unwrap_or(0);
    *sub = Some(Sub { s, tokens: [t0, t1, t2] });
}

fn refresh(
    mgr: &Manager,
    sub: &Option<Sub>,
    st: &mut Rules,
    choice: &Choice,
    shared: &Arc<Mutex<Track>>,
    notify: &dyn Fn(),
) {
    let mut new = match sub.as_ref().and_then(|s| read(&s.s, st)) {
        Some(t) => t,
        // Possibly just a moment between two songs: leave the last one up.
        None if !st.cover.nothing(Instant::now()) => return,
        None => Track::default(),
    };
    for app in mgr.GetSessions().into_iter().flatten().map(|s| app_id(&s)).filter(|a| !a.is_empty()) {
        if new.players.len() < 16 && choice.allows(&app) && !new.players.contains(&app) {
            new.players.push(app.clone());
        }
        if new.apps.len() < MAX_APPS && !new.apps.contains(&app) {
            new.apps.push(app);
        }
    }
    let mut cur = shared.lock().unwrap();
    let changed = cur.active != new.active
        || cur.key != new.key
        || cur.playing != new.playing
        || cur.stalled != new.stalled
        || !cur.cover.same(&new.cover)
        || (cur.dur - new.dur).abs() > 0.5
        || (cur.position() - new.position()).abs() > 1.5
        || cur.shuffle != new.shuffle
        || cur.repeat != new.repeat
        || cur.can_seek != new.can_seek
        || cur.players != new.players
        || cur.apps != new.apps;
    if changed {
        *cur = new;
        drop(cur);
        notify();
    }
}

/// What has to be remembered between two looks at a player.
struct Rules {
    cover: CoverRules,
    clock: Clock,
}

fn read(s: &Session, st: &mut Rules) -> Option<Track> {
    let props = s.TryGetMediaPropertiesAsync().ok()?.join().ok()?;
    // Everything here comes from whichever app or website is playing, so it is
    // untrusted: clean and cap it before it reaches layout and rendering.
    let title = clean(&props.Title().ok()?.to_string(), MAX_TEXT);
    if title.is_empty() {
        return None;
    }
    let mut artist = clean(&props.Artist().map(|h| h.to_string()).unwrap_or_default(), MAX_TEXT);
    if artist.is_empty() {
        artist = clean(&props.AlbumArtist().map(|h| h.to_string()).unwrap_or_default(), MAX_TEXT);
    }
    let album = clean(&props.AlbumTitle().map(|h| h.to_string()).unwrap_or_default(), MAX_TEXT);
    let app = app_id(s);

    let mut h = DefaultHasher::new();
    (&app, &title, &artist).hash(&mut h);
    let key = h.finish();
    st.cover.song(&app, key, Instant::now());
    if st.cover.wants_art(Instant::now()) {
        st.cover.offered(read_thumb(&props), Instant::now());
    }

    let info = s.GetPlaybackInfo().ok();
    let playing = info
        .as_ref()
        .and_then(|i| i.PlaybackStatus().ok())
        .is_some_and(|p| p == GlobalSystemMediaTransportControlsSessionPlaybackStatus::Playing);
    let controls = info.as_ref().and_then(|i| i.Controls().ok());
    let can = |f: fn(&GlobalSystemMediaTransportControlsSessionPlaybackControls) -> windows::core::Result<bool>| {
        controls.as_ref().and_then(|c| f(c).ok()).unwrap_or(false)
    };
    let shuffle = can(|c| c.IsShuffleEnabled())
        .then(|| info.as_ref().and_then(|i| i.IsShuffleActive().ok()).and_then(|v| v.Value().ok()).unwrap_or(false));
    let repeat = can(|c| c.IsRepeatEnabled()).then(|| {
        match info.as_ref().and_then(|i| i.AutoRepeatMode().ok()).and_then(|v| v.Value().ok()) {
            Some(MediaPlaybackAutoRepeatMode::Track) => 1,
            Some(MediaPlaybackAutoRepeatMode::List) => 2,
            _ => 0,
        }
    });
    let can_seek = can(|c| c.IsPlaybackPositionEnabled());

    let (mut pos, mut dur, mut stalled) = (0.0, 0.0, false);
    if let Ok(tl) = s.GetTimelineProperties() {
        let secs = |d: windows::Foundation::TimeSpan| d.Duration as f64 / 1e7;
        let start = tl.StartTime().map(secs).unwrap_or(0.0);
        dur = tl.EndTime().map(secs).unwrap_or(0.0) - start;
        pos = tl.Position().map(secs).unwrap_or(0.0) - start;
        if let Ok(lu) = tl.LastUpdatedTime() {
            let ft = unsafe { GetSystemTimePreciseAsFileTime() };
            let now = ((ft.dwHighDateTime as i64) << 32) | ft.dwLowDateTime as i64;
            let delta = now.saturating_sub(lu.UniversalTime) as f64 / 1e7;
            if lu.UniversalTime > 0 && (0.0..86_400.0).contains(&delta) {
                let now = now as f64 / 1e7;
                let report = Report { playing, pos, updated: now - delta, now };
                let runs = st.clock.runs(&app, key, report);
                stalled = playing && !runs;
                if runs && dur > 0.0 {
                    pos += delta;
                }
            }
        }
        if dur <= 0.0 {
            dur = 0.0;
            pos = 0.0;
        }
    }

    Some(Track {
        active: true,
        title,
        artist,
        album,
        playing,
        stalled,
        pos,
        dur,
        at: Some(Instant::now()),
        key,
        cover: st.cover.cover(Instant::now()),
        app,
        can_seek: can_seek && dur > 0.0,
        shuffle,
        repeat,
        players: Vec::new(),
        apps: Vec::new(),
    })
}

/// Longest title/artist we keep (characters). Real titles are far shorter.
const MAX_TEXT: usize = 300;
/// Longest app id we keep.
const MAX_APP_ID: usize = 260;
/// Largest cover art file we read. Real covers are a few hundred KB.
const MAX_COVER_BYTES: u64 = 8 * 1024 * 1024;

/// Removes control characters and invisible direction overrides (which can
/// hide or spoof text), collapses whitespace runs and caps the length.
pub fn clean(s: &str, max: usize) -> String {
    let mut out = String::with_capacity(s.len().min(max * 4));
    let mut count = 0;
    let mut last_space = true;
    for c in s.chars() {
        let spoofing = matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{200E}' | '\u{200F}');
        if c.is_control() || spoofing {
            continue;
        }
        if count >= max {
            out.truncate(out.trim_end().len());
            out.push('…');
            break;
        }
        if c.is_whitespace() {
            if last_space {
                continue;
            }
            last_space = true;
            out.push(' ');
        } else {
            last_space = false;
            out.push(c);
        }
        count += 1;
    }
    out.trim_end().to_string()
}

fn read_thumb(props: &GlobalSystemMediaTransportControlsSessionMediaProperties) -> Option<Vec<u8>> {
    let stream = props.Thumbnail().ok()?.OpenReadAsync().ok()?.join().ok()?;
    let size = stream.Size().ok()?;
    if size == 0 || size > MAX_COVER_BYTES {
        return None;
    }
    let size = size as u32;
    let buf = Buffer::Create(size).ok()?;
    let ib = stream.ReadAsync(&buf, size, InputStreamOptions::ReadAhead).ok()?.join().ok()?;
    let n = ib.Length().ok()? as usize;
    let reader = DataReader::FromBuffer(&ib).ok()?;
    let mut v = vec![0u8; n];
    reader.ReadBytes(&mut v).ok()?;
    Some(v)
}

#[cfg(test)]
mod tests {
    use super::{clean, clean_app_id, Choice};

    #[test]
    fn app_ids_survive_the_settings_file() {
        assert_eq!(clean_app_id("a|b\r\nc.exe"), "abc.exe");
        // Cleaning twice changes nothing, so a saved id still matches.
        for id in [" Spotify.exe ", &"x".repeat(5000), "é\u{202E}|=+ y", "Publisher.App_hash!App"] {
            let once = clean_app_id(id);
            assert_eq!(clean_app_id(&once), once);
        }
    }

    const APPS: [&str; 4] = ["Chrome", "Spotify.exe", "vlc.exe", "msedge"];

    /// What the notch shows, with Windows choosing `current` and `on` playing.
    fn pick(
        follow: Option<&[&str]>,
        preferred: Option<&str>,
        current: &str,
        shown: &str,
        on: &[&str],
    ) -> Option<&'static str> {
        let own = |l: &[&str]| l.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let c = Choice { preferred: preferred.map(Into::into), follow: follow.map(own) };
        c.pick(&own(&APPS), Some(current), Some(shown), |i| on.contains(&APPS[i])).map(|i| APPS[i])
    }

    #[test]
    fn follows_windows_by_default() {
        assert_eq!(pick(None, None, "Chrome", "Spotify.exe", &["Spotify.exe"]), Some("Chrome"));
        assert_eq!(pick(None, Some("vlc.exe"), "Chrome", "Chrome", &["Chrome"]), Some("vlc.exe"));
        // The picked player was closed
        assert_eq!(pick(None, Some("gone.exe"), "Chrome", "Chrome", &[]), Some("Chrome"));
    }

    #[test]
    fn apps_left_out_never_take_over() {
        let music = Some(&["Spotify.exe", "vlc.exe"][..]);
        assert_eq!(pick(music, None, "Chrome", "Spotify.exe", &["Chrome", "Spotify.exe"]), Some("Spotify.exe"));
        // Only left-out apps play: the paused music app stays.
        assert_eq!(pick(music, None, "Chrome", "vlc.exe", &["Chrome", "msedge"]), Some("vlc.exe"));
        // Another followed app starts while the shown one is paused.
        assert_eq!(pick(music, None, "Chrome", "vlc.exe", &["Chrome", "Spotify.exe"]), Some("Spotify.exe"));
        // Picked in the menu before it was turned off
        assert_eq!(pick(music, Some("Chrome"), "Chrome", "Chrome", &["Chrome"]), Some("Spotify.exe"));
        // Nothing followed is open, or every app is off.
        assert_eq!(pick(Some(&["foobar.exe"]), None, "Chrome", "Chrome", &["Chrome"]), None);
        assert_eq!(pick(Some(&[]), Some("Chrome"), "Chrome", "Chrome", &["Chrome"]), None);
    }

    #[test]
    fn keeps_normal_titles() {
        assert_eq!(clean("Tu hai kahan", 300), "Tu hai kahan");
        assert_eq!(clean("Mephisto · QUEEN BEE 🎵", 300), "Mephisto · QUEEN BEE 🎵");
        assert_eq!(clean("ミッドナイト", 300), "ミッドナイト");
    }

    #[test]
    fn strips_control_and_spoofing_characters() {
        assert_eq!(clean("bad\u{0}\u{7}name\r\n", 300), "badname");
        // Right-to-left override could make "exe.txt" display as "txt.exe".
        assert_eq!(clean("song\u{202E}txt.exe", 300), "songtxt.exe");
        assert_eq!(clean("a\u{2066}b\u{2069}c\u{200F}", 300), "abc");
    }

    #[test]
    fn collapses_whitespace() {
        assert_eq!(clean("  lots \t of   space  ", 300), "lots of space");
    }

    #[test]
    fn caps_length() {
        let long = "x".repeat(10_000);
        let out = clean(&long, 300);
        assert_eq!(out.chars().count(), 301); // 300 + ellipsis
        assert!(out.ends_with('…'));
    }
}
