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

type Session = GlobalSystemMediaTransportControlsSession;
type Manager = GlobalSystemMediaTransportControlsSessionManager;

#[derive(Clone, Default)]
pub struct Track {
    pub active: bool,
    pub title: String,
    pub artist: String,
    pub playing: bool,
    /// Position in seconds at the moment `at` was captured.
    pub pos: f64,
    pub dur: f64,
    pub at: Option<Instant>,
    pub key: u64,
    pub thumb: Option<Arc<Vec<u8>>>,
    pub thumb_id: u64,
    /// The player offers the previous song's cover: either the new one is late,
    /// or both songs share it. Settled after `ART_SETTLE`.
    pub art_held: bool,
    /// Which app is playing (its AppUserModelID, e.g. "Spotify.exe" or "Chrome").
    pub app: String,
    /// The player lets us jump to a position.
    pub can_seek: bool,
    /// Shuffle on/off, or `None` if the player doesn't support it.
    pub shuffle: Option<bool>,
    /// Repeat mode (0 off, 1 one song, 2 all), or `None` if unsupported.
    pub repeat: Option<u8>,
    /// Every app currently offering media controls (for switching players).
    pub players: Vec<String>,
}

impl Track {
    pub fn position(&self) -> f64 {
        let mut p = self.pos;
        if self.playing {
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
}

/// Starts the media thread. `msg` is posted to `hwnd` whenever the track changes.
pub fn start(hwnd: HWND, msg: u32) -> Media {
    let shared = Arc::new(Mutex::new(Track::default()));
    let (tx, rx) = mpsc::channel();
    let raw = hwnd.0 as isize;
    let (s2, tx2) = (shared.clone(), tx.clone());
    let _ =
        thread::Builder::new().name("media".into()).stack_size(512 * 1024).spawn(move || worker(raw, msg, s2, tx2, rx));
    Media { shared, tx }
}

struct Sub {
    s: Session,
    tokens: [i64; 3],
}

/// How long after a track change we keep re-checking the cover art. Players
/// (Spotify especially) publish the new title first and the new art later.
pub const ART_SETTLE: Duration = Duration::from_secs(8);

struct State {
    last_key: u64,
    thumb: Option<Arc<Vec<u8>>>,
    /// Art of the previous track, so a stale copy isn't shown for the new one.
    prev_thumb: Option<Arc<Vec<u8>>>,
    thumb_id: u64,
    changed_at: Instant,
}

impl Default for State {
    fn default() -> Self {
        Self { last_key: 0, thumb: None, prev_thumb: None, thumb_id: 0, changed_at: Instant::now() - ART_SETTLE }
    }
}

impl State {
    fn settling(&self) -> bool {
        self.changed_at.elapsed() < ART_SETTLE
    }
}

fn worker(raw: isize, msg: u32, shared: Arc<Mutex<Track>>, tx: mpsc::Sender<Msg>, rx: mpsc::Receiver<Msg>) {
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
    let mut st = State::default();
    let mut preferred: Option<String> = None;
    resubscribe(&mgr, &mut sub, &tx, &preferred);
    refresh(&mgr, &sub, &mut st, &shared, &notify);

    loop {
        // Check back quickly while new cover art may still be on its way.
        let wait = if st.settling() { Duration::from_millis(700) } else { Duration::from_secs(4) };
        let mut handle = |m: Msg, sub: &mut Option<Sub>| match m {
            Msg::Cmd(c) => run_cmd(sub, c),
            Msg::Seek(secs) => seek(sub, secs),
            Msg::Resubscribe => resubscribe(&mgr, sub, &tx, &preferred),
            Msg::Prefer(app) => {
                preferred = app;
                resubscribe(&mgr, sub, &tx, &preferred);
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
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(_) => break,
        }
        refresh(&mgr, &sub, &mut st, &shared, &notify);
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
    clean(&s.SourceAppUserModelId().map(|h| h.to_string()).unwrap_or_default(), MAX_APP_ID)
}

fn resubscribe(mgr: &Manager, sub: &mut Option<Sub>, tx: &mpsc::Sender<Msg>, preferred: &Option<String>) {
    if let Some(old) = sub.take() {
        let _ = old.s.RemoveMediaPropertiesChanged(old.tokens[0]);
        let _ = old.s.RemovePlaybackInfoChanged(old.tokens[1]);
        let _ = old.s.RemoveTimelinePropertiesChanged(old.tokens[2]);
    }
    // The player the user picked, if it's still around; otherwise Windows' choice.
    let picked = preferred.as_ref().and_then(|want| mgr.GetSessions().ok()?.into_iter().find(|s| &app_id(s) == want));
    let Some(s) = picked.or_else(|| mgr.GetCurrentSession().ok()) else { return };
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

fn refresh(mgr: &Manager, sub: &Option<Sub>, st: &mut State, shared: &Arc<Mutex<Track>>, notify: &dyn Fn()) {
    let mut new = sub.as_ref().and_then(|s| read(&s.s, st)).unwrap_or_default();
    new.players = mgr
        .GetSessions()
        .map(|list| list.into_iter().map(|s| app_id(&s)).filter(|a| !a.is_empty()).take(16).collect())
        .unwrap_or_default();
    let mut cur = shared.lock().unwrap();
    let changed = cur.active != new.active
        || cur.key != new.key
        || cur.playing != new.playing
        || cur.thumb_id != new.thumb_id
        || cur.art_held != new.art_held
        || (cur.dur - new.dur).abs() > 0.5
        || (cur.position() - new.position()).abs() > 1.5
        || cur.shuffle != new.shuffle
        || cur.repeat != new.repeat
        || cur.can_seek != new.can_seek
        || cur.players != new.players;
    if changed {
        *cur = new;
        drop(cur);
        notify();
    }
}

fn read(s: &Session, st: &mut State) -> Option<Track> {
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
    let app = app_id(s);

    let mut h = DefaultHasher::new();
    (&app, &title, &artist).hash(&mut h);
    let key = h.finish();
    if key != st.last_key {
        st.last_key = key;
        st.prev_thumb = st.thumb.take().or(st.prev_thumb.take());
        st.changed_at = Instant::now();
    }
    // Right after a change, keep re-reading the art: the first copy is often
    // still the previous song's. Afterwards, only read it if we have none.
    let settling = st.settling();
    let mut art_held = false;
    if settling || st.thumb.is_none() {
        if let Some(b) = read_thumb(&props) {
            let same_as_current = st.thumb.as_ref().is_some_and(|t| **t == b);
            // Two songs from the same album share art, so a match with the
            // previous track is only trusted once the settle window is over.
            let stale = settling && st.prev_thumb.as_ref().is_some_and(|t| **t == b);
            art_held = stale && st.thumb.is_none();
            if !same_as_current && !stale {
                st.thumb_id += 1;
                st.thumb = Some(Arc::new(b));
            }
        }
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

    let (mut pos, mut dur) = (0.0, 0.0);
    if let Ok(tl) = s.GetTimelineProperties() {
        let secs = |d: windows::Foundation::TimeSpan| d.Duration as f64 / 1e7;
        let start = tl.StartTime().map(secs).unwrap_or(0.0);
        dur = tl.EndTime().map(secs).unwrap_or(0.0) - start;
        pos = tl.Position().map(secs).unwrap_or(0.0) - start;
        if playing && dur > 0.0 {
            if let Ok(lu) = tl.LastUpdatedTime() {
                let ft = unsafe { GetSystemTimePreciseAsFileTime() };
                let now = ((ft.dwHighDateTime as i64) << 32) | ft.dwLowDateTime as i64;
                let delta = now.saturating_sub(lu.UniversalTime) as f64 / 1e7;
                if lu.UniversalTime > 0 && (0.0..86_400.0).contains(&delta) {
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
        playing,
        pos,
        dur,
        at: Some(Instant::now()),
        key,
        thumb_id: if st.thumb.is_some() { st.thumb_id } else { 0 },
        thumb: st.thumb.clone(),
        art_held,
        app,
        can_seek: can_seek && dur > 0.0,
        shuffle,
        repeat,
        players: Vec::new(),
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
fn clean(s: &str, max: usize) -> String {
    let mut out = String::with_capacity(s.len().min(max * 4));
    let mut count = 0;
    let mut last_space = true;
    for c in s.chars() {
        let spoofing = matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{200E}' | '\u{200F}');
        if c.is_control() || spoofing {
            continue;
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
        if count >= max {
            out.push('…');
            break;
        }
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
    use super::clean;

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
