//! The notch window: a per-pixel-alpha layered window rendered with Direct2D.
//!
//! Performance notes
//! * Rendering is software Direct2D into a small DIB, pushed with
//!   `UpdateLayeredWindow`. No GPU device, no swap chain, tiny footprint.
//! * The animation timer only runs while something is actually moving. When the
//!   notch is still, the process sleeps with zero CPU and trims its working set.
//! * Transparent pixels are click-through, so the notch never blocks the apps
//!   underneath it.

use std::{ptr::null_mut, time::Instant};

use windows_numerics::{Matrix3x2, Vector2};

use windows::{
    core::*,
    Win32::Foundation::*,
    Win32::Graphics::{
        Direct2D::{Common::*, *},
        DirectWrite::*,
        Gdi::*,
    },
    Win32::UI::Input::KeyboardAndMouse::{TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT},
    Win32::UI::WindowsAndMessaging::*,
};

use crate::{
    anim::{clamp01, ease, lerp, part, reduced, Fade, Spring},
    audio::Meter,
    change::{Change, COVER_DELAY, COVER_MS},
    config::{Config, HINT_CLICKS},
    cover::Cover,
    gfx::*,
    hints::VolumeLine,
    media::{Cmd, Track},
    strip::{self, STRIP},
    tuck,
    wave::{Look, Wave},
};

pub const T_ANIM: usize = 1;
/// Posted by the frame clock once per display refresh while animating.
pub const WM_APP_FRAME: u32 = WM_APP + 4;

/// Paces animation frames to the display's refresh (via DWM) instead of the
/// coarse Windows timer, which only fires every ~16-32 ms and looks choppy.
/// Mode 0 = stopped (the thread sleeps), 1 = 60 fps for motion, 2 = 30 fps for
/// the always-running bars and scrolling title (keeps idle CPU low), 3 = the
/// notch is gone and the thread ends.
pub struct FrameClock {
    mode: std::sync::atomic::AtomicU8,
    pub pending: std::sync::atomic::AtomicBool,
    lock: std::sync::Mutex<()>,
    wake: std::sync::Condvar,
}

impl FrameClock {
    pub fn start(hwnd: HWND, msg: u32) -> std::sync::Arc<Self> {
        use std::sync::atomic::Ordering::*;
        let c = std::sync::Arc::new(FrameClock {
            mode: Default::default(),
            pending: Default::default(),
            lock: std::sync::Mutex::new(()),
            wake: std::sync::Condvar::new(),
        });
        let (c2, raw) = (c.clone(), hwnd.0 as isize);
        let _ = std::thread::Builder::new().name("frames".into()).stack_size(64 * 1024).spawn(move || {
            let mut last = Instant::now();
            loop {
                let mode = c2.mode.load(Acquire);
                if mode == 3 {
                    return;
                }
                if mode == 0 {
                    let guard = c2.lock.lock().unwrap();
                    let _guard = c2.wake.wait_while(guard, |_| c2.mode.load(Acquire) == 0).unwrap();
                    continue;
                }
                // Sleep until shortly before the frame is due, then wait for the
                // display's next refresh so frames land evenly on vsync.
                let min_us: u64 = if mode == 1 { 15_500 } else { 31_500 };
                let early = std::time::Duration::from_micros(min_us.saturating_sub(7_000));
                let since = last.elapsed();
                if since < early {
                    std::thread::sleep(early - since);
                }
                if unsafe { windows::Win32::Graphics::Dwm::DwmFlush() }.is_err() {
                    std::thread::sleep(std::time::Duration::from_millis(8));
                }
                if last.elapsed() < std::time::Duration::from_micros(min_us) {
                    continue;
                }
                // Only one frame in flight: if the UI is busy, skip rather than queue
                // (but re-send if one seems lost, so animation can never stall).
                let lost = last.elapsed() > std::time::Duration::from_millis(250);
                if !c2.pending.swap(true, AcqRel) || lost {
                    last = Instant::now();
                    let _ = unsafe { PostMessageW(Some(HWND(raw as *mut _)), msg, WPARAM(0), LPARAM(0)) };
                }
            }
        });
        c
    }

    pub fn set(&self, mode: u8) {
        use std::sync::atomic::Ordering::*;
        if self.mode.swap(mode, AcqRel) != mode && mode != 0 {
            let _g = self.lock.lock().unwrap();
            self.wake.notify_all();
        }
    }
}
pub const T_TRIM: usize = 3;
/// Waits to tuck, and reads the pointer while tucked. See `Notch::arm_tuck`.
pub const T_TUCK: usize = 6;

// Logical (96-dpi, 100%) geometry.
const IDLE: (f32, f32) = (130.0, 30.0);
const COLLAPSED: (f32, f32) = (310.0, 38.0);
/// Extra length the collapsed notch grows by when hovered with expand-on-hover
/// off: the song name turns into a timeline and buttons pop out at its sides.
const DRAWER_W: f32 = 90.0;
/// The drawer's buttons only respond after it has been fully open this long,
/// so a quick pass of the mouse can't trigger anything by accident.
const DRAWER_ARM_SECS: f32 = 0.25;
const EXPANDED: (f32, f32) = (420.0, 150.0);
const EAR: f32 = 12.0;
const WIN_W: f32 = EXPANDED.0 + EAR * 2.0 + 8.0;
const WIN_H: f32 = EXPANDED.1 + 16.0;
const COL_TEXT_W: f32 = 227.0;
const EXP_TITLE_W: f32 = 178.0;
const EXP_ARTIST_W: f32 = 178.0;
/// Live level history (newest first) that feeds the visualizer.
const HIST: usize = 64;
/// How long the notch peeks open when a new song starts.
const PEEK_SECS: f32 = 3.5;
/// How long the pointer has to be on the notch to open it, and off it to close it.
const ENTER: std::time::Duration = std::time::Duration::from_millis(120);
const LEAVE: std::time::Duration = std::time::Duration::from_millis(350);
/// How long the song name shows before the visualizer takes over.
const NAME_SECS: f32 = 4.0;
const MARQUEE_GAP: f32 = 40.0;
/// How many made-up songs `play_demo` knows.
pub const DEMO_SONGS: usize = 3;
/// Horizontal drag distance (logical px) that counts as a skip.
const SWIPE_SKIP: f32 = 48.0;
/// Side A colors: paper for text, a warm grey for quieter text, signal orange.
const PAPER: u32 = 0xefe7da;
const GREY: u32 = 0xa89c8b;
/// The turning mark on labels too light for paper white.
const INK: u32 = 0x12100e;
const ORANGE: [f32; 3] = [1.0, 0.353, 0.212];
/// How often the open player's timeline row is redrawn when nothing else moves.
/// Its playhead takes about a second per pixel, so more would show nothing new.
const TIMELINE_SECS: f32 = 0.06;
/// The equalizer's end of the closed bar (logical px): pointing here doesn't
/// open the player, so it can be clicked to mute.
const EQ_W: f32 = 38.0;
/// How long hints take to come and go.
const HINT_IN_MS: f32 = 140.0;
const HINT_OUT_MS: f32 = 100.0;
/// With reduced motion a new size fades in over this long.
const DIP_MS: f32 = 150.0;

type Pen<'a> = crate::gfx::Pen<'a, Fonts>;

#[derive(Clone)]
struct Fonts {
    col_b: IDWriteTextFormat,
    col: IDWriteTextFormat,
    exp_title: IDWriteTextFormat,
    exp_artist: IDWriteTextFormat,
    small: IDWriteTextFormat,
    glyph: IDWriteTextFormat,
}

#[derive(Default)]
struct Layouts {
    title: Option<Text>,
    artist: Option<Text>,
    prev_title: Option<Text>,
    exp_title: Option<Text>,
    exp_artist: Option<Text>,
    prev_exp_title: Option<Text>,
    prev_exp_artist: Option<Text>,
}

impl Layouts {
    fn total(&self) -> f32 {
        self.title.as_ref().map_or(0.0, |t| t.w) + self.artist.as_ref().map_or(0.0, |t| t.w)
    }
}

/// The mark on the record's label that shows it turning. It is put into the
/// bitmap by hand, over a saved copy of what's under it, because it moves on
/// every frame and drawing the record and cover again costs far more.
struct Mark {
    /// The label's center and the record's size (logical px).
    c: Vector2,
    r: f32,
    /// Where the cover ends: left of it the mark is hidden.
    edge: f32,
    alpha: f32,
    color: u32,
    /// The pixels around it, without the mark.
    area: RECT,
    under: Vec<u8>,
}

/// How a picture came onto the screen.
#[derive(Clone, Copy, PartialEq)]
enum Arrival {
    /// Fully there.
    Done,
    /// On the closed bar it crossfades with the one below, by `cover_fade`.
    Crossfade,
    /// On the open player it fades in over the one below, from this moment.
    Over(Instant),
}

/// A cover, or the music note when there are no pixels.
struct Picture {
    px: Option<(Vec<u8>, u32)>,
    bmp: Option<ID2D1Bitmap>,
    /// Its edges are nearly black.
    dark_edge: bool,
    arrival: Arrival,
}

impl Picture {
    fn new(px: Option<(Vec<u8>, u32)>, arrival: Arrival) -> Self {
        let dark_edge = px.as_ref().is_some_and(|(px, n)| has_dark_edge(px, *n));
        Self { px, bmp: None, dark_edge, arrival }
    }
}

/// A short overlay shown over the notch's content after an action.
#[derive(Clone, Copy)]
pub enum Hud {
    /// Volume level (0..1) after scrolling.
    Volume(f32),
    /// Mute state after clicking the visualizer: true = now muted.
    Mute(bool),
}

/// What a mouse click on the notch asks for.
#[derive(Default)]
pub struct Click {
    pub cmd: Option<Cmd>,
    /// A drag of the notch ended (save the new position).
    pub dragged: bool,
    /// Jump to this many seconds into the song.
    pub seek: Option<f64>,
    /// Bring the playing app's window to the front.
    pub focus: bool,
    /// Mute / unmute the playing app.
    pub mute: bool,
}

struct Drag {
    cursor: POINT,
    /// Screen position of the collapsed pill's top-left corner at drag start.
    pill: (f32, f32),
}

pub struct Notch {
    pub hwnd: HWND,
    // surface
    memdc: HDC,
    dib: HBITMAP,
    old_bmp: HGDIOBJ,
    bits: *mut u8,
    dib_w: i32,
    dib_h: i32,
    size: (i32, i32),
    pos: (i32, i32),
    /// The screen the notch is on. Asking Windows every time would be slow.
    mon: Mon,
    /// Part of the surface currently shown as the window (x0, y0, x1, y1), physical px.
    shown: (i32, i32, i32, i32),
    eq_rect: D2D_RECT_F,
    k: f32,
    /// Which screen edges the pill touches, and whether it grows upward
    /// (when it sits in the lower half of the screen).
    e_top: bool,
    e_bottom: bool,
    e_left: bool,
    e_right: bool,
    grow_up: bool,
    rt: Option<ID2D1DCRenderTarget>,
    brush: Option<ID2D1SolidColorBrush>,
    fonts: Option<Fonts>,
    lay: Layouts,
    // media
    pub track: Track,
    cover_thumb_id: u64,
    /// The cover has to be decoded again for a new size.
    cover_stale: bool,
    /// This song's picture, above any it is still fading in over. Never empty.
    pictures: Vec<Picture>,
    /// The record's label: the cover's main color, or the accent without one.
    label: Option<[f32; 3]>,
    prev_label: [f32; 3],
    /// The open player's song change.
    swap: Change,
    /// The last song's waveform and seed, while the timeline runs back.
    old_wave: Option<(Look, f32)>,
    /// When the song started, until it has shown its picture.
    new_song: Option<Instant>,
    /// The moment this frame shows.
    now: Instant,
    /// Reduced motion: since when the new size has been fading in.
    dip: Option<Instant>,
    palette: [[f32; 3]; 3],
    palette_target: [[f32; 3]; 3],
    /// Buttons and the timeline use the cover's colors instead of the orange.
    cover_accent: bool,
    wave: Wave,
    wave_seed: f32,
    /// Record rotation (radians) while the player is open and playing.
    spin: f32,
    // audio + visualizer
    meter: Meter,
    has_meter: bool,
    level: f32,
    hist: [f32; HIST],
    viz: Spring,
    name_until: Option<Instant>,
    phase: f32,
    viz_rect: D2D_RECT_F,
    partial_viz: bool,
    /// Scrolling-title frame: only the text strip (and mini bars) are repainted.
    partial_text: bool,
    text_rect: D2D_RECT_F,
    text_band: D2D_RECT_F,
    /// Open player at rest: only the record's label and the timeline row move.
    partial_open: bool,
    mark: Option<Mark>,
    row_rect: D2D_RECT_F,
    row_due: bool,
    row_at: Instant,
    /// Something changed since the last frame, so the next one draws it all.
    redraw_all: bool,
    // swipe-to-skip (locked + no hover-expand)
    swipe: Spring,
    // overlay (volume level / play-pause feedback)
    hud: Spring,
    hud_kind: Hud,
    hud_until: Option<Instant>,
    swiping: bool,
    swipe_dx: f32,
    // drawing origin of the bound sub-rectangle, and the current content shift
    org: (f32, f32),
    cur_dx: f32,
    // hints
    arrow: Fade,
    speaker: Fade,
    volume_line: VolumeLine,
    /// The volume line was just shown: the app has to remember that.
    pub hint_shown: bool,
    /// The pointer is on the closed bar's equalizer.
    in_eq: bool,
    /// The speaker is about to show, so the app has to look up `muted`.
    pub want_mute: bool,
    pub muted: bool,
    // animation
    w: Spring,
    h: Spring,
    expand: Spring,
    presence: Spring,
    vis: Spring,
    change: Spring,
    cover_fade: Spring,
    play: Spring,
    eq_phase: [f32; 4],
    eq: [f32; 4],
    marquee: f32,
    marquee_pause: f32,
    timer_ms: u32,
    last: Instant,
    // input
    hover: bool,
    hover_pending: Option<(bool, Instant)>,
    pub force_hover: Option<bool>,
    mouse: Option<(f32, f32)>,
    tracking: bool,
    pressed: Option<Cmd>,
    pressed_cover: bool,
    pressed_viz: bool,
    viz_hit: Option<D2D_RECT_F>,
    /// Hover drawer (controls + track slider) when expand-on-hover is off.
    drawer: Spring,
    drawer_ready: Option<Instant>,
    scrubbing: bool,
    scrub_frac: f32,
    cover_hit: Option<D2D_RECT_F>,
    /// Timeline hit area plus the x range the playhead moves across.
    timeline_hit: Option<(D2D_RECT_F, f32, f32)>,
    peek_until: Option<Instant>,
    // tucking over maximized windows
    /// How tucked it looks: 0 = the bar or the player, 1 = the strip.
    tuck: Spring,
    /// What lies under the bar.
    under: tuck::Cover,
    /// `under` said to tuck when the targets were last set.
    covered: bool,
    /// It is the strip, or on its way there. The mouse goes through it, so it
    /// is read on a timer by `rest`.
    tucked: bool,
    rest: Option<tuck::Rest>,
    /// The pointer woke the bar and hasn't opened it yet.
    awake: bool,
    /// Opened from just beside the bar, where no mouse messages arrive.
    beside: bool,
    /// Windows said the pointer left, but it is still here.
    doubt: bool,
    /// Our menu is open and has the mouse: stay as it is until it closes.
    held: bool,
    /// The pointer left the bar: don't tuck before this.
    stay_until: Option<Instant>,
    tuck_ms: u32,
    /// Shown before the player confirmed it: until when, and what it last said.
    guessed: Option<(Instant, Track)>,
    /// Where the strip's playhead was drawn. `None` draws the strip again.
    strip_head: Option<Option<i32>>,
    // small icon of the playing app on the cover
    badge_app: String,
    badge_px: Option<(Vec<u8>, u32)>,
    badge: Option<ID2D1Bitmap>,
    drag: Option<Drag>,
    pub dragging: bool,
    buttons: Vec<(Cmd, D2D_RECT_F)>,
    pub hidden: bool,
    clock: std::sync::Arc<FrameClock>,
    /// A fullscreen app covers our monitor: stay out of its way entirely.
    suppressed: bool,
    /// Whether the window is actually shown (ShowWindow state).
    win_shown: bool,
    anim_bars: bool,
    /// A pretend screen (the welcome tour's stage) to live on instead of a real
    /// monitor. Its bars move by themselves rather than to the system's sound.
    pub stage: Option<Mon>,
}

impl Notch {
    pub fn new(hwnd: HWND) -> Self {
        Self {
            hwnd,
            memdc: unsafe { CreateCompatibleDC(None) },
            dib: HBITMAP::default(),
            old_bmp: HGDIOBJ::default(),
            bits: null_mut(),
            dib_w: 0,
            dib_h: 0,
            size: (0, 0),
            pos: (0, 0),
            mon: Mon::default(),
            shown: (0, 0, 0, 0),
            eq_rect: D2D_RECT_F::default(),
            k: 1.0,
            e_top: true,
            e_bottom: false,
            e_left: false,
            e_right: false,
            grow_up: false,
            rt: None,
            brush: None,
            fonts: None,
            lay: Layouts::default(),
            track: Track::default(),
            cover_thumb_id: 0,
            cover_stale: false,
            pictures: vec![Picture::new(None, Arrival::Done)],
            label: None,
            prev_label: ORANGE,
            swap: Change::new(),
            old_wave: None,
            new_song: None,
            now: Instant::now(),
            dip: None,
            palette: [DEFAULT_ACCENT; 3],
            palette_target: [DEFAULT_ACCENT; 3],
            cover_accent: false,
            wave: Wave::new(),
            wave_seed: 0.0,
            spin: 0.0,
            meter: Meter::new(),
            has_meter: false,
            level: 0.0,
            hist: [0.0; HIST],
            viz: Spring::fade(0.0, 70.0),
            name_until: None,
            phase: 0.0,
            viz_rect: D2D_RECT_F::default(),
            partial_viz: false,
            partial_text: false,
            text_rect: D2D_RECT_F::default(),
            text_band: D2D_RECT_F::default(),
            partial_open: false,
            mark: None,
            row_rect: D2D_RECT_F::default(),
            row_due: false,
            row_at: Instant::now(),
            redraw_all: true,
            swipe: Spring::new(0.0, 240.0),
            hud: Spring::fade(0.0, 200.0),
            hud_kind: Hud::Volume(0.0),
            hud_until: None,
            swiping: false,
            swipe_dx: 0.0,
            org: (0.0, 0.0),
            cur_dx: 0.0,
            arrow: Fade::new(0.0),
            speaker: Fade::new(0.0),
            volume_line: VolumeLine::new(),
            hint_shown: false,
            in_eq: false,
            want_mute: false,
            muted: false,
            w: Spring::px(IDLE.0, 170.0),
            h: Spring::px(IDLE.1, 170.0),
            expand: Spring::new(0.0, 160.0),
            presence: Spring::fade(0.0, 120.0),
            vis: Spring::fade(1.0, 120.0),
            change: Spring::fade(1.0, 90.0),
            cover_fade: Spring::fade(1.0, 90.0),
            play: Spring::fade(0.0, 140.0),
            eq_phase: [0.3, 1.7, 2.9, 4.4],
            eq: [0.2; 4],
            marquee: 0.0,
            marquee_pause: 1.5,
            timer_ms: 0,
            last: Instant::now(),
            hover: false,
            hover_pending: None,
            force_hover: None,
            mouse: None,
            tracking: false,
            pressed: None,
            pressed_cover: false,
            pressed_viz: false,
            viz_hit: None,
            drawer: Spring::new(0.0, 170.0),
            drawer_ready: None,
            scrubbing: false,
            scrub_frac: 0.0,
            cover_hit: None,
            timeline_hit: None,
            peek_until: None,
            tuck: Spring::new(0.0, 170.0),
            under: tuck::Cover::default(),
            covered: false,
            tucked: false,
            rest: None,
            awake: false,
            beside: false,
            doubt: false,
            held: false,
            stay_until: None,
            tuck_ms: 0,
            guessed: None,
            strip_head: None,
            badge_app: String::new(),
            badge_px: None,
            badge: None,
            drag: None,
            dragging: false,
            buttons: Vec::new(),
            hidden: false,
            clock: FrameClock::start(hwnd, WM_APP_FRAME),
            suppressed: false,
            win_shown: false,
            anim_bars: true,
            stage: None,
        }
    }

    // ------------------------------------------------------------- placement

    /// The screen the notch is on.
    pub fn screen(&self) -> &Mon {
        &self.mon
    }

    pub fn reposition(&mut self, cfg: &Config) {
        let mon = self.stage.clone().unwrap_or_else(|| pick_monitor(cfg));
        let k = mon.dpi as f32 / 96.0 * cfg.scale as f32 / 100.0;
        if (k - self.k).abs() > 0.01 {
            self.k = k;
            self.drop_old_pictures(self.pictures.len() - 1);
            self.cover_stale = true; // re-decode at the new resolution
        }
        let w = (WIN_W * k).ceil() as i32;
        let h = (WIN_H * k).ceil() as i32;
        let ear = (EAR * k) as i32;
        let r = mon.rect;
        let mon_h = r.bottom - r.top;
        let coll_h = (COLLAPSED.1 * k).round() as i32;
        let y_off = cfg.y_off.clamp(0, (mon_h - coll_h).max(0));
        let x = match cfg.anchor {
            0 => r.left + cfg.x_off - ear,
            2 => r.right - cfg.x_off - w + ear,
            _ => r.left + (r.right - r.left) / 2 + cfg.x_off - w / 2,
        };
        self.e_top = y_off <= 0;
        self.e_bottom = y_off >= mon_h - coll_h;
        self.e_left = cfg.anchor == 0 && cfg.x_off <= 0;
        self.e_right = cfg.anchor == 2 && cfg.x_off <= 0;
        // In the lower half of the screen, expand upward so it never leaves the screen.
        self.grow_up = !self.e_top && (y_off + coll_h / 2) > mon_h / 2;
        let top = if self.grow_up {
            r.top + y_off - ((self.grow_line() - COLLAPSED.1) * k).round() as i32
        } else {
            r.top + y_off
        };
        self.size = (w, h);
        self.pos = (x, top);
        self.mon = mon;
    }

    /// Surface y (logical) that the pill's bottom edge sits on when growing upward.
    fn grow_line(&self) -> f32 {
        WIN_H - if self.e_bottom { 0.0 } else { 2.0 }
    }

    fn floating(&self) -> bool {
        !(self.e_top || self.e_bottom || self.e_left || self.e_right)
    }

    fn pill_rect(&self, cfg: &Config) -> D2D_RECT_F {
        let r = self.pill_at(cfg, (self.w.value, self.h.value));
        let t = self.tuck.value;
        if t <= 0.0 {
            return r;
        }
        // Ends up on whole pixels, without a jump on the way there.
        let (from, to, k) = (self.pill_at(cfg, STRIP), self.strip_rect(cfg), self.k);
        let toward = |v: f32, from: f32, to: i32| v + (to as f32 / k - from) * t;
        D2D_RECT_F {
            left: toward(r.left, from.left, to.left),
            top: toward(r.top, from.top, to.top),
            right: toward(r.right, from.right, to.right),
            bottom: toward(r.bottom, from.bottom, to.bottom),
        }
    }

    /// Where the strip is on the surface, in its pixels.
    fn strip_rect(&self, cfg: &Config) -> RECT {
        let k = self.k;
        let keep = if self.e_bottom {
            strip::Keep::Bottom((self.mon.rect.bottom - self.pos.1).min(self.size.1))
        } else if self.grow_up {
            strip::Keep::Bottom((self.grow_line() * k).round() as i32)
        } else if self.e_top {
            strip::Keep::Top(0)
        } else {
            strip::Keep::Top((2.0 * k).round() as i32)
        };
        strip::place(k, cfg.anchor, self.size.0, (EAR * k) as i32, keep)
    }

    /// Where the notch is on the surface at a given size (logical px).
    fn pill_at(&self, cfg: &Config, (pw, ph): (f32, f32)) -> D2D_RECT_F {
        let x = match cfg.anchor {
            0 => EAR,
            2 => WIN_W - EAR - pw,
            _ => (WIN_W - pw) / 2.0,
        };
        let y = if self.grow_up {
            self.grow_line() - ph
        } else if self.e_top {
            0.0
        } else {
            2.0
        };
        rect(x, y, pw, ph)
    }

    // ------------------------------------------------------------- state

    pub fn update_targets(&mut self, cfg: &Config) {
        let has = self.track.active;
        let hover = self.force_hover.unwrap_or(self.hover);
        let now = Instant::now();
        self.covered = self.under.tucked(now);
        let away = self.covered && if self.held { self.tucked } else { !self.in_use(cfg, now) };
        // The strip stays a strip while it fades out after the music.
        let was = self.tucked;
        self.set_tucked(away && (has || self.tucked), now);
        let tucked = self.tucked;
        let peeking = self.peek_until.is_some_and(|t| Instant::now() < t);
        let scrub_full = self.scrubbing && self.expand.value > 0.5;
        let exp = has && !tucked && !self.dragging && ((hover && cfg.expand_on_hover) || peeking || scrub_full);
        // Expand-on-hover off: hovering opens a small drawer instead.
        let drawer = has && !exp && !tucked && !self.dragging && !cfg.expand_on_hover && (hover || self.scrubbing);
        self.drawer.target = if drawer { 1.0 } else { 0.0 };
        if !drawer {
            self.drawer_ready = None;
        }
        self.presence.target = if has { 1.0 } else { 0.0 };
        self.expand.target = if exp { 1.0 } else { 0.0 };
        self.tuck.target = if tucked { 1.0 } else { 0.0 };
        let (tw, th) = if tucked {
            STRIP
        } else if exp {
            EXPANDED
        } else if drawer {
            (COLLAPSED.0 + DRAWER_W, COLLAPSED.1)
        } else if has {
            COLLAPSED
        } else {
            IDLE
        };
        if reduced() && (tw, th) != (self.w.target, self.h.target) {
            self.dip = Some(Instant::now());
        }
        self.w.target = tw;
        self.h.target = th;
        self.vis.target = if !has && (cfg.hide_when_idle || away) { 0.0 } else { 1.0 };
        self.play.target = if has && self.track.playing { 1.0 } else { 0.0 };
        let name_time = self.name_until.is_some_and(|t| Instant::now() < t);
        let viz = has && self.track.playing && cfg.idle_view == 1 && !name_time;
        self.viz.target = if viz { 1.0 } else { 0.0 };
        if (tucked || was) && !self.win_shown {
            // While hidden it doesn't have to morph from or into the strip.
            for s in [&mut self.w, &mut self.h, &mut self.expand, &mut self.drawer, &mut self.tuck] {
                s.snap();
            }
        }
        self.arm_tuck(now);
        self.kick();
    }

    // ------------------------------------------------------------- tucking

    /// The closed bar and its screen, in screen pixels.
    pub fn bar_on_screen(&self, cfg: &Config) -> (RECT, RECT) {
        let (x, y) = self.collapsed_origin(cfg);
        let (w, h) = (COLLAPSED.0 * self.k, COLLAPSED.1 * self.k);
        let bar = RECT {
            left: x.round() as i32,
            top: y.round() as i32,
            right: (x + w).round() as i32,
            bottom: (y + h).round() as i32,
        };
        (bar, self.mon.rect)
    }

    /// The area that wakes the strip, in screen pixels.
    fn wake_area(&self, cfg: &Config) -> RECT {
        let (r, (x, y)) = (self.strip_rect(cfg), self.pos);
        // Without a screen edge to stop the pointer it is harder to hit.
        let more = if self.floating() { (4.0 * self.k).round() as i32 } else { 0 };
        RECT { left: x + r.left, top: y + r.top - more, right: x + r.right, bottom: y + r.bottom + more }
    }

    /// What was found under the bar when the notch started to look.
    pub fn start_tuck(&mut self, covered: bool, cfg: &Config) {
        self.under.start(covered, Instant::now());
        self.update_targets(cfg);
    }

    /// What is under the bar now.
    pub fn windows_changed(&mut self, covered: bool, cfg: &Config) {
        let now = Instant::now();
        self.under.set(covered, now);
        if self.under.tucked(now) != self.covered {
            self.update_targets(cfg);
        } else {
            self.arm_tuck(now);
        }
    }

    /// Back to the bar at once, whatever is under it.
    pub fn untuck(&mut self, cfg: &Config) {
        self.under = tuck::Cover::default();
        (self.awake, self.rest, self.stay_until) = (false, None, None);
        if std::mem::take(&mut self.doubt) {
            self.mouse_leave(cfg, None);
        }
        self.update_targets(cfg);
    }

    /// Our menu opens (or has closed).
    pub fn hold(&mut self, on: bool, cfg: &Config) {
        self.held = on;
        if !on {
            self.update_targets(cfg);
        }
    }

    /// A maximized or split-screen window is under the bar.
    pub fn is_covered(&self) -> bool {
        self.covered
    }

    /// Whether something keeps it from tucking.
    fn in_use(&self, cfg: &Config, now: Instant) -> bool {
        self.force_hover.unwrap_or(self.hover)
            || self.awake
            || self.drag.is_some()
            || self.scrubbing
            || self.hud_until.is_some()
            || self.stay_until.is_some_and(|t| now < t)
            || self.mouse.is_some_and(|(x, y)| self.pill_contains(cfg, x, y))
    }

    /// The only place that lets the mouse through the notch or takes it back.
    fn set_tucked(&mut self, on: bool, now: Instant) {
        if on != self.tucked {
            self.tucked = on;
            tuck::click_through(self.hwnd, on);
            if on {
                // From here on there are no mouse messages.
                (self.mouse, self.tracking, self.in_eq) = (None, false, false);
                (self.hover_pending, self.peek_until) = (None, None);
            }
        }
        if !(on && self.track.active) {
            if !self.awake {
                self.rest = None;
            }
        } else if self.rest.is_none() {
            self.rest = Some(tuck::Rest::new(self.k, now));
        }
    }

    /// Sets the timer for what comes next: reading the pointer, or tucking.
    fn arm_tuck(&mut self, now: Instant) {
        let ms = |d: std::time::Duration| d.as_millis() as u32 + 1;
        let left = |t: Instant| t.checked_duration_since(now).map(ms);
        let next = if self.beside || self.doubt {
            Some(50)
        } else if let Some(rest) = &self.rest {
            rest.next_ms(now)
        } else {
            self.under.wait(now).map(ms).or(self.stay_until.filter(|_| self.under.tucked(now)).and_then(left))
        };
        let next = next.unwrap_or(0);
        if next != self.tuck_ms && !self.hwnd.is_invalid() {
            self.tuck_ms = next;
            unsafe {
                if next == 0 {
                    let _ = KillTimer(Some(self.hwnd), T_TUCK);
                } else {
                    SetTimer(Some(self.hwnd), T_TUCK, next, None);
                }
            }
        }
    }

    /// The time set by `arm_tuck` has passed. `p` is where the mouse is now.
    pub fn tuck_timer(&mut self, p: Option<tuck::Pointer>, cfg: &Config) {
        let now = Instant::now();
        if self.held {
            return;
        }
        let wake = self.wake_area(cfg);
        if self.doubt {
            let at = p.map(|p| (p.x, p.y));
            if !self.pointer_on_it(cfg, at) {
                self.mouse_leave(cfg, None); // now it really has
            }
            return;
        }
        if self.beside {
            let inside =
                |p: tuck::Pointer| (wake.left..wake.right).contains(&p.x) && (wake.top..wake.bottom).contains(&p.y);
            if p.is_some_and(inside) {
                return;
            }
            self.beside = false;
            if self.mouse.is_none() {
                self.set_hover(false);
            }
        }
        // What's beside the bar but wakes it counts as the bar.
        let (b, _) = self.bar_on_screen(cfg);
        let bar = RECT { top: b.top.min(wake.top), bottom: b.bottom.max(wake.bottom), ..b };
        let Some(rest) = &mut self.rest else {
            self.update_targets(cfg); // waited long enough to tuck
            return;
        };
        match rest.sample(p, &wake, &bar, now) {
            None => return self.arm_tuck(now),
            Some(tuck::Step::Wake) => self.awake = true,
            Some(tuck::Step::Open) => {
                (self.awake, self.rest) = (false, None);
                self.open_at(p, cfg);
            }
            Some(tuck::Step::Left) => {
                (self.awake, self.rest) = (false, None);
                self.stay_until = Some(now + LEAVE);
            }
        }
        self.update_targets(cfg);
    }

    /// Opens the way hovering does, with the pointer at `p`.
    fn open_at(&mut self, p: Option<tuck::Pointer>, cfg: &Config) {
        let Some(p) = p else { return };
        let (x, y) = (p.x - self.pos.0 - self.shown.0, p.y - self.pos.1 - self.shown.1);
        let (lx, ly) = self.logical(x, y);
        self.beside = !contains(&self.pill_at(cfg, COLLAPSED), lx, ly);
        if !self.beside {
            // The pointer may not have moved since the bar came back. This also
            // asks Windows to tell when it leaves.
            self.tracking = false;
            self.mouse_move(x, y, cfg);
        }
        self.hover_pending = None;
        self.hover = !self.in_eq; // there it can be clicked to mute instead
    }

    /// What the strip's line shows: nothing without the song's length.
    fn strip_line(&self, room: f32) -> Option<i32> {
        (self.track.dur > 0.0).then(|| strip::head(self.playhead(self.track.position()), room))
    }

    /// The line's length in pixels.
    fn strip_room(&self) -> f32 {
        (STRIP.0 * self.k).round() - 2.0 * strip::marks(self.k).pad as f32
    }

    /// Play ring, timeline, active shuffle / repeat: the orange, or the
    /// cover's main color (white for black and grey covers).
    fn accent(&self) -> [f32; 3] {
        if self.cover_accent {
            readable(self.palette[0])
        } else {
            ORANGE
        }
    }

    /// The timeline's playhead.
    fn head_color(&self, a: f32) -> D2D1_COLOR_F {
        if self.cover_accent {
            rgb(readable(self.palette[2]), a)
        } else {
            hex(PAPER, a)
        }
    }

    pub fn retint(&mut self, cfg: &Config) {
        // The OG waveform and the closed visualizer always take the cover's colors.
        self.palette_target = self.picture().px.as_ref().map_or([DEFAULT_ACCENT; 3], |(px, n)| palette(px, *n));
        self.cover_accent = cfg.accent_cover;
        self.kick();
    }

    /// The cover's colors, and whether the current song's cover is still due.
    pub fn cover_colors(&self) -> ([[f32; 3]; 3], bool) {
        (self.palette_target, self.new_song.is_some())
    }

    fn picture(&self) -> &Picture {
        &self.pictures[self.pictures.len() - 1]
    }

    /// Lets go of the lowest `n` pictures.
    fn drop_old_pictures(&mut self, n: usize) {
        self.pictures.drain(..n);
        self.pictures[0].arrival = Arrival::Done;
    }

    /// Drops what newer pictures have faded in over. Returns whether one still
    /// fades by itself (a crossfade has its spring).
    fn settle_pictures(&mut self) -> bool {
        let (now, crossed) = (self.now, self.cover_fade.value >= 1.0);
        let there = |p: &Picture| match p.arrival {
            Arrival::Done => true,
            Arrival::Crossfade => crossed,
            Arrival::Over(at) => part(now, at, COVER_MS) >= 1.0,
        };
        if let Some(i) = self.pictures.iter().rposition(there) {
            self.drop_old_pictures(i);
        }
        self.pictures.iter().any(|p| matches!(p.arrival, Arrival::Over(_)))
    }

    /// The newest cover's label color.
    fn new_label(&self) -> Option<[f32; 3]> {
        self.picture().px.is_some().then(|| readable(self.palette_target[0]))
    }

    /// The record's label as it looks now.
    fn label_color(&self) -> [f32; 3] {
        let label = self.label.unwrap_or_else(|| self.accent());
        match self.picture().arrival {
            // The record stays in sight, so its label fades like the cover.
            Arrival::Over(at) if reduced() => {
                let t = ease(part(self.now, at, COVER_MS));
                std::array::from_fn(|i| lerp(self.prev_label[i], label[i], t))
            }
            _ => label,
        }
    }

    /// Ends a song change at once.
    #[cfg(feature = "dev")]
    fn end_change(&mut self) {
        self.swap = Change::new();
        self.drop_old_pictures(self.pictures.len() - 1);
        self.label = self.new_label();
    }

    /// Every animated value.
    fn springs(&mut self) -> [&mut Spring; 13] {
        [
            &mut self.w,
            &mut self.h,
            &mut self.expand,
            &mut self.presence,
            &mut self.vis,
            &mut self.change,
            &mut self.play,
            &mut self.viz,
            &mut self.swipe,
            &mut self.cover_fade,
            &mut self.hud,
            &mut self.drawer,
            &mut self.tuck,
        ]
    }

    /// Jump every animation to its end state (used for screenshots).
    #[cfg(feature = "dev")]
    pub fn settle(&mut self) {
        for s in self.springs() {
            s.snap();
        }
        self.palette = self.palette_target;
        self.end_change();
    }

    pub fn on_media(&mut self, gfx: &Gfx, cfg: &Config, t: Track) {
        self.ensure_fonts(gfx);
        if t.active {
            let new_song = t.key != self.track.key || self.lay.title.is_none();
            if new_song {
                let now = Instant::now();
                self.start_change(now);
                self.new_song = Some(now);
                let same_album = t.app == self.track.app && !t.album.is_empty() && t.album == self.track.album;
                if same_album && matches!(t.cover, Cover::Wait) {
                    self.same_picture(now); // most likely: the player still offers the old cover
                }
                self.lay.prev_title = self.lay.title.take();
                self.change.reset(0.0, 1.0);
                self.marquee = 0.0;
                self.marquee_pause = 1.8;
                self.wave.start(t.key, t.position(), t.dur, now);
                self.wave_seed = (t.key % 997) as f32 * 0.37;
                // The name always gets its moment when a new song starts.
                self.name_until = Some(Instant::now() + std::time::Duration::from_secs_f32(NAME_SECS));
                if cfg.peek_on_change && !self.suppressed && !self.hidden && !self.tucked {
                    self.peek_until = Some(Instant::now() + std::time::Duration::from_secs_f32(PEEK_SECS));
                }
                if let Some(f) = &self.fonts {
                    let sep = if t.artist.is_empty() { String::new() } else { format!("  ·  {}", t.artist) };
                    self.lay.title = gfx.layout(&t.title, &f.col_b, 4000.0, 40.0);
                    self.lay.artist = gfx.layout(&sep, &f.col, 4000.0, 40.0);
                    self.lay.exp_title = gfx.layout(&t.title, &f.exp_title, EXP_TITLE_W, 30.0);
                    self.lay.exp_artist = gfx.layout(&t.artist, &f.exp_artist, EXP_ARTIST_W, 24.0);
                }
            } else {
                self.wave.update(t.position(), t.dur, Instant::now());
            }
            if t.app != self.badge_app {
                self.badge_app = t.app.clone();
                self.badge_px = crate::apps::icon(&t.app, 32);
                self.badge = None;
            }
            self.track = t;
            self.guessed = None;
            self.take_cover(gfx, cfg);
        } else {
            // Keep the old text around so it can fade out gracefully.
            self.track.active = false;
            self.track.playing = false;
            self.guessed = None;
        }
        self.update_targets(cfg);
    }

    /// Something is about to be shown before the player confirms it. If it
    /// doesn't, what it last said comes back after `ms`.
    fn guess(&mut self, ms: u64) {
        let until = Instant::now() + std::time::Duration::from_millis(ms);
        match &mut self.guessed {
            Some((at, _)) => *at = until,
            None => self.guessed = Some((until, self.track.clone())),
        }
    }

    fn take_cover(&mut self, gfx: &Gfx, cfg: &Config) {
        match self.track.cover.clone() {
            Cover::Wait => {}
            Cover::None => {
                self.cover_thumb_id = 0;
                self.set_cover(None, cfg);
            }
            Cover::Art(id, _) if id == self.cover_thumb_id && !self.cover_stale => {}
            Cover::Art(id, bytes) => {
                let px = ((64.0 * self.k).ceil() as u32).clamp(48, 256);
                let decoded = gfx.decode_square(&bytes, px);
                if id == self.cover_thumb_id {
                    // The same cover at another size.
                    self.pictures = vec![Picture::new(opaque(decoded), Arrival::Done)];
                    self.retint(cfg);
                } else {
                    self.cover_thumb_id = id;
                    self.set_cover(decoded, cfg);
                }
                self.cover_stale = false;
            }
        }
    }

    /// The player makes room for another song. `track` is still the old one.
    fn start_change(&mut self, now: Instant) {
        let open = self.expand.value > 0.3;
        // A title that never got to show is left out, so nothing jumps.
        if !(open && self.swap.start_text(now)) {
            self.lay.prev_exp_title = self.lay.exp_title.take();
            self.lay.prev_exp_artist = self.lay.exp_artist.take();
        }
        if (open || self.drawer.value > 0.3 || self.tucked) && self.track.active && self.track.dur > 0.0 && !reduced() {
            let from = self.swap.playhead(now, (self.track.position() / self.track.dur) as f32);
            if self.swap.back(now).is_none() {
                self.old_wave = Some((self.wave.look(), self.wave_seed));
            }
            self.swap.start_back(now, from);
        }
    }

    /// The new song has the same cover: the record stays out and turns once.
    fn same_picture(&mut self, now: Instant) {
        // A cover that only later turns out to be the same is too late for it.
        let soon = self.new_song.take().is_some_and(|at| part(now, at, 1000.0) < 1.0);
        if soon && self.expand.value > 0.3 && self.picture().px.is_some() && !reduced() {
            self.swap.start_turn(now);
        }
    }

    /// Changes to another cover (or to the music note) and its colors.
    fn set_cover(&mut self, px: Option<(Vec<u8>, u32)>, cfg: &Config) {
        let (px, now) = (opaque(px), Instant::now());
        if px == self.picture().px {
            self.same_picture(now);
            self.retint(cfg);
            return;
        }
        self.now = now;
        self.settle_pictures();
        self.prev_label = self.label_color();
        self.new_song = None;
        let open = self.expand.value > 0.3;
        let arrival = if self.picture().px.is_none() && self.presence.value <= 0.5 {
            // A notch that is only now opening has no music note to fade from.
            self.pictures.clear();
            Arrival::Done
        } else if open {
            Arrival::Over(if reduced() { now } else { now + COVER_DELAY })
        } else {
            for p in self.pictures.iter_mut().filter(|p| p.arrival == Arrival::Crossfade) {
                p.arrival = Arrival::Done;
            }
            self.cover_fade.reset(0.0, 1.0);
            Arrival::Crossfade
        };
        self.pictures.push(Picture::new(px, arrival));
        self.retint(cfg);
        let in_sight = open && !reduced() && arrival != Arrival::Done;
        if !in_sight || self.swap.cover(now) {
            self.label = self.new_label();
        }
    }

    fn ensure_fonts(&mut self, gfx: &Gfx) {
        if self.fonts.is_some() {
            return;
        }
        let f = || -> Result<Fonts> {
            Ok(Fonts {
                col_b: gfx.title_format(13.5, true, false)?,
                col: gfx.title_format(13.5, false, false)?,
                exp_title: gfx.title_format(17.0, true, true)?,
                exp_artist: gfx.title_format(13.0, false, true)?,
                small: gfx.mono_format(10.5)?,
                glyph: gfx.format(20.0, false, false)?,
            })
        };
        self.fonts = f().ok();
    }

    // ------------------------------------------------------------- timing

    pub fn kick(&mut self) {
        self.redraw_all = true;
        if self.timer_ms != 16 {
            if self.timer_ms == 0 {
                self.last = Instant::now();
            }
            unsafe {
                let _ = KillTimer(Some(self.hwnd), T_ANIM);
            }
            self.clock.set(1);
            self.timer_ms = 16;
        }
    }

    /// Nobody can see it: no more frames until `kick`.
    fn rest_clock(&mut self) {
        unsafe {
            let _ = KillTimer(Some(self.hwnd), T_ANIM);
        }
        self.clock.set(0);
        self.timer_ms = 0;
    }

    /// A frame from the frame clock.
    pub fn on_frame(&mut self, gfx: &Gfx, cfg: &Config) {
        self.clock.pending.store(false, std::sync::atomic::Ordering::Release);
        if self.timer_ms == 16 || self.timer_ms == 33 {
            self.tick(gfx, cfg);
        }
    }

    pub fn tick(&mut self, gfx: &Gfx, cfg: &Config) {
        if self.suppressed || self.hidden {
            return self.rest_clock();
        }
        let now = Instant::now();
        self.now = now;
        let raw = (now - self.last).as_secs_f32();
        self.last = now;
        let dt = raw.min(0.05);

        if let Some((want, since)) = self.hover_pending {
            if now - since >= if want { ENTER } else { LEAVE } {
                self.hover_pending = None;
                if self.hover != want {
                    self.hover = want;
                    self.update_targets(cfg);
                }
            }
        }

        let mut slow = false;
        if self.drawer.target > 0.5 && self.drawer.value > 0.95 && self.drawer_ready.is_none() {
            self.drawer_ready = Some(now);
        }
        if let Some(t) = self.peek_until {
            if now >= t {
                // Still pointing at it? Keep it open a little longer.
                self.peek_until = if self.hover { Some(now + std::time::Duration::from_secs(1)) } else { None };
                self.update_targets(cfg);
            } else {
                slow = true;
            }
        }
        if let Some((t, _)) = &self.guessed {
            if now >= *t {
                // The player did nothing with the click.
                self.track = self.guessed.take().unwrap().1;
                self.update_targets(cfg);
            } else {
                slow = true;
            }
        }
        if let Some(t) = self.hud_until {
            if now >= t {
                self.hud_until = None;
                self.hud.target = 0.0;
                self.update_targets(cfg); // it may tuck now
            } else {
                slow = true; // wake up to hide it
            }
        }
        if let Some(t) = self.name_until {
            if now >= t {
                self.name_until = None;
                self.update_targets(cfg);
            } else if cfg.idle_view == 1 && !self.tucked {
                slow = true; // wake up in time to switch to the visualizer
            }
        }

        let mut fast = self.hover_pending.is_some();
        if self.expand.value == 1.0 {
            self.change.snap(); // the closed bar's song name is out of sight
        }
        if self.tuck.value >= 0.4 && self.tucked {
            // Out of sight on the strip.
            for s in [&mut self.change, &mut self.cover_fade, &mut self.viz, &mut self.swipe] {
                s.snap();
            }
        }
        for s in self.springs() {
            fast |= s.step(dt);
        }
        // Nothing but the strip is left, and it's done moving.
        let strip = self.tucked && self.tuck.value == 1.0;

        if self.swap.step(now) {
            self.label = self.new_label();
        }
        self.dip = self.dip.filter(|at| part(now, *at, DIP_MS) < 1.0);
        fast |= self.settle_pictures() || self.swap.moving() || self.dip.is_some();
        slow |= self.step_hints(cfg, now);
        fast |= self.arrow.moving(now) || self.speaker.moving(now) || self.volume_line.moving(now);

        let ka = 1.0 - (-dt * 12.0).exp();
        // On an open player in orange, only the timeline row shows these colors.
        let tinted = self.cover_accent || (self.expand.value < 1.0 && !strip);
        for c in 0..3 {
            for i in 0..3 {
                let d = self.palette_target[c][i] - self.palette[c][i];
                if d.abs() > 0.004 && (tinted || !strip) {
                    self.palette[c][i] += d * ka;
                    fast |= tinted;
                } else {
                    self.palette[c][i] = self.palette_target[c][i];
                }
            }
        }

        let playing = self.track.active && self.track.playing;
        let eq_anim =
            cfg.animate_bars && self.tuck.value < 0.4 && (playing || self.play.value > 0.01) && self.vis.value > 0.01;
        if eq_anim {
            self.phase += dt;
            // Live level from the system output, or a soft procedural pulse.
            let lvl = match (playing, &self.stage) {
                (false, _) => Some(0.0),
                (true, Some(_)) => None,
                (true, None) => self.meter.level(),
            };
            self.has_meter = lvl.is_some();
            let p = self.phase;
            self.level = lvl.unwrap_or(0.35 + 0.6 * ((p * 2.3).sin() * (p * 0.71 + 1.0).sin()).abs());
            self.hist.copy_within(0..HIST - 1, 1);
            self.hist[0] = self.level;
            for i in 0..4 {
                self.eq_phase[i] += dt * (5.5 + i as f32 * 1.7);
                let q = self.eq_phase[i];
                let synth = 0.35 + 0.65 * (q.sin() * (q * 0.37 + i as f32).sin()).abs();
                let target = if self.has_meter { 0.2 + 0.8 * self.hist[i * 3 + 1] } else { synth };
                self.eq[i] = lerp(self.eq[i], target, 1.0 - (-dt * 18.0).exp());
            }
            // The writing waveform remembers what each part of the song sounded like.
            if playing && !self.track.stalled && self.has_meter && self.track.dur > 0.0 {
                self.wave.hear(self.track.position() / self.track.dur, self.level, dt, now);
            }
        }
        if cfg.animate_bars && playing && self.expand.value > 0.02 && !reduced() {
            // about 33 rpm
            self.spin = (self.spin + dt * 3.5).rem_euclid(std::f32::consts::TAU);
        }

        let a_col = clamp01(1.0 - self.expand.value * 2.2) * self.presence.value * (1.0 - clamp01(self.viz.value));
        let total = self.lay.total();
        let mut marquee_fast = false;
        if reduced() {
            self.marquee = 0.0;
        } else if self.track.active && total > COL_TEXT_W && a_col > 0.01 && self.tuck.value < 0.4 {
            if self.marquee_pause > 0.0 {
                self.marquee_pause -= raw;
                slow = true;
            } else {
                self.marquee += dt * 28.0;
                if self.marquee >= total + MARQUEE_GAP {
                    self.marquee = 0.0;
                    self.marquee_pause = 2.5;
                }
                marquee_fast = true;
            }
        } else if total <= COL_TEXT_W {
            self.marquee = 0.0;
        }
        if self.expand.value > 0.5 && playing && self.track.dur > 0.0 {
            slow = true; // progress bar
        }

        // When only the bars or the scrolling title move, repaint just those pixels.
        let still = !std::mem::replace(&mut self.redraw_all, fast) && !fast;
        let on_viz = self.viz.value > 0.5 && self.speaker.value(now) > 0.0;
        let calm = self.tuck.value < 0.001 && self.hud.value < 0.001 && self.drawer.value < 0.001 && !on_viz;
        self.partial_open = still && calm && self.expand.value == 1.0 && !self.scrubbing;
        // The OG waveform moves all the time. The others just crawl along.
        self.row_due = cfg.timeline == 1 || (now - self.row_at).as_secs_f32() >= TIMELINE_SECS;
        let partial = self.partial_open || (still && calm && (eq_anim || marquee_fast) && self.expand.value < 0.01);
        self.partial_viz = self.viz.value > 0.5;
        self.partial_text = !self.partial_viz && marquee_fast;
        if strip && !fast {
            // Only where the playhead is can change by itself.
            let head = Some(self.strip_line(self.strip_room()));
            if self.strip_head != head {
                self.render_frame(gfx, cfg, false);
                self.strip_head = head;
            }
        } else if !(partial && reduced() && !self.partial_open) {
            // With reduced motion nothing on the closed bar moves by itself.
            self.strip_head = None;
            self.render_frame(gfx, cfg, partial);
        }

        // Real motion (springs, colours) runs at 60 fps; the scrolling title and
        // the bars, which run all the time, at 30.
        let want = if fast {
            16
        } else if eq_anim || marquee_fast {
            33
        } else if strip && playing && !self.track.stalled && self.track.dur > 0.0 {
            strip::next_move(self.track.position(), self.track.dur, self.strip_room())
        } else if slow {
            250
        } else {
            0
        };
        if want != self.timer_ms {
            unsafe {
                match want {
                    // moving: 60 fps; bars / title only: 30 fps
                    16 | 33 => {
                        let _ = KillTimer(Some(self.hwnd), T_ANIM);
                        self.clock.set(if want == 16 { 1 } else { 2 });
                    }
                    0 => {
                        self.clock.set(0);
                        let _ = KillTimer(Some(self.hwnd), T_ANIM);
                        SetTimer(Some(self.hwnd), T_TRIM, 5000, None);
                    }
                    _ => {
                        self.clock.set(0);
                        SetTimer(Some(self.hwnd), T_ANIM, want, None);
                    }
                }
            }
            self.timer_ms = want;
        }
    }

    /// What the pointer rests on decides which hint shows. Returns whether one
    /// has to change later by itself.
    fn step_hints(&mut self, cfg: &Config, now: Instant) -> bool {
        let at = self.mouse.filter(|_| !self.dragging && !self.swiping);
        self.look_at_eq(cfg);
        let open = self.expand.value > 0.95;
        let on_cover = open && cfg.cover_clicks < HINT_CLICKS && at.is_some_and(|(x, y)| self.over_cover(x, y));
        let on_eq = self.in_eq && cfg.mute_clicks < HINT_CLICKS;
        for (hint, on) in [(&mut self.arrow, on_cover), (&mut self.speaker, on_eq)] {
            if on {
                hint.go(1.0, HINT_IN_MS, now);
            } else {
                hint.go(0.0, HINT_OUT_MS, now);
            }
        }
        // Seen counts as soon as it shows, which must not end it.
        let may_show = cfg.scroll_volume && (cfg.volume_hint == 0 || self.volume_line.waiting());
        let at = at.filter(|_| may_show && open && self.hover && self.track.active && !self.scrubbing);
        self.hint_shown |= self.volume_line.step(at, now);
        self.volume_line.waiting()
    }

    /// Keeps track of the pointer being on the equalizer of the closed bar.
    fn look_at_eq(&mut self, cfg: &Config) {
        let on = self.mouse.is_some_and(|(x, y)| self.eq_at(cfg, x, y));
        self.want_mute |= on && !self.in_eq && cfg.mute_clicks < HINT_CLICKS;
        self.in_eq = on;
    }

    /// Scrolling changed the volume, so there is no need to tell about it.
    pub fn scrolled(&mut self) {
        self.volume_line.end(Instant::now());
        self.want_mute |= self.in_eq; // turning it up also unmutes
    }

    pub fn is_idle(&self) -> bool {
        self.timer_ms == 0
    }

    // ------------------------------------------------------------- rendering

    fn ensure_surface(&mut self) -> bool {
        let (w, h) = self.size;
        if w <= 0 || h <= 0 {
            return false;
        }
        if !self.bits.is_null() && (self.dib_w, self.dib_h) == (w, h) {
            return true;
        }
        unsafe {
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits = null_mut();
            let Ok(dib) = CreateDIBSection(Some(self.memdc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) else {
                return false;
            };
            let prev = SelectObject(self.memdc, dib.into());
            if self.old_bmp.is_invalid() {
                self.old_bmp = prev;
            }
            if !self.dib.is_invalid() {
                let _ = DeleteObject(self.dib.into());
            }
            self.dib = dib;
            self.bits = bits as *mut u8;
            self.dib_w = w;
            self.dib_h = h;
        }
        true
    }

    pub fn render(&mut self, gfx: &Gfx, cfg: &Config) {
        self.now = Instant::now();
        self.render_frame(gfx, cfg, false);
    }

    /// The window only covers the pill (plus its "ears"), not the whole surface,
    /// so every frame touches as few pixels as possible.
    fn visible_bounds(&self, cfg: &Config) -> (i32, i32, i32, i32) {
        let r = self.pill_rect(cfg);
        let k = self.k;
        let (w, h) = self.size;
        let x0 = (((r.left - EAR - 1.0) * k).floor() as i32).clamp(0, w - 1);
        let x1 = (((r.right + EAR + 1.0) * k).ceil() as i32).clamp(x0 + 1, w);
        let y0 = (((r.top - 3.0) * k).floor() as i32).clamp(0, h - 1);
        let y1 = (((r.bottom + 3.0) * k).ceil() as i32).clamp(y0 + 1, h);
        (x0, y0, x1, y1)
    }

    fn render_frame(&mut self, gfx: &Gfx, cfg: &Config, partial: bool) {
        if self.hidden || self.suppressed || !self.ensure_surface() {
            return;
        }
        self.ensure_fonts(gfx);
        self.anim_bars = cfg.animate_bars && !reduced();
        unsafe {
            if self.rt.is_none() {
                self.rt = gfx.d2d.CreateDCRenderTarget(&rt_props(true)).ok();
                self.brush = None;
                self.badge = None;
                self.pictures.iter_mut().for_each(|p| p.bmp = None);
            }
            let Some(rt) = self.rt.clone() else { return };
            if self.brush.is_none() {
                self.brush = rt.CreateSolidColorBrush(&hex(0, 1.0), None).ok();
            }
            let (Some(b), Some(f)) = (self.brush.clone(), self.fonts.clone()) else { return };
            for p in self.pictures.iter_mut().filter(|p| p.bmp.is_none()) {
                p.bmp = p.px.as_ref().and_then(|(px, n)| bitmap_of(&rt, px, *n, *n));
            }
            if self.badge.is_none() {
                if let Some((px, n)) = &self.badge_px {
                    self.badge = bitmap_of(&rt, px, *n, *n);
                }
            }
            let shown = self.visible_bounds(cfg);
            let partial = partial && shown == self.shown;
            let open = partial && self.partial_open;
            // Bind only the pixels this frame changes. Direct2D copies the bound
            // area back to the bitmap on EndDraw, so a small rect = a cheap frame.
            let region = if !partial {
                RECT { left: shown.0, top: shown.1, right: shown.2, bottom: shown.3 }
            } else if open && !self.row_due {
                RECT::default() // only the record's mark
            } else {
                self.pixels(self.dirty_rect())
            };
            let empty = region.right <= region.left || region.bottom <= region.top;
            if empty && !open {
                return;
            }
            let a = clamp01(1.0 - self.expand.value * 2.2) * clamp01(self.presence.value);
            let vz = ease(self.viz.value);
            if partial && self.partial_viz {
                self.raster_viz(&region, a, vz);
            } else if !empty {
                if rt.BindDC(self.memdc, &region).is_err() {
                    return;
                }
                self.org = (region.left as f32, region.top as f32);
                self.cur_dx = 0.0;
                rt.BeginDraw();
                rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
                rt.Clear(Some(&hex(0, partial as u8 as f32)));
                rt.SetTransform(&self.xf());
                let pen = Pen { rt: &rt, gfx, b: &b, f: &f };
                if open || !partial {
                    self.draw(pen, cfg, partial);
                } else {
                    // The bars sit on solid black, so a bars-only frame is just
                    // "black rectangle + bars" - no shapes, text or images.
                    let a = if self.partial_text { a * (1.0 - vz) } else { a };
                    self.draw_eq_end(pen, a);
                    if self.partial_text {
                        self.draw_marquee(pen, self.text_rect, a, ease(self.change.value), 0.0);
                    }
                }
                self.end_draw(&rt);
                if !partial {
                    self.lift_mark();
                }
            }
            if open || !partial {
                self.paint_mark();
            }
            if !partial || (self.partial_open && self.row_due) {
                self.row_at = Instant::now();
            }

            let alpha = (clamp01(self.vis.value) * self.dip() * cfg.opacity as f32 / 100.0 * 255.0).round() as u8;
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: alpha,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            let (x0, y0, x1, y1) = shown;
            self.shown = shown;
            let _ = UpdateLayeredWindow(
                self.hwnd,
                None,
                Some(&POINT { x: self.pos.0 + x0, y: self.pos.1 + y0 }),
                Some(&SIZE { cx: x1 - x0, cy: y1 - y0 }),
                Some(self.memdc),
                Some(&POINT { x: x0, y: y0 }),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            );
            self.sync_shown();
        }
    }

    unsafe fn end_draw(&mut self, rt: &ID2D1DCRenderTarget) {
        rt.SetTransform(&identity());
        if let Err(e) = rt.EndDraw(None, None) {
            if e.code() == D2DERR_RECREATE_TARGET {
                self.rt = None;
            }
        }
    }

    /// How far a new size has faded in (only with reduced motion).
    fn dip(&self) -> f32 {
        self.dip.map_or(1.0, |at| ease(part(self.now, at, DIP_MS)))
    }

    /// The pixels a logical rectangle touches, plus a little room.
    fn pixels(&self, r: D2D_RECT_F) -> RECT {
        if r.right <= r.left || r.bottom <= r.top {
            return RECT::default(); // nothing, and no room around it either
        }
        let ((w, h), k) = (self.size, self.k);
        RECT {
            left: (((r.left - 2.0) * k).floor() as i32).max(0),
            top: (((r.top - 2.0) * k).floor() as i32).max(0),
            right: (((r.right + 2.0) * k).ceil() as i32).min(w),
            bottom: (((r.bottom + 2.0) * k).ceil() as i32).min(h),
        }
    }

    /// Shown only when it has something to show. A fully faded-out notch is
    /// really hidden, not just transparent: an invisible always-on-top window
    /// still sits over fullscreen games.
    fn want_shown(&self) -> bool {
        let faded_out = self.vis.target == 0.0 && self.vis.value <= 0.003;
        !self.hidden && !self.suppressed && !faded_out
    }

    pub fn sync_shown(&mut self) {
        let want = self.want_shown();
        if want != self.win_shown {
            unsafe {
                let _ = ShowWindow(self.hwnd, if want { SW_SHOWNOACTIVATE } else { SW_HIDE });
            }
            self.win_shown = want;
        }
    }

    pub fn is_suppressed(&self) -> bool {
        self.suppressed
    }

    pub fn is_shown(&self) -> bool {
        self.win_shown
    }

    /// Steps aside for (or comes back after) a fullscreen app.
    pub fn set_suppressed(&mut self, on: bool, gfx: &Gfx, cfg: &Config) {
        if on == self.suppressed {
            return;
        }
        self.suppressed = on;
        if on {
            self.rest_clock();
            self.sync_shown();
        } else {
            self.render(gfx, cfg);
            self.sync_shown();
            self.kick();
        }
    }

    /// Logical → bound-surface transform (DPI scale, sub-rect origin, swipe shift).
    fn xf(&self) -> Matrix3x2 {
        Matrix3x2 {
            M11: self.k,
            M12: 0.0,
            M21: 0.0,
            M22: self.k,
            M31: self.cur_dx * self.k - self.org.0,
            M32: -self.org.1,
        }
    }

    /// The same, moved by `x` and `y` and then scaled.
    fn zoomed(&self, x: f32, y: f32, scale: f32) -> Matrix3x2 {
        let m = self.xf();
        Matrix3x2 { M11: m.M11 * scale, M22: m.M22 * scale, M31: m.M31 + x * self.k, M32: m.M32 + y * self.k, ..m }
    }

    fn dirty_rect(&self) -> D2D_RECT_F {
        if self.partial_open {
            self.row_rect
        } else if self.partial_viz {
            self.viz_rect
        } else if self.partial_text {
            self.text_band
        } else {
            self.eq_rect
        }
    }

    /// The pill outline. Sides touching a screen edge are square; where the pill
    /// meets the top or bottom edge it flares into the screen with concave
    /// "ears", like a real notch. Flush into a corner, only the inner side flares.
    fn shape(&self, gfx: &Gfx, r: D2D_RECT_F, t: f32) -> Option<ID2D1Geometry> {
        unsafe {
            let (x, y, w, h) = (r.left, r.top, r.right - r.left, r.bottom - r.top);
            let rad =
                (h / 2.0).min(lerp(h / 2.0, 30.0, t)).min(lerp(h / 2.0, 22.0, ease(self.drawer.value))).min(w / 2.0);
            let (top, bot, left, right) = (self.e_top, self.e_bottom, self.e_left, self.e_right);
            let corner = |touch: bool| if touch { 0.0 } else { rad };
            let (r_tl, r_tr, r_br, r_bl) =
                (corner(top || left), corner(top || right), corner(bot || right), corner(bot || left));
            let (ear_tl, ear_tr, ear_bl, ear_br) = (top && !left, top && !right, bot && !left, bot && !right);
            let e = (EAR * 0.9).min(h - rad);

            let g = gfx.d2d.CreatePathGeometry().ok()?;
            let s = g.Open().ok()?;
            let arc = |p: (f32, f32), rr: f32| D2D1_ARC_SEGMENT {
                point: v2(p.0, p.1),
                size: D2D_SIZE_F { width: rr, height: rr },
                rotationAngle: 0.0,
                sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE,
                arcSize: D2D1_ARC_SIZE_SMALL,
            };
            let quad = |c: (f32, f32), p: (f32, f32)| D2D1_QUADRATIC_BEZIER_SEGMENT {
                point1: v2(c.0, c.1),
                point2: v2(p.0, p.1),
            };
            // top edge, left to right
            s.BeginFigure(if ear_tl { v2(x - e, y) } else { v2(x + r_tl, y) }, D2D1_FIGURE_BEGIN_FILLED);
            if ear_tr {
                s.AddLine(v2(x + w + e, y));
                s.AddQuadraticBezier(&quad((x + w, y), (x + w, y + e)));
            } else {
                s.AddLine(v2(x + w - r_tr, y));
                if r_tr > 0.0 {
                    s.AddArc(&arc((x + w, y + r_tr), r_tr));
                }
            }
            // right edge, down
            if ear_br {
                s.AddLine(v2(x + w, y + h - e));
                s.AddQuadraticBezier(&quad((x + w, y + h), (x + w + e, y + h)));
            } else {
                s.AddLine(v2(x + w, y + h - r_br));
                if r_br > 0.0 {
                    s.AddArc(&arc((x + w - r_br, y + h), r_br));
                }
            }
            // bottom edge, right to left
            if ear_bl {
                s.AddLine(v2(x - e, y + h));
                s.AddQuadraticBezier(&quad((x, y + h), (x, y + h - e)));
            } else {
                s.AddLine(v2(x + r_bl, y + h));
                if r_bl > 0.0 {
                    s.AddArc(&arc((x, y + h - r_bl), r_bl));
                }
            }
            // left edge, up
            if ear_tl {
                s.AddLine(v2(x, y + e));
                s.AddQuadraticBezier(&quad((x, y), (x - e, y)));
            } else {
                s.AddLine(v2(x, y + r_tl));
                if r_tl > 0.0 {
                    s.AddArc(&arc((x + r_tl, y), r_tl));
                }
            }
            s.EndFigure(D2D1_FIGURE_END_CLOSED);
            s.Close().ok()?;
            g.cast().ok()
        }
    }

    fn draw(&mut self, pen: Pen, cfg: &Config, row_only: bool) {
        let r = self.pill_rect(cfg);
        let t = clamp01(self.expand.value);
        let tuck = clamp01(self.tuck.value);
        // Tucking lays black over the content. Fading the content itself would
        // show the record through the cover.
        let dark = clamp01(tuck * 2.5);
        if row_only {
            return self.draw_content(pen, cfg, r, t, dark, true);
        }
        let Some(geo) = self.shape(pen.gfx, r, t) else { return };
        let black = |a: f32| {
            pen.color(hex(0x000000, a));
            unsafe { pen.rt.FillGeometry(&geo, pen.b, None) };
        };
        black(1.0);
        if tuck == 0.0 {
            self.draw_outline(pen, &geo);
        }
        self.draw_content(pen, cfg, r, t, dark, false);
        if tuck > 0.0 {
            black(dark);
            if tuck > 0.3 {
                self.draw_strip(pen, r, clamp01((tuck - 0.3) / 0.35) * clamp01(self.presence.value));
            }
            self.draw_outline(pen, &geo);
        }
    }

    /// Away from the screen's edges a faint line keeps it apart from dark windows.
    fn draw_outline(&self, pen: Pen, geo: &ID2D1Geometry) {
        if self.floating() {
            pen.color(hex(0xffffff, 0.09));
            unsafe { pen.rt.DrawGeometry(geo, pen.b, 1.0 / self.k, None) };
        }
    }

    /// The strip: the song's progress as a thin line, dotted where it's still
    /// to come. All in pixels, so nothing is blurred.
    fn draw_strip(&self, pen: Pen, r: D2D_RECT_F, a: f32) {
        let (k, m) = (self.k, strip::marks(self.k));
        let (x0, x1) = (r.left * k + m.pad as f32, r.right * k - m.pad as f32);
        let cy = (r.top + r.bottom) / 2.0 * k;
        pen.transform(&Matrix3x2 { M31: -self.org.0, M32: -self.org.1, ..identity() });
        // Grey when paused, like the rest of the notch.
        let (play, accent, grey) = (clamp01(self.play.value), self.accent(), hex(GREY, 1.0));
        let grey = [grey.r, grey.g, grey.b];
        let color: [f32; 3] = std::array::from_fn(|i| lerp(grey[i], accent[i], play));
        let bar = |x: f32, w: f32, h: i32| {
            let round = (h as f32 / 2.0).min(k).min(w / 2.0);
            pen.bar(rect(x, cy - h as f32 / 2.0, w, h as f32), round);
        };
        let head = self.strip_line(x1 - x0).map(|head| x0 + head as f32);
        let (from, dots) = match head {
            Some(px) => (px + 3.0 * k, hex(GREY, a * 0.9)),
            None => (x0 - 1.0, rgb(color, a * lerp(0.9, 1.0, play))),
        };
        let mut x = x1 - m.nudge;
        while x > from {
            pen.disc(v2(x, cy), 0.9 * k, dots);
            x -= m.pitch as f32;
        }
        if let Some(px) = head {
            pen.color(rgb(color, a));
            bar(x0, (px - x0).max(m.line as f32), m.line);
            pen.color(hex(PAPER, a));
            bar(px - (m.head.0 / 2) as f32, m.head.0 as f32, m.head.1);
        }
        pen.transform(&self.xf());
    }

    /// Everything on the bar and the player. `dark` is how much black goes over it.
    fn draw_content(&mut self, pen: Pen, cfg: &Config, r: D2D_RECT_F, t: f32, dark: f32, row_only: bool) {
        let pres = clamp01(self.presence.value);
        if !row_only {
            self.buttons.clear();
            (self.cover_hit, self.timeline_hit, self.mark) = (None, None, None);
        }
        if dark >= 1.0 || (pres <= 0.01 && self.lay.title.is_none()) {
            return;
        }
        let cy = (r.top + r.bottom) / 2.0;

        // Swipe-to-skip: content follows the finger, with a hint of what's next.
        let sw = self.swipe.value;
        let swiping = sw.abs() > 0.05;
        if swiping {
            let (cmd, x) = if sw > 0.0 { (Cmd::Next, r.left + 10.0) } else { (Cmd::Prev, r.right - 30.0) };
            pen.color(hex(0xffffff, pres * clamp01(sw.abs() / 24.0)));
            self.draw_icon(pen, cmd, rect(x, cy - 10.0, 20.0, 20.0));
            let clip = D2D_RECT_F { left: r.left + 6.0, right: r.right - 6.0, ..r };
            unsafe { pen.rt.PushAxisAlignedClip(&clip, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE) };
            self.cur_dx = sw;
            pen.transform(&self.xf());
        }
        let pres = pres * (1.0 - clamp01(sw.abs() / 28.0) * 0.55);

        // --- cover: morphs between the two layouts
        let h = r.bottom - r.top;
        let cs = lerp(24.0, 64.0, t).min(h - 12.0).max(8.0);
        let cover_r = rect(r.left + lerp(9.0, 18.0, t), lerp(r.top + (h - cs) / 2.0, r.top + 18.0, t), cs, cs);
        if pres > 0.5 {
            self.cover_hit = Some(cover_r);
        }
        // The record slides out from behind the cover as the player opens.
        let rec = ease(clamp01((t - 0.3) / 0.7));
        // The text keeps the place it has beside a record that is out.
        let peek = cs * 0.42 * rec;
        if !row_only {
            self.draw_cover(pen, cover_r, lerp(6.0, 13.0, t), rec, pres, dark);
        }

        let right = r.right - lerp(14.0, 18.0, t);
        let tx = cover_r.right + lerp(10.0, 14.0, t) + peek;
        let eq_w = 16.0;

        // --- collapsed: song name (+ mini equalizer) or the visualizer
        let hud = ease(self.hud.value);
        let closed = clamp01(1.0 - t * 2.2) * pres;
        let a_col = closed * (1.0 - hud);
        let vz = ease(self.viz.value);
        self.eq_rect = rect(right - eq_w, cy - 7.0, eq_w, 14.0);
        self.viz_rect = D2D_RECT_F { left: tx, top: r.top + 6.0, right, bottom: r.bottom - 6.0 };
        // Hovering with expand-on-hover off: the song name (or visualizer) slides
        // away and a timeline takes its place, with buttons popping out at its sides.
        let d = if t < 0.01 { ease(self.drawer.value) } else { 0.0 };
        let a_row = a_col * (1.0 - d);
        self.viz_hit = (vz > 0.5 && a_row > 0.5).then_some(self.viz_rect);
        if a_row > 0.002 {
            if vz < 0.999 {
                let lift = if reduced() { 0.0 } else { vz * 10.0 + d * 10.0 };
                self.draw_eq_end(pen, a_row * (1.0 - vz));
                self.text_rect = D2D_RECT_F { left: tx, right: right - eq_w - 10.0, ..r };
                // The strip a scrolling-title frame repaints: always solid black pill.
                self.text_band =
                    D2D_RECT_F { left: tx - 1.0, top: cy - 11.0, right: self.eq_rect.right + 1.0, bottom: cy + 11.0 };
                self.draw_marquee(pen, self.text_rect, a_row * (1.0 - vz), ease(self.change.value), lift);
            }
            if vz > 0.001 {
                self.draw_viz(pen, self.viz_rect, a_row, vz);
                let sp = self.speaker.value(self.now);
                if sp > 0.0 {
                    self.hide_viz_end(pen, r, sp);
                    self.draw_speaker_hint(pen, a_row * vz * sp);
                }
            }
        }
        if d > 0.002 {
            self.draw_hover_bar(pen, r, (tx, right), d, a_col);
        }
        if hud > 0.002 && t < 0.5 {
            self.draw_hud(pen, D2D_RECT_F { left: tx, right, ..r }, closed * hud);
        }

        // --- expanded: title, artist, controls, timeline
        let a_exp = clamp01(t * 2.0 - 1.0) * pres;
        if a_exp > 0.002 {
            if !row_only {
                self.draw_player(pen, r, cover_r, (tx, right), a_exp, hud);
            }
            let cy = r.bottom - 24.0 + (1.0 - a_exp) * 3.0;
            self.draw_row(pen, cfg, (r.left + 18.0, right), cy, a_exp, row_only);
        }
        if swiping {
            self.cur_dx = 0.0;
            pen.transform(&self.xf());
            unsafe { pen.rt.PopAxisAlignedClip() };
        }
    }

    /// The covers, the record behind them (`rec` of the way out) and the arrow.
    fn draw_cover(&mut self, pen: Pen, r: D2D_RECT_F, radius: f32, rec: f32, pres: f32, dark: f32) {
        let cf = ease(self.cover_fade.value);
        // A cover is a little smaller while it crossfades in.
        let small = if reduced() { 1.0 } else { lerp(0.86, 1.0, cf) };
        let (cs, cx, cy) = (r.right - r.left, (r.left + r.right) / 2.0, (r.top + r.bottom) / 2.0);
        let out = cs * 0.42 * rec * self.swap.slide(self.now);
        if rec > 0.002 && out >= 1.0 {
            let (label, a) = (self.label_color(), pres * clamp01(rec * 3.0));
            self.draw_record(pen, v2(cx + out, cy), cs * 0.47, label, a);
            let fades = self.picture().px.is_some() && self.picture().arrival == Arrival::Crossfade;
            let edge = r.right - if fades { cs * (1.0 - small) / 2.0 } else { 0.0 };
            self.mark = Some(Mark {
                c: v2(cx + out + self.cur_dx, cy),
                r: cs * 0.47,
                edge: edge + self.cur_dx,
                alpha: a * (1.0 - dark),
                color: if luminance(label) > 0.6 { INK } else { PAPER },
                area: RECT::default(),
                under: Vec::new(),
            });
        }
        for (i, p) in self.pictures.iter().enumerate() {
            let (mut a, sc) = match p.arrival {
                Arrival::Done => (pres, 1.0),
                Arrival::Crossfade => (pres * cf, if p.bmp.is_some() { small } else { 1.0 }),
                Arrival::Over(at) => (pres * ease(part(self.now, at, COVER_MS)), 1.0),
            };
            if self.pictures.get(i + 1).is_some_and(|p| p.arrival == Arrival::Crossfade) {
                a *= 1.0 - cf;
            }
            if a <= 0.0 {
                continue;
            }
            let Some(cover) = &p.bmp else {
                self.draw_note(pen, r, radius, a);
                continue;
            };
            let r = rect(cx - cs * sc / 2.0, cy - cs * sc / 2.0, cs * sc, cs * sc);
            draw_bitmap_rounded(pen.rt, cover, r, radius * sc, a);
            if p.dark_edge {
                self.draw_edge(pen, r, radius * sc, a);
            }
        }
        let arrow = self.arrow.value(self.now) * pres;
        if arrow > 0.0 {
            self.draw_arrow(pen, v2(r.right - 16.0, r.top + 16.0), arrow);
        }
    }

    /// The open player's timeline, with shuffle and repeat at its ends.
    fn draw_row(&mut self, pen: Pen, cfg: &Config, (mut l, mut r): (f32, f32), cy: f32, a: f32, row_only: bool) {
        for (cmd, state) in [(Cmd::Shuffle, self.track.shuffle.map(|on| on as u8)), (Cmd::Repeat, self.track.repeat)] {
            let Some(state) = state else { continue };
            let left = cmd == Cmd::Shuffle;
            if !row_only {
                let br = rect(if left { l - 3.0 } else { r - 19.0 }, cy - 11.0, 22.0, 22.0);
                self.button_glow(pen, cmd, br, a);
                self.draw_mode(pen, cmd, br, state, a);
                self.buttons.push((cmd, br));
            }
            *(if left { &mut l } else { &mut r }) += if left { 26.0 } else { -26.0 };
        }
        if self.track.dur <= 0.0 {
            self.row_rect = D2D_RECT_F::default();
            let s = if self.track.playing { "Playing" } else { "Paused" };
            if let Some(t) = pen.gfx.layout(s, &pen.f.small, 120.0, 20.0) {
                pen.write(&t, l, cy - t.h / 2.0, hex(GREY, a));
            }
            return;
        }
        let pos = self.shown_pos();
        self.draw_times(pen, pos, (l, r), cy, a);
        // Everything in this row that moves by itself, hills included.
        self.row_rect = D2D_RECT_F { left: l, top: cy - 28.0, right: r, bottom: cy + 14.0 };
        let (x0, x1) = (l + 40.0, r - 40.0);
        if self.track.can_seek && a > 0.5 {
            let hit = D2D_RECT_F { left: x0 - 8.0, top: cy - 14.0, right: x1 + 8.0, bottom: cy + 14.0 };
            self.timeline_hit = Some((hit, x0, x1));
        }
        let frac = self.playhead(pos);
        match cfg.timeline {
            1 => self.draw_hills(pen, x0, x1, cy, frac, a),
            2 => progress(pen, rect(x0, cy - 2.0, x1 - x0, 4.0), frac, hex(PAPER, a * 0.16), rgb(self.accent(), a)),
            _ => self.draw_writing(pen, (x0, x1), cy, frac, a),
        }
    }

    /// The time and the song's length at the ends of a row; returns their widths.
    fn draw_times(&self, pen: Pen, pos: f64, (l, r): (f32, f32), cy: f32, a: f32) -> (f32, f32) {
        let time = |secs: f64, right: bool| {
            pen.gfx.layout(&fmt_time(secs), &pen.f.small, 60.0, 20.0).map_or(0.0, |t| {
                pen.write(&t, if right { r - t.w } else { l }, cy - t.h / 2.0, hex(GREY, a));
                t.w
            })
        };
        (time(pos, false), time(self.track.dur, true))
    }

    /// Where the song is. While scrubbing, that follows the mouse.
    fn shown_pos(&self) -> f64 {
        if self.scrubbing {
            self.scrub_frac as f64 * self.track.dur
        } else {
            self.track.position()
        }
    }

    /// The open player's song name, buttons, app icon and messages.
    fn draw_player(&mut self, pen: Pen, r: D2D_RECT_F, cover: D2D_RECT_F, (tx, right): (f32, f32), a: f32, hud: f32) {
        let top = r.top + 18.0 + (1.0 - a) * 6.0;
        let a_text = a * (1.0 - hud);
        let line = self.volume_line.value(self.now);
        let (old, new) = self.swap.text(self.now);
        let rise = if reduced() { 0.0 } else { (1.0 - ease(new)) * 4.0 };
        for (title, artist, a, y) in [
            (&self.lay.prev_exp_title, &self.lay.prev_exp_artist, a_text * old, top),
            (&self.lay.exp_title, &self.lay.exp_artist, a_text * new, top + rise),
        ] {
            if a <= 0.0 {
                continue;
            }
            if let Some(l) = title {
                pen.write(l, tx, y + 5.0, hex(PAPER, a));
            }
            if let Some(l) = artist {
                pen.write(l, tx, y + 31.0, hex(GREY, a * (1.0 - line)));
            }
        }
        if line > 0.0 {
            if let Some(l) = pen.gfx.layout("Scroll for volume", &pen.f.exp_artist, EXP_ARTIST_W, 24.0) {
                pen.write(&l, tx, top + 31.0, hex(GREY, a_text * line));
            }
        }

        let (bs, gap) = (30.0, 4.0);
        let bx = right - (bs * 3.0 + gap * 2.0) + 4.0;
        for (i, cmd) in [Cmd::Prev, Cmd::Toggle, Cmd::Next].into_iter().enumerate() {
            let br = rect(bx + i as f32 * (bs + gap), top + 17.0, bs, bs);
            self.button_glow(pen, cmd, br, a);
            if cmd == Cmd::Toggle {
                // play / pause sits in a ring of the accent color
                pen.ring(v2(br.left + 15.0, br.top + 15.0), 14.25, 1.5, rgb(self.accent(), a));
            } else {
                pen.color(hex(PAPER, a));
            }
            self.draw_icon(pen, cmd, br);
            self.buttons.push((cmd, br));
        }
        // Which app is playing: its icon on the cover's corner.
        if let Some(badge) = &self.badge {
            let (x, y) = (cover.right - 14.0, cover.bottom - 14.0);
            pen.fill(rect(x - 2.0, y - 2.0, 22.0, 22.0), 6.0, hex(0x000000, a));
            draw_bitmap_rounded(pen.rt, badge, rect(x, y, 18.0, 18.0), 4.0, a);
        }
        if hud > 0.002 {
            let area = D2D_RECT_F { left: tx, top: top + 4.0, right: bx - 10.0, bottom: top + 54.0 };
            self.draw_hud(pen, area, a * hud);
        }
    }

    /// What stands in for a cover: a music note on a grey square.
    fn draw_note(&self, pen: Pen, r: D2D_RECT_F, radius: f32, a: f32) {
        pen.fill(r, radius, hex(0x2a2a31, a));
        let cs = r.right - r.left;
        if let Some(g) = pen.gfx.layout("♪", &pen.f.glyph, cs, cs) {
            let s = cs / 34.0;
            pen.transform(&self.zoomed(r.left + (cs - g.w * s) / 2.0, r.top + (cs - g.h * s) / 2.0, s));
            pen.write(&g, 0.0, 0.0, hex(0x9a9aa6, a));
            pen.transform(&self.xf());
        }
    }

    /// A faint line just inside a cover whose edges are as black as the notch,
    /// so it still reads as a cover. Whole pixels wide and on whole pixels, so
    /// it is crisp at any scale.
    fn draw_edge(&self, pen: Pen, r: D2D_RECT_F, radius: f32, a: f32) {
        let k = self.k;
        let w = k.round().max(1.0) / k;
        let line = D2D_RECT_F {
            left: (r.left * k).round() / k + w / 2.0,
            top: (r.top * k).round() / k + w / 2.0,
            right: (r.right * k).round() / k - w / 2.0,
            bottom: (r.bottom * k).round() / k - w / 2.0,
        };
        pen.outline(line, radius - w / 2.0, w, hex(PAPER, a * 0.2));
    }

    /// Keeps a copy of the pixels the mark moves over.
    unsafe fn lift_mark(&mut self) {
        let Some(mut m) = self.mark.take() else { return };
        let d = m.r * 0.26;
        m.area = self.pixels(rect(m.c.X - d, m.c.Y - d, d * 2.0, d * 2.0));
        let (w, stride) = ((m.area.right - m.area.left).max(0) as usize * 4, self.dib_w as usize * 4);
        let _ = GdiFlush();
        for y in m.area.top..m.area.bottom {
            let row = self.bits.add(y as usize * stride + m.area.left as usize * 4);
            m.under.extend_from_slice(std::slice::from_raw_parts(row, w));
        }
        self.mark = Some(m);
    }

    /// Puts the mark where the record has turned to.
    unsafe fn paint_mark(&self) {
        let Some(m) = &self.mark else { return };
        let k = self.k;
        let (sn, cs) = (self.spin + self.swap.turn(self.now)).sin_cos();
        let (cx, cy) = ((m.c.X + cs * m.r * 0.2) * k, (m.c.Y + sn * m.r * 0.2) * k);
        let w = (m.area.right - m.area.left) as usize;
        let color = [16, 8, 0].map(|s| (m.color >> s & 255) as f32);
        let _ = GdiFlush();
        for (i, px) in m.under.chunks_exact(4).enumerate() {
            let (x, y) = (m.area.left + (i % w) as i32, m.area.top + (i / w) as i32);
            let dist = (x as f32 + 0.5 - cx).hypot(y as f32 + 0.5 - cy);
            let seen = (x as f32 + 1.0 - m.edge * k).clamp(0.0, 1.0);
            let a = (m.r * 0.05 * k + 0.5 - dist).clamp(0.0, 1.0) * seen * m.alpha * 0.85;
            let d = self.bits.add((y as usize * self.dib_w as usize + x as usize) * 4);
            for c in 0..3 {
                *d.add(c) = lerp(px[c] as f32, color[2 - c], a) as u8;
            }
            *d.add(3) = px[3];
        }
    }

    /// A record: grooves, a lit edge, a still sheen, and a label in the cover's
    /// color. The mark that turns is painted on top, see [`Mark`].
    #[allow(clippy::too_many_arguments)]
    fn draw_record(&self, pen: Pen, c: Vector2, r: f32, label: [f32; 3], a: f32) {
        pen.disc(c, r, hex(0x2e2823, a));
        for f in [0.9, 0.8, 0.7, 0.6, 0.5] {
            pen.ring(c, r * f, 0.8, hex(0x3d352d, a));
        }
        // where the light catches the grooves
        for (a0, a1, w, o) in [(-2.5f32, -1.6f32, 0.24, 0.12), (0.65, 1.55, 0.2, 0.09)] {
            if let Some(g) = arc_path(pen.gfx, c, r * 0.7, a0, a1) {
                pen.color(hex(PAPER, a * o));
                unsafe { pen.rt.DrawGeometry(&g, pen.b, r * w, None) };
            }
        }
        pen.ring(c, r - 0.6, 1.2, hex(0x6b5f52, a));
        pen.disc(c, r * 0.34, rgb(label, a));
        pen.disc(c, r * 0.055, hex(0x000000, a));
    }

    /// Where the playhead is drawn (0..1) when the song is at `pos` seconds.
    fn playhead(&self, pos: f64) -> f32 {
        let frac = (pos / self.track.dur).clamp(0.0, 1.0) as f32;
        if self.scrubbing {
            frac
        } else {
            self.swap.playhead(self.now, frac)
        }
    }

    /// Side A timeline: the waveform writes itself as the song plays. Played
    /// parts show the sound heard there. What's still to come is a dotted line,
    /// with dim bars where an earlier play was heard.
    #[allow(clippy::too_many_arguments)]
    fn draw_writing(&self, pen: Pen, (x0, x1): (f32, f32), cy: f32, frac: f32, alpha: f32) {
        let (pitch, bw, max_h) = (4.0, 2.0, 22.0);
        let n = ((x1 - x0) / pitch).floor().max(2.0) as usize;
        let left = x0 + ((x1 - x0) - (n - 1) as f32 * pitch) / 2.0;
        let px = x0 + frac.clamp(0.0, 1.0) * (x1 - x0);
        let acc = rgb(self.accent(), alpha);
        let bar = |x: f32, lvl: f32, color: D2D1_COLOR_F| {
            let h = (3.0 + lvl * (max_h - 3.0)).round();
            pen.fill(rect(x - bw / 2.0, cy - h / 2.0, bw, h), bw / 2.0, color);
        };
        let height = |v: f32| 0.12 + 0.88 * v;
        // While it runs back, the played part is still the last song's. What is
        // known of the rest fades from that song's to this one's.
        let back = self.swap.back(self.now).zip(self.old_wave.as_ref());
        for j in 0..n {
            let x = left + j as f32 * pitch;
            let at = (x - x0) / (x1 - x0);
            let known = self.wave.bar(at).map(height);
            let (p, old, seed) = match back {
                Some((p, (look, seed))) => (p, look.bar(at).map(height), *seed),
                None => (1.0, known, self.wave_seed),
            };
            if x <= px {
                // Parts played before the notch was listening get a made-up shape.
                bar(x, old.unwrap_or_else(|| made_up(j as f32 + seed)), acc);
                continue;
            }
            let mut dot = 0.0;
            for (lvl, a) in [(old, 1.0 - p), (known, p)] {
                match lvl {
                    Some(lvl) if a > 0.0 => bar(x, lvl, hex(GREY, alpha * 0.36 * a)),
                    Some(_) => {}
                    None => dot += a,
                }
            }
            if dot > 0.0 {
                pen.disc(v2(x, cy), 0.9, hex(GREY, alpha * 0.45 * dot));
            }
        }
        let over = self.scrubbing
            || self.mouse.is_some_and(|(mx, my)| (my - cy).abs() < 14.0 && mx > x0 - 8.0 && mx < x1 + 8.0);
        let w = if over { 3.0 } else { 2.0 };
        pen.fill(rect(px - w / 2.0, cy - max_h / 2.0 - 1.0, w, max_h + 2.0), w / 2.0, self.head_color(alpha));
    }

    /// Collapsed visualizer: the same soft, layered hills as the timeline,
    /// stretched across the notch and swaying with the live output level.
    fn draw_viz(&self, pen: Pen, r: D2D_RECT_F, alpha: f32, grow: f32) {
        let base = r.bottom - 2.0;
        // a quiet baseline the hills rise from
        pen.fill(
            rect(r.left, base - 1.0, r.right - r.left, 3.0),
            1.5,
            rgb(self.palette[0].map(|c| c * 0.45 + 0.08), alpha * grow),
        );
        let amp = grow * (0.35 + 0.95 * self.play.value);
        self.hill_layers(pen, r.left, r.right, base, r.bottom - r.top - 3.0, 4, alpha * grow, amp);
    }

    /// Peak positions/widths/heights for the three hill layers.
    fn bump_set(&self, x0: f32, end: f32, max_h: f32, k: usize, amp_scale: f32) -> [[(f32, f32, f32); 4]; 3] {
        let wdt = end - x0;
        let live = self.anim_bars && self.track.playing;
        const SHAPE: [f32; 4] = [0.5, 1.0, 0.72, 0.85];
        let mut out = [[(0.0f32, 1.0f32, 0.0f32); 4]; 3];
        for (layer, bumps) in out.iter_mut().enumerate() {
            let lf = layer as f32;
            for (j, bump) in bumps.iter_mut().take(k).enumerate() {
                let jf = j as f32;
                let drift =
                    if live { 0.22 * (self.phase * (0.45 + 0.12 * lf) + lf * 1.7 + jf * 2.1).sin() } else { 0.0 };
                // Offset each layer a little so the peaks interleave.
                let c = x0 + wdt * ((jf + 0.5 + drift + (lf - 1.0) * 0.22) / k as f32);
                let sigma = (wdt / k as f32 * (0.3 + 0.06 * lf)).max(7.0);
                // Average a few samples so peaks breathe instead of flicker.
                let lvl = if live {
                    let i = (j * 6 + layer * 3).min(HIST - 4);
                    self.hist[i..i + 4].iter().sum::<f32>() / 4.0
                } else {
                    0.6
                };
                let amp = max_h * (0.3 + 0.7 * lvl) * SHAPE[(j + layer) % k] * [1.0, 0.82, 0.66][layer] * amp_scale;
                *bump = (c, sigma, amp);
            }
        }
        out
    }

    /// Draws the collapsed visualizer straight into the bitmap - no Direct2D.
    /// Each column computes three hill heights and blends them over black with
    /// box-filtered anti-aliasing. Much cheaper than filling curved paths.
    fn raster_viz(&self, region: &RECT, alpha: f32, grow: f32) {
        if self.bits.is_null() {
            return;
        }
        let k = self.k;
        let r = self.viz_rect;
        let base = r.bottom - 2.0;
        let max_h = r.bottom - r.top - 3.0;
        let amp = grow * (0.35 + 0.95 * self.play.value);
        let bumps = self.bump_set(r.left, r.right, max_h, 4, amp);
        let a = alpha * grow;
        let dark = self.palette[0].map(|c| c * 0.45 + 0.08);
        let mut cols = [([0.0f32; 3], 0.0f32); 3];
        for (l, c) in cols.iter_mut().enumerate() {
            *c = (self.palette[l].map(|v| v * 0.5 + 0.5), a * [0.5, 0.56, 0.66][l]);
        }
        let overlap = |p: f32, lo: f32, hi: f32| (hi.min(p + 1.0) - lo.max(p)).clamp(0.0, 1.0);
        let stride = self.size.0 as usize * 4;
        let (bl0, bl1) = ((base - 1.0) * k, (base + 2.0) * k);
        unsafe {
            let _ = windows::Win32::Graphics::Gdi::GdiFlush();
            for px in region.left..region.right {
                let lx = (px as f32 + 0.5) / k;
                let cov_x = overlap(px as f32, r.left * k, r.right * k);
                let mut h = [0.0f32; 3];
                if cov_x > 0.0 {
                    for l in 0..3 {
                        h[l] = hill_height(&bumps[l], 4, lx, r.left, r.right, max_h);
                    }
                }
                for py in region.top..region.bottom {
                    let y = py as f32;
                    let mut c = [0.0f32; 3];
                    let mut blend = |col: [f32; 3], a: f32| {
                        for i in 0..3 {
                            c[i] += (col[i] - c[i]) * a;
                        }
                    };
                    if cov_x > 0.0 {
                        blend(dark, a * cov_x * overlap(y, bl0, bl1));
                        for l in 0..3 {
                            if h[l] > 0.01 {
                                let cov = overlap(y, (base - h[l]) * k, base * k) * cov_x;
                                if cov > 0.0 {
                                    blend(cols[l].0, cols[l].1 * cov);
                                }
                            }
                        }
                    }
                    let i = py as usize * stride + px as usize * 4;
                    let d = self.bits.add(i);
                    *d = (c[2] * 255.0) as u8;
                    *d.add(1) = (c[1] * 255.0) as u8;
                    *d.add(2) = (c[0] * 255.0) as u8;
                    *d.add(3) = 255;
                }
            }
        }
    }

    /// Three translucent layers of smooth peaks, tinted from the album palette.
    /// Peak heights follow the recent audio level; peak positions drift slowly.
    #[allow(clippy::too_many_arguments)]
    fn hill_layers(&self, pen: Pen, x0: f32, end: f32, base: f32, max_h: f32, k: usize, alpha: f32, amp_scale: f32) {
        let wdt = end - x0;
        if wdt <= 18.0 || alpha <= 0.002 {
            return;
        }
        let k = k.clamp(1, 4);
        const N: usize = 48;
        let sets = self.bump_set(x0, end, max_h, k, amp_scale);
        for (layer, bumps) in sets.iter().enumerate() {
            let mut line = [(0.0, 0.0); N + 3]; // starts and ends on the ground
            for (n, p) in line[1..=N + 1].iter_mut().enumerate() {
                let x = wdt * n as f32 / N as f32;
                *p = (x, -hill_height(bumps, k, x0 + x, x0, end, max_h));
            }
            line[N + 2] = (wdt, 0.0);
            // Tint each layer toward white so the stack reads as soft light.
            let c = self.palette[layer].map(|v| v * 0.5 + 0.5);
            pen.color(rgb(c, alpha * [0.5, 0.56, 0.66][layer]));
            pen.solid(polygon(&pen.gfx.d2d, v2(x0, base), &line));
        }
    }

    /// One UI 9-style timeline: soft, translucent hills in album colors rise
    /// from the played part and sway with the music; a ring knob marks the
    /// playhead and the rest of the track stays a quiet flat line.
    #[allow(clippy::too_many_arguments)]
    fn draw_hills(&self, pen: Pen, x0: f32, x1: f32, cy: f32, frac: f32, alpha: f32) {
        let th = 5.0;
        let knob = 8.0;
        let px = x0 + frac.clamp(0.0, 1.0) * (x1 - x0);
        let dark = self.palette[0].map(|c| c * 0.32 + 0.04);

        // rest of the track
        let rest = px + knob + 3.0;
        if x1 > rest {
            pen.fill(rect(rest, cy - th / 2.0, x1 - rest, th), th / 2.0, hex(0xffffff, alpha * 0.32));
        }
        // played track
        if px - x0 > 1.0 {
            pen.fill(rect(x0, cy - th / 2.0, px - x0, th), th / 2.0, rgb(dark, alpha));
        }

        // hills
        let base = cy - th / 2.0 + 1.5;
        self.hill_layers(pen, x0, px - knob * 0.5, base, 26.0, 3, alpha, 1.0);

        // knob
        pen.disc(v2(px, cy), knob, rgb(dark, alpha));
        pen.ring(v2(px, cy), knob, 2.5, hex(0xffffff, alpha));
    }

    /// Volume or mute feedback, vertically centered in `area`.
    fn draw_hud(&self, pen: Pen, area: D2D_RECT_F, alpha: f32) {
        let cy = (area.top + area.bottom) / 2.0;
        let x = area.left + 2.0;
        let paper = hex(PAPER, alpha);
        let (muted, word) = match self.hud_kind {
            Hud::Volume(level) => (None, format!("{}%", (level * 100.0).round() as i32)),
            Hud::Mute(muted) => (Some(muted), if muted { "Muted" } else { "Sound on" }.to_string()),
        };
        pen.color(paper);
        self.draw_speaker(pen, x, cy, muted);
        let Some(l) = pen.gfx.layout(&word, &pen.f.col_b, 200.0, 30.0) else { return };
        if let Hud::Volume(level) = self.hud_kind {
            let (x0, x1) = (x + 18.0, area.right - l.w - 10.0);
            if x1 > x0 {
                let bar = rect(x0, cy - 2.5, x1 - x0, 5.0);
                progress(pen, bar, level, hex(PAPER, alpha * 0.18), rgb(self.accent(), alpha));
            }
            pen.write(&l, area.right - l.w, cy - l.h / 2.0, paper);
        } else {
            pen.write(&l, x + 26.0, cy - l.h / 2.0, paper);
        }
    }

    /// A speaker in the brush's color: alone, or with a cross or one sound arc.
    fn draw_speaker(&self, pen: Pen, x: f32, cy: f32, muted: Option<bool>) {
        // One outline, so it also fades evenly.
        let outline = [(0.0, -3.0), (3.2, -3.0), (9.0, -7.0), (9.0, 7.0), (3.2, 3.0), (0.0, 3.0)];
        pen.solid(polygon(&pen.gfx.d2d, v2(x, cy), &outline));
        match muted {
            Some(true) => {
                pen.line(v2(x + 12.0, cy - 3.0), v2(x + 18.0, cy + 3.0), 1.6);
                pen.line(v2(x + 12.0, cy + 3.0), v2(x + 18.0, cy - 3.0), 1.6);
            }
            Some(false) => pen.stroke(arc_path(pen.gfx, v2(x + 8.0, cy), 6.5, -0.75, 0.75), 1.6),
            None => {}
        }
    }

    /// The closed bar's right end: the equalizer, or the speaker that says it
    /// can be clicked.
    fn draw_eq_end(&self, pen: Pen, a: f32) {
        let sp = self.speaker.value(self.now);
        if sp < 1.0 {
            self.draw_eq(pen, self.eq_rect, a * (1.0 - sp));
        }
        if sp > 0.0 {
            self.draw_speaker_hint(pen, a * sp);
        }
    }

    fn draw_speaker_hint(&self, pen: Pen, a: f32) {
        let r = self.eq_rect;
        pen.color(hex(if self.muted { GREY } else { PAPER }, a));
        self.draw_speaker(pen, r.left - 2.0, (r.top + r.bottom) / 2.0, Some(self.muted));
    }

    /// Fades the visualizer's end to black, to make room for the speaker.
    fn hide_viz_end(&self, pen: Pen, row: D2D_RECT_F, a: f32) {
        let (x0, x1) = (self.eq_rect.left - 20.0, self.eq_rect.right + 1.0);
        let stop = |position: f32, a: f32| D2D1_GRADIENT_STOP { position, color: hex(0, a) };
        let stops = [stop(0.0, 0.0), stop(0.45, a), stop(1.0, a)];
        let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES { startPoint: v2(x0, 0.0), endPoint: v2(x1, 0.0) };
        unsafe {
            let shade = pen
                .rt
                .CreateGradientStopCollection(&stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)
                .and_then(|s| pen.rt.CreateLinearGradientBrush(&props, None, &s));
            if let Ok(shade) = shade {
                let r = D2D_RECT_F { left: x0, top: row.top + 4.0, right: x1, bottom: row.bottom - 4.0 };
                pen.rt.FillRectangle(&r, &shade);
            }
        }
    }

    /// A small arrow on the cover: a click opens the music app.
    fn draw_arrow(&self, pen: Pen, c: Vector2, a: f32) {
        pen.fill(rect(c.X - 10.0, c.Y - 10.0, 20.0, 20.0), 6.0, hex(0x000000, a * 0.7));
        // One path: the lines would show where they overlap while fading.
        let path = || unsafe {
            let p = |x: f32, y: f32| v2(c.X + x, c.Y + y);
            let g = pen.gfx.d2d.CreatePathGeometry()?;
            let s = g.Open()?;
            s.BeginFigure(p(-4.0, 4.0), D2D1_FIGURE_BEGIN_HOLLOW);
            s.AddLine(p(4.0, -4.0));
            s.EndFigure(D2D1_FIGURE_END_OPEN);
            s.BeginFigure(p(-2.5, -4.0), D2D1_FIGURE_BEGIN_HOLLOW);
            s.AddLine(p(4.0, -4.0));
            s.AddLine(p(4.0, 2.5));
            s.EndFigure(D2D1_FIGURE_END_OPEN);
            s.Close()?;
            Result::Ok(g)
        };
        pen.color(hex(PAPER, a));
        pen.stroke(path().ok(), 1.6);
    }

    /// Shows the overlay for a moment.
    pub fn show_hud(&mut self, kind: Hud) {
        if let Hud::Mute(muted) = kind {
            self.muted = muted;
        }
        self.hud_kind = kind;
        self.hud.target = 1.0;
        let secs = if matches!(kind, Hud::Volume(_)) { 1.2 } else { 0.9 };
        self.hud_until = Some(Instant::now() + std::time::Duration::from_secs_f32(secs));
        self.kick();
    }

    #[cfg(feature = "dev")]
    pub fn clear_hud(&mut self) {
        self.hud.reset(0.0, 0.0);
        self.hud_until = None;
    }

    /// Whether a screen point is over the visible pill (for scroll-to-volume).
    pub fn hit_screen(&self, cfg: &Config, sx: i32, sy: i32) -> bool {
        let (lx, ly) = ((sx - self.pos.0) as f32 / self.k, (sy - self.pos.1) as f32 / self.k);
        self.pill_contains(cfg, lx, ly)
    }

    /// Hover controls on the slim bar: a timeline (with times) fades in where the
    /// song name was, and shuffle, repeat and play/pause pop out at its sides
    /// one after another, with a little overshoot.
    fn draw_hover_bar(&mut self, pen: Pen, row: D2D_RECT_F, (mut x0, right): (f32, f32), d: f32, alpha: f32) {
        let cy = (row.top + row.bottom) / 2.0;
        // staggered "pop": each button scales up from 0.5 with an overshoot
        let pop = |delay: f32| back_out(clamp01((d - delay) / 0.5));

        // play/pause at the far right, repeat beside it, shuffle on the left
        self.pop_button(pen, Cmd::Toggle, v2(right - 13.0, cy), pop(0.15), alpha, 0);
        let mut x1 = right - 32.0;
        if let Some(mode) = self.track.repeat {
            self.pop_button(pen, Cmd::Repeat, v2(x1 - 13.0, cy), pop(0.25), alpha, mode);
            x1 -= 32.0;
        }
        if let Some(on) = self.track.shuffle {
            self.pop_button(pen, Cmd::Shuffle, v2(x0 + 13.0, cy), pop(0.35), alpha, on as u8);
            x0 += 32.0;
        }

        // the timeline rises into the name's place
        let a = clamp01((d - 0.2) / 0.8) * alpha;
        let y = cy + (1.0 - a.max(0.0001) / alpha.max(0.0001)) * 8.0;
        if self.track.dur <= 0.0 || a <= 0.002 {
            return;
        }
        let pos = self.shown_pos();
        let (w0, w1) = self.draw_times(pen, pos, (x0 + 2.0, x1 - 2.0), y, a);
        let (x0, x1) = (x0 + w0 + 10.0, x1 - w1 - 10.0);
        if x1 <= x0 + 10.0 {
            return;
        }
        let frac = self.playhead(pos);
        progress(pen, rect(x0, y - 2.0, x1 - x0, 4.0), frac, hex(0xffffff, a * 0.16), rgb(self.accent(), a));
        if self.track.can_seek {
            let hit = D2D_RECT_F { left: x0 - 8.0, top: cy - 12.0, right: x1 + 8.0, bottom: cy + 12.0 };
            let over = self.mouse.is_some_and(|(mx, my)| contains(&hit, mx, my));
            pen.disc(v2(lerp(x0, x1, frac), y), if self.scrubbing || over { 6.0 } else { 4.5 }, hex(0xffffff, a));
            if self.drawer_armed() {
                self.timeline_hit = Some((hit, x0, x1));
            }
        }
    }

    /// Draws one hover button scaled by `s` around its center (for the pop).
    /// `state` is shuffle on/off or the repeat mode.
    fn pop_button(&mut self, pen: Pen, cmd: Cmd, c: Vector2, s: f32, alpha: f32, state: u8) {
        if s <= 0.001 {
            return;
        }
        let around = |size: f32| rect(c.X - size / 2.0, c.Y - size / 2.0, size, size);
        let br = around(if cmd == Cmd::Toggle { 28.0 } else { 26.0 });
        let a = alpha * clamp01(s);
        // scale around the button's center
        pen.transform(&self.zoomed(c.X * (1.0 - s), c.Y * (1.0 - s), s));
        self.button_glow(pen, cmd, br, a);
        if cmd == Cmd::Toggle {
            pen.color(hex(0xffffff, a));
            self.draw_icon(pen, cmd, br);
        } else {
            self.draw_mode(pen, cmd, around(22.0), state, a);
        }
        pen.transform(&self.xf());
        if self.drawer_armed() {
            self.buttons.push((cmd, br));
        }
    }

    fn drawer_armed(&self) -> bool {
        self.drawer_ready.is_some_and(|t| t.elapsed().as_secs_f32() >= DRAWER_ARM_SECS)
    }

    /// Soft circle behind a button under the mouse (brighter while pressed).
    fn button_glow(&self, pen: Pen, cmd: Cmd, br: D2D_RECT_F, a: f32) {
        if self.mouse.is_some_and(|(mx, my)| contains(&br, mx, my)) {
            let r = (br.right - br.left) / 2.0;
            let glow = if self.pressed == Some(cmd) { 0.28 } else { 0.16 };
            pen.disc(v2(br.left + r, br.top + r), r, hex(0xffffff, a * glow));
        }
    }

    /// Shuffle or repeat, in the accent color when it is on.
    fn draw_mode(&self, pen: Pen, cmd: Cmd, br: D2D_RECT_F, state: u8, a: f32) {
        let color = if state > 0 { rgb(self.accent(), a) } else { hex(GREY, a * 0.8) };
        pen.color(color);
        let (x, y) = (br.left + 4.0, br.top + 6.0);
        let head = |x: f32, y: f32| pen.solid(polygon(&pen.gfx.d2d, v2(x, y), &[(0.0, -3.0), (4.0, 0.0), (0.0, 3.0)]));
        if cmd == Cmd::Shuffle {
            // two crossing paths with arrowheads on the right
            unsafe {
                pen.rt.DrawLine(v2(x, y), v2(x + 11.0, y + 10.0), pen.b, 1.6, None);
                pen.rt.DrawLine(v2(x, y + 10.0), v2(x + 11.0, y), pen.b, 1.6, None);
            }
            head(x + 11.0, y);
            head(x + 11.0, y + 10.0);
            return;
        }
        let around = D2D_RECT_F { left: x, top: y, right: br.right - 4.0, bottom: br.bottom - 6.0 };
        pen.outline(around, 3.5, 1.6, color);
        // arrow on the top edge, pointing right
        head(x + 9.0, y);
        if state == 1 {
            // repeat one song: a small "1" in the middle
            if let Some(l) = pen.gfx.layout("1", &pen.f.small, 20.0, 20.0) {
                let (cx, cy) = ((around.left + around.right) / 2.0, (around.top + around.bottom) / 2.0);
                pen.write(&l, cx - l.w / 2.0, cy - l.h / 2.0, color);
            }
        }
    }

    fn draw_eq(&self, pen: Pen, r: D2D_RECT_F, alpha: f32) {
        pen.color(rgb(self.accent(), alpha));
        let n = 5;
        let bw = (r.right - r.left) / (n * 2 - 1) as f32;
        let h_total = r.bottom - r.top;
        let cy = (r.top + r.bottom) / 2.0;
        const STATIC: [f32; 5] = [0.5, 0.9, 0.65, 0.95, 0.4];
        for (i, &still) in STATIC.iter().enumerate().take(n) {
            let active =
                if self.anim_bars { self.eq[[0, 1, 2, 3, 1][i]] * [1.0, 1.0, 1.0, 1.0, 0.75][i] } else { still };
            let lvl = lerp(0.18, active, self.play.value);
            let h = (h_total * lvl).max(bw);
            let x = r.left + i as f32 * bw * 2.0;
            pen.bar(rect(x, cy - h / 2.0, bw, h), bw / 2.0);
        }
    }

    fn draw_marquee(&self, pen: Pen, tr: D2D_RECT_F, alpha: f32, ch: f32, lift: f32) {
        let Some(title) = &self.lay.title else { return };
        let artist_w = self.lay.artist.as_ref().map_or(0.0, |a| a.w);
        let total = title.w + artist_w;
        let overflow = total > tr.right - tr.left;
        let offset = if overflow { self.marquee } else { 0.0 };
        let cy = (tr.top + tr.bottom) / 2.0;
        let y = cy - title.h / 2.0 - lift;

        let rise = if reduced() { 0.0 } else { 8.0 };

        unsafe { pen.rt.PushAxisAlignedClip(&tr, D2D1_ANTIALIAS_MODE_ALIASED) };
        if ch < 1.0 {
            if let Some(p) = &self.lay.prev_title {
                pen.write(p, tr.left, y - ch * rise, hex(PAPER, alpha * (1.0 - ch)));
            }
        }
        let dy = (1.0 - ch) * rise;
        let copies = if overflow { 2 } else { 1 };
        for c in 0..copies {
            let x = tr.left - offset + c as f32 * (total + MARQUEE_GAP);
            pen.write(title, x, y + dy, hex(PAPER, alpha * ch));
            if let Some(a) = &self.lay.artist {
                pen.write(a, x + title.w, y + dy, hex(GREY, alpha * ch));
            }
        }
        unsafe { pen.rt.PopAxisAlignedClip() };
    }

    /// Play, pause or skip, in the color set last.
    fn draw_icon(&self, pen: Pen, cmd: Cmd, br: D2D_RECT_F) {
        let c = v2((br.left + br.right) / 2.0, (br.top + br.bottom) / 2.0);
        // `x0` to `x1`, twice `h` high where it is widest.
        let arrow = |x0: f32, x1: f32, h: f32| pen.solid(polygon(&pen.gfx.d2d, c, &[(x0, -h), (x1, 0.0), (x0, h)]));
        match cmd {
            Cmd::Toggle if self.track.playing => {
                let u = 8.5;
                let w = u * 0.34;
                for x in [-u * 0.5, u * 0.5 - w] {
                    pen.bar(rect(c.X + x, c.Y - u * 0.62, w, u * 1.24), w / 3.0);
                }
            }
            Cmd::Toggle => arrow(-3.57, 5.95, 5.61),
            _ => {
                let d = if cmd == Cmd::Next { 1.0 } else { -1.0 };
                for off in [-2.25 * d, 2.25 * d] {
                    arrow(off - 2.4 * d, off + 2.4 * d, 3.0);
                }
            }
        }
    }

    // ------------------------------------------------------------- input

    fn pill_contains(&self, cfg: &Config, x: f32, y: f32) -> bool {
        let r = self.pill_rect(cfg);
        x >= r.left - 2.0 && x <= r.right + 2.0 && y >= r.top - 2.0 && y <= r.bottom + 4.0
    }

    fn btn_at(&self, x: f32, y: f32) -> Option<Cmd> {
        self.buttons.iter().find(|(_, r)| contains(r, x, y)).map(|(c, _)| *c)
    }

    fn over_viz(&self, x: f32, y: f32) -> bool {
        self.viz_hit.is_some_and(|r| contains(&r, x, y))
    }

    /// Whether a point is on the equalizer's end of the closed bar.
    fn eq_at(&self, cfg: &Config, x: f32, y: f32) -> bool {
        let closed = !self.hover && self.expand.value <= 0.05 && self.drawer.value <= 0.05;
        closed
            && self.track.active
            && !self.dragging
            && !self.swiping
            && self.pill_contains(cfg, x, y)
            && x > self.pill_rect(cfg).right - EQ_W
    }

    fn over_cover(&self, x: f32, y: f32) -> bool {
        self.cover_hit.is_some_and(|r| contains(&r, x, y))
    }

    /// Where on the timeline (0..1) a point is, if it's over the timeline.
    fn timeline_frac(&self, x: f32, y: f32, anywhere: bool) -> Option<f32> {
        let (hit, x0, x1) = self.timeline_hit?;
        (anywhere || contains(&hit, x, y)).then(|| ((x - x0) / (x1 - x0).max(1.0)).clamp(0.0, 1.0))
    }

    fn logical(&self, x: i32, y: i32) -> (f32, f32) {
        ((x + self.shown.0) as f32 / self.k, (y + self.shown.1) as f32 / self.k)
    }

    pub fn over_button(&self) -> bool {
        self.mouse.is_some_and(|(x, y)| {
            self.btn_at(x, y).is_some()
                || self.over_cover(x, y)
                || self.over_viz(x, y)
                || self.in_eq
                || self.timeline_frac(x, y, false).is_some()
        })
    }

    fn set_hover(&mut self, want: bool) {
        if want && self.awake {
            return; // it opens a moment later by itself
        }
        if want == self.hover {
            self.hover_pending = None;
        } else if self.hover_pending.map(|p| p.0) != Some(want) {
            self.hover_pending = Some((want, Instant::now()));
            self.kick();
        }
    }

    pub fn mouse_move(&mut self, x: i32, y: i32, cfg: &Config) {
        if self.tucked {
            return; // on its way here when the notch let go of the mouse
        }
        let (lx, ly) = self.logical(x, y);
        self.mouse = Some((lx, ly));
        if !self.tracking {
            let mut tme = TRACKMOUSEEVENT {
                cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: self.hwnd,
                dwHoverTime: 0,
            };
            unsafe {
                let _ = TrackMouseEvent(&mut tme);
            }
            self.tracking = true;
            self.doubt = false; // it tells about the pointer again
        }
        if self.scrubbing {
            if let Some(f) = self.timeline_frac(lx, ly, true) {
                self.scrub_frac = f;
            }
            self.kick();
            return;
        }
        let was = self.in_eq;
        self.look_at_eq(cfg);
        self.set_hover(self.pill_contains(cfg, lx, ly) && !self.in_eq);
        if self.expand.value > 0.3 || self.drawer.value > 0.3 || self.in_eq != was {
            self.kick(); // button hover highlight
        }
    }

    /// Whether a point of the screen is on the bar or the player.
    fn pointer_on_it(&self, cfg: &Config, at: Option<(i32, i32)>) -> bool {
        at.is_some_and(|(x, y)| {
            let (x, y) = self.logical(x - self.pos.0 - self.shown.0, y - self.pos.1 - self.shown.1);
            self.pill_contains(cfg, x, y)
        })
    }

    /// Windows says the pointer left. `at` is where it is on the screen.
    pub fn mouse_leave(&mut self, cfg: &Config, at: Option<(i32, i32)>) {
        if self.tucked {
            return;
        }
        self.tracking = false;
        // Windows only notices a resting pointer when it moves. Until then it
        // says at once that it left, and the notch would tuck, wake, open and
        // tuck again for as long as the pointer rests there. So watch it here.
        self.doubt = self.held || (self.covered && self.pointer_on_it(cfg, at));
        if self.doubt {
            self.arm_tuck(Instant::now());
            return;
        }
        self.mouse = None;
        self.in_eq = false;
        if !self.dragging && !self.scrubbing {
            self.set_hover(false);
        }
        let now = Instant::now();
        self.stay_until = Some(now + LEAVE);
        self.arm_tuck(now);
        self.kick();
    }

    /// Screen position of the collapsed pill's top-left corner for a config.
    fn collapsed_origin(&self, cfg: &Config) -> (f32, f32) {
        let r = self.mon.rect;
        let cw = COLLAPSED.0 * self.k;
        let x = match cfg.anchor {
            0 => (r.left + cfg.x_off) as f32,
            2 => (r.right - cfg.x_off) as f32 - cw,
            _ => (r.left + (r.right - r.left) / 2 + cfg.x_off) as f32 - cw / 2.0,
        };
        // On a smaller screen than it was placed on, it stays at the bottom.
        let room = (r.bottom - r.top - (COLLAPSED.1 * self.k).round() as i32).max(0);
        (x, (r.top + cfg.y_off.clamp(0, room)) as f32)
    }

    pub fn lbutton_down(&mut self, x: i32, y: i32, cfg: &Config) {
        let (lx, ly) = self.logical(x, y);
        self.pressed = self.btn_at(lx, ly);
        self.pressed_cover = self.pressed.is_none() && self.over_cover(lx, ly);
        self.pressed_viz =
            self.pressed.is_none() && !self.pressed_cover && (self.over_viz(lx, ly) || self.eq_at(cfg, lx, ly));
        if self.pressed.is_none() && !self.pressed_cover && !self.pressed_viz {
            if let Some(f) = self.timeline_frac(lx, ly, false) {
                self.scrubbing = true;
                self.scrub_frac = f;
            }
        }
        let mut cursor = POINT::default();
        unsafe {
            let _ = GetCursorPos(&mut cursor);
        }
        self.drag = Some(Drag { cursor, pill: self.collapsed_origin(cfg) });
        self.kick();
    }

    /// The mouse button went up somewhere else: nothing was clicked. Returns
    /// whether the notch was being moved; it stays where it is.
    pub fn let_go(&mut self, cfg: &Config) -> bool {
        let moved = self.dragging;
        if self.drag.take().is_some() {
            (self.pressed, self.pressed_cover, self.pressed_viz) = (None, false, false);
            (self.dragging, self.scrubbing, self.swiping, self.swipe_dx) = (false, false, false, 0.0);
            self.swipe.target = 0.0;
            self.update_targets(cfg);
        }
        moved
    }

    /// What a click asked for: a command, a seek, focusing the player, or the end of a drag.
    pub fn lbutton_up(&mut self, x: i32, y: i32, cfg: &Config) -> Click {
        let (lx, ly) = self.logical(x, y);
        let mut out = Click::default();
        let mut cmd = None;
        if let Some(p) = self.pressed.take() {
            if self.btn_at(lx, ly) == Some(p) {
                cmd = Some(p);
                // Optimistic UI - Windows confirms a moment later. The song's clock
                // waits for that: the player may still be loading.
                self.guess(2500);
                match p {
                    Cmd::Toggle => {
                        self.track.pos = self.track.position();
                        self.track.playing = !self.track.playing;
                        self.track.stalled = self.track.playing;
                    }
                    Cmd::Shuffle => self.track.shuffle = self.track.shuffle.map(|on| !on),
                    Cmd::Repeat => self.track.repeat = self.track.repeat.map(|m| [2, 0, 1][m.min(2) as usize]),
                    _ => {}
                }
            }
        }
        // A click (no drag in between) on the cover opens the player; on the
        // equalizer or the visualizer it mutes / unmutes.
        let still = !self.dragging && !self.swiping;
        if std::mem::take(&mut self.pressed_cover) && self.over_cover(lx, ly) && still {
            out.focus = true;
        }
        if std::mem::take(&mut self.pressed_viz) && (self.over_viz(lx, ly) || self.eq_at(cfg, lx, ly)) && still {
            out.mute = true;
        }
        if std::mem::take(&mut self.scrubbing) && self.track.dur > 0.0 {
            let secs = self.scrub_frac as f64 * self.track.dur;
            out.seek = Some(secs);
            if (secs - self.track.position()).abs() > 1.5 {
                self.guess(3000); // closer than that isn't reported back
            }
            self.track.pos = secs;
            self.track.at = Some(Instant::now());
        }
        if self.swiping {
            self.swiping = false;
            self.swipe.target = 0.0; // spring back
            if self.swipe_dx >= SWIPE_SKIP {
                cmd = Some(Cmd::Next);
            } else if self.swipe_dx <= -SWIPE_SKIP {
                cmd = Some(Cmd::Prev);
            }
            self.swipe_dx = 0.0;
        }
        let dragged = self.dragging;
        self.drag = None;
        self.dragging = false;
        self.update_targets(cfg);
        out.cmd = cmd;
        out.dragged = dragged;
        out
    }

    /// Moves the notch while dragging. Returns true when the config changed.
    pub fn drag_move(&mut self, cfg: &mut Config) -> bool {
        let Some((d_cursor, d_pill)) = self.drag.as_ref().map(|d| (d.cursor, d.pill)) else { return false };
        let mut cur = POINT::default();
        unsafe {
            let _ = GetCursorPos(&mut cur);
        }
        let (dx, dy) = (cur.x - d_cursor.x, cur.y - d_cursor.y);
        // Locked + no hover-expand: a horizontal drag skips tracks instead.
        let swipe_mode = cfg.locked && !cfg.expand_on_hover && self.track.active;
        // Moving after pressing a button, the cover or the visualizer means "drag",
        // not "click": drop the press and move (or swipe) instead.
        if dx.abs() + dy.abs() > 5 && !self.scrubbing {
            self.pressed = None;
            self.pressed_cover = false;
            self.pressed_viz = false;
        }
        let busy = self.scrubbing;
        if swipe_mode && !busy && (self.swiping || dx.abs() + dy.abs() > 5) {
            self.swiping = true;
            self.swipe_dx = dx as f32 / self.k;
            let v = (self.swipe_dx * 0.5).clamp(-28.0, 28.0);
            self.swipe.reset(v, v);
            self.kick();
            return false;
        }
        if !self.dragging {
            if cfg.locked || busy || dx.abs() + dy.abs() <= 5 {
                return false;
            }
            self.dragging = true;
            self.update_targets(cfg);
        }
        let (px, py) = (d_pill.0 + dx as f32, d_pill.1 + dy as f32);
        let under_mouse = || mon_info(unsafe { MonitorFromPoint(cur, MONITOR_DEFAULTTONEAREST) });
        let Some(mon) = self.stage.clone().or_else(under_mouse) else { return false };
        let r = mon.rect;
        let k = self.k;
        let snap = 22.0 * k;
        let (cw, chh) = (COLLAPSED.0 * k, COLLAPSED.1 * k);
        // Horizontal: snap flush into the left/right edge, or to the center.
        if px - (r.left as f32) < snap {
            cfg.anchor = 0;
            cfg.x_off = 0;
        } else if (r.right as f32) - (px + cw) < snap {
            cfg.anchor = 2;
            cfg.x_off = 0;
        } else {
            let mut x_off = (px + cw / 2.0) as i32 - (r.left + (r.right - r.left) / 2);
            if (x_off.abs() as f32) < snap {
                x_off = 0;
            }
            cfg.anchor = 1;
            cfg.x_off = x_off;
        }
        // Vertical: snap to the top or bottom edge.
        let max_y = (mon.height() as f32 - chh).max(0.0);
        let mut y_off = py - r.top as f32;
        if y_off < snap {
            y_off = 0.0;
        } else if max_y - y_off < snap {
            y_off = max_y;
        }
        cfg.y_off = y_off.clamp(0.0, max_y).round() as i32;
        cfg.monitor = mon.name;
        true
    }

    /// Plays a made-up song with a generated cover (welcome tour, screenshots).
    pub fn play_demo(&mut self, gfx: &Gfx, cfg: &Config, song: usize) {
        // title, artist, length, sky (top, bottom), sun position
        type Song = (&'static str, &'static str, f64, [f32; 3], [f32; 3], (f32, f32));
        const SONGS: [Song; DEMO_SONGS] = [
            ("Midnight Drive", "Neon Coast", 214.0, [0.306, 0.128, 0.62], [0.85, 0.36, 0.38], (0.68, 0.34)),
            ("Paper Boats", "Low Tide Club", 187.0, [0.05, 0.22, 0.34], [0.16, 0.62, 0.58], (0.30, 0.40)),
            ("Second Summer", "Porch Lights", 241.0, [0.42, 0.16, 0.10], [0.95, 0.62, 0.22], (0.52, 0.62)),
        ];
        let i = song % DEMO_SONGS;
        let (title, artist, dur, top, bottom, sun_at) = SONGS[i];
        let first = !self.track.active;
        let t = Track {
            active: true,
            title: title.into(),
            artist: artist.into(),
            playing: true,
            pos: if i == 0 { 83.0 } else { 0.0 },
            dur,
            at: Some(Instant::now()),
            key: 0xdead_beef + i as u64,
            cover: Cover::Wait, // made below
            can_seek: true,
            shuffle: if first { Some(false) } else { self.track.shuffle },
            repeat: if first { Some(2) } else { self.track.repeat },
            ..Default::default()
        };
        self.on_media(gfx, cfg, t);
        let n = 168u32;
        let mut px = vec![0u8; (n * n * 4) as usize];
        for y in 0..n {
            for x in 0..n {
                let (fx, fy) = (x as f32 / n as f32, y as f32 / n as f32);
                let d = ((fx - sun_at.0).powi(2) + (fy - sun_at.1).powi(2)).sqrt();
                let sun = (1.0 - d / 0.22).clamp(0.0, 1.0);
                let at = ((y * n + x) * 4) as usize;
                for (c, glow) in [0.4, 0.35, 0.1].into_iter().enumerate() {
                    let v = lerp(top[c], bottom[c], fy) + sun * glow;
                    px[at + 2 - c] = (v.min(1.0) * 255.0) as u8;
                }
                px[at + 3] = 255;
            }
        }
        self.set_cover(Some((px, n)), cfg);
    }

    /// The first demo song, frozen mid-play for screenshots.
    #[cfg(feature = "dev")]
    pub fn demo(&mut self, gfx: &Gfx, cfg: &Config) {
        self.track.active = false;
        self.play_demo(gfx, cfg, 0);
        self.lay.prev_title = None;
        self.end_change();
        self.name_until = None;
        for i in 0..HIST {
            let x = i as f32;
            self.hist[i] = (0.55 + 0.4 * (x * 0.5).sin() * (x * 0.13 + 1.0).cos()).clamp(0.05, 1.0) * (1.0 - x / 90.0);
        }
        self.level = 0.8;
    }

    /// Fully opened by the mouse (not by a peek or a preview).
    pub fn opened_by_mouse(&self) -> bool {
        self.hover && self.force_hover.is_none() && self.expand.value > 0.9
    }

    /// Opens the full player for a moment, whatever hovering is set to do.
    pub fn peek(&mut self, cfg: &Config) {
        self.peek_until = Some(Instant::now() + std::time::Duration::from_secs_f32(PEEK_SECS));
        self.update_targets(cfg);
    }

    /// Starts invisible, so the next frames fade it in.
    pub fn fade_in(&mut self) {
        self.vis.reset(0.0, 1.0);
    }

    /// Screen to window coordinates, for scripted input.
    #[cfg(feature = "dev")]
    pub fn to_client(&self, sx: i32, sy: i32) -> (i32, i32) {
        (sx - self.pos.0 - self.shown.0, sy - self.pos.1 - self.shown.1)
    }

    /// Which edges of the screen it sits on: (top, bottom, left or right).
    pub fn edges(&self) -> (bool, bool, bool) {
        (self.e_top, self.e_bottom, self.e_left || self.e_right)
    }

    /// Draws the current frame into another target, in that target's pixels.
    #[cfg(feature = "dev")]
    pub fn blit(&self, rt: &ID2D1RenderTarget) {
        let (x0, y0, x1, y1) = self.shown;
        if self.bits.is_null() || x1 <= x0 || y1 <= y0 {
            return;
        }
        let (w, h) = ((x1 - x0) as u32, (y1 - y0) as u32);
        unsafe {
            let props = D2D1_BITMAP_PROPERTIES { pixelFormat: rt.GetPixelFormat(), dpiX: 96.0, dpiY: 96.0 };
            let start = self.bits.add(((y0 * self.dib_w + x0) * 4) as usize);
            let size = D2D_SIZE_U { width: w, height: h };
            if let Ok(bmp) = rt.CreateBitmap(size, Some(start as *const _), (self.dib_w * 4) as u32, &props) {
                let to = rect((self.pos.0 + x0) as f32, (self.pos.1 + y0) as f32, w as f32, h as f32);
                rt.DrawBitmap(&bmp, Some(&to), 1.0, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, None);
            }
        }
    }

    /// Screenshots: skip the song-start intro (name before visualizer, and the peek).
    pub fn skip_name_intro(&mut self) {
        self.name_until = None;
        self.peek_until = None;
    }

    /// Runs a few equalizer-only frames through the partial redraw path
    /// (screenshot mode uses this so the optimization is exercised too).
    #[cfg(feature = "dev")]
    pub fn eq_frames(&mut self, gfx: &Gfx, cfg: &Config, n: usize) {
        for f in 0..n {
            for i in 0..4 {
                self.eq[i] = 0.3 + 0.7 * ((f + i * 3) % 5) as f32 / 4.0;
            }
            self.hist.rotate_right(1);
            self.partial_viz = self.viz.value > 0.5;
            self.partial_text = false;
            self.render_frame(gfx, cfg, true);
        }
    }

    #[cfg(feature = "dev")]
    /// Saves the current frame as a PNG (developer screenshot mode).
    pub fn save_png(&self, gfx: &Gfx, path: &str) {
        let w = self.size.0;
        if self.bits.is_null() {
            return;
        }
        let (x0, y0, x1, y1) = self.shown;
        let (cw, ch) = (x1 - x0, y1 - y0);
        let start = ((y0 * w + x0) * 4) as usize;
        let len = ((ch - 1) * w * 4 + cw * 4) as usize;
        let px = unsafe { std::slice::from_raw_parts(self.bits.add(start), len) };
        let _ = gfx.save_png(cw as u32, ch as u32, (w * 4) as u32, px, path);
    }
}

impl Drop for Notch {
    fn drop(&mut self) {
        self.clock.set(3);
        unsafe {
            if !self.old_bmp.is_invalid() {
                SelectObject(self.memdc, self.old_bmp);
            }
            if !self.dib.is_invalid() {
                let _ = DeleteObject(self.dib.into());
            }
            let _ = DeleteDC(self.memdc);
        }
    }
}

/// A bar that is filled up to `frac` of its length.
fn progress(pen: Pen, r: D2D_RECT_F, frac: f32, rest: D2D1_COLOR_F, done: D2D1_COLOR_F) {
    let h = r.bottom - r.top;
    pen.fill(r, h / 2.0, rest);
    pen.fill(rect(r.left, r.top, ((r.right - r.left) * frac).max(h), h), h / 2.0, done);
}

/// An open arc of radius `r` around `c`, from angle `a0` to `a1` (radians).
fn arc_path(gfx: &Gfx, c: Vector2, r: f32, a0: f32, a1: f32) -> Option<ID2D1PathGeometry> {
    unsafe {
        let g = gfx.d2d.CreatePathGeometry().ok()?;
        let s = g.Open().ok()?;
        s.BeginFigure(v2(c.X + r * a0.cos(), c.Y + r * a0.sin()), D2D1_FIGURE_BEGIN_HOLLOW);
        s.AddArc(&D2D1_ARC_SEGMENT {
            point: v2(c.X + r * a1.cos(), c.Y + r * a1.sin()),
            size: D2D_SIZE_F { width: r, height: r },
            rotationAngle: 0.0,
            sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE,
            arcSize: D2D1_ARC_SIZE_SMALL,
        });
        s.EndFigure(D2D1_FIGURE_END_OPEN);
        s.Close().ok()?;
        Some(g)
    }
}

/// How light a color looks (0..1).
fn luminance(c: [f32; 3]) -> f32 {
    let lin = |v: f32| if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) };
    0.2126 * lin(c[0]) + 0.7152 * lin(c[1]) + 0.0722 * lin(c[2])
}

/// Puts see-through covers on black, so the record behind never shows.
fn opaque(mut px: Option<(Vec<u8>, u32)>) -> Option<(Vec<u8>, u32)> {
    if let Some((px, _)) = &mut px {
        px.chunks_exact_mut(4).for_each(|p| p[3] = 255);
    }
    px
}

/// Mixes in white until a cover color is easy to see on the black notch
/// (4.5:1 contrast). Deep blues and reds need it.
fn readable(c: [f32; 3]) -> [f32; 3] {
    let mut out = c;
    for step in 1..=20 {
        if luminance(out) >= 0.175 {
            break;
        }
        out = c.map(|v| lerp(v, 1.0, step as f32 / 20.0));
    }
    out
}

/// Whether most of a cover's edge is nearly black, like the notch behind it.
fn has_dark_edge(px: &[u8], n: u32) -> bool {
    let n = n as usize;
    if n == 0 || px.len() < n * n * 4 {
        return false;
    }
    let dark = |x: usize, y: usize| px[(y * n + x) * 4..][..3].iter().all(|c| *c < 28);
    let last = n - 1;
    let count: usize =
        (0..n).map(|i| [dark(i, 0), dark(i, last), dark(0, i), dark(last, i)].iter().filter(|d| **d).count()).sum();
    count * 2 > n * 4
}

/// A plausible level for parts of a song played before the notch listened.
fn made_up(x: f32) -> f32 {
    let v = ((x * 0.9).sin() * 0.55 + (x * 0.23 + 1.0).sin() * 0.35 + (x * 2.7).sin() * 0.18).abs();
    (0.15 + v).min(1.0) * 0.85
}

/// Height of one hill layer at `x`, tapered into both ends.
fn hill_height(bumps: &[(f32, f32, f32); 4], k: usize, x: f32, x0: f32, end: f32, max_h: f32) -> f32 {
    let taper = ease(((x - x0) / 16.0).min(1.0)) * ease(((end - x) / 12.0).min(1.0));
    let mut h = 0.0;
    for &(c, sg, amp) in bumps.iter().take(k) {
        let d = (x - c) / sg;
        h += amp * (-d * d).exp();
    }
    // Soft limit: loud passages round off toward the top instead of being sliced flat.
    max_h * (h / max_h).tanh() * taper
}

/// Ease-out with a small overshoot, for things that "pop" in.
fn back_out(x: f32) -> f32 {
    if x <= 0.0 {
        return 0.0;
    }
    let (c1, c3) = (1.70158, 2.70158);
    let t = x - 1.0;
    1.0 + c3 * t * t * t + c1 * t * t
}

fn fmt_time(sec: f64) -> String {
    let s = sec.max(0.0) as u64;
    format!("{}:{:02}", s / 60, s % 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn black_covers_get_an_edge() {
        let n = 64;
        let cover = |f: fn(usize, usize) -> u8| -> Vec<u8> {
            (0..n * n).flat_map(|i| [f(i % n, i / n); 4].map(|v| v.max(1))).collect()
        };
        assert!(has_dark_edge(&cover(|_, _| 0), n as u32));
        assert!(has_dark_edge(&cover(|x, y| if (8..56).contains(&x) && (8..56).contains(&y) { 255 } else { 10 }), 64));
        assert!(!has_dark_edge(&cover(|_, _| 90), n as u32));
        assert!(!has_dark_edge(&cover(|_, y| if y == 0 { 0 } else { 200 }), n as u32)); // one dark side
        assert!(!has_dark_edge(&[], 64));
    }

    /// The first demo song on a pretend screen, with the player open or closed.
    fn playing(gfx: &Gfx, cfg: &Config, open: bool) -> Notch {
        let mut n = Notch::new(HWND::default());
        let r = RECT { left: 0, top: 0, right: 1920, bottom: 1080 };
        n.stage = Some(Mon { name: String::new(), rect: r, work: r, primary: true, dpi: 96 });
        n.reposition(cfg);
        n.play_demo(gfx, cfg, 0);
        n.skip_name_intro();
        n.hover = open;
        n.update_targets(cfg);
        n.springs().into_iter().for_each(|s| s.snap());
        n.palette = n.palette_target;
        n.render(gfx, cfg);
        n
    }

    fn pixels(n: &Notch) -> Vec<u8> {
        unsafe {
            let _ = GdiFlush();
            std::slice::from_raw_parts(n.bits, (n.dib_w * n.dib_h * 4) as usize).to_vec()
        }
    }

    fn start_com() {
        unsafe {
            let _ = windows::Win32::System::Com::CoInitialize(None);
        }
    }

    #[test]
    fn a_press_that_never_ends_is_forgotten() {
        start_com();
        let (gfx, cfg) = (Gfx::new().unwrap(), Config::default());
        let mut n = playing(&gfx, &cfg, true);
        let hit = n.timeline_hit.unwrap().0;
        let (x, y) = (((hit.left + hit.right) / 2.0) as i32 - n.shown.0, hit.bottom as i32 - 14 - n.shown.1);
        n.lbutton_down(x, y, &cfg);
        assert!(n.scrubbing && !n.let_go(&cfg));
        assert!(!n.scrubbing && n.drag.is_none());
        assert!(n.lbutton_up(x, y, &cfg).seek.is_none());
    }

    #[test]
    fn a_hidden_notch_rests() {
        start_com();
        let (gfx, cfg) = (Gfx::new().unwrap(), Config::default());
        let mut n = playing(&gfx, &cfg, false);
        n.tick(&gfx, &cfg);
        assert!(!n.is_idle());
        n.hidden = true;
        n.tick(&gfx, &cfg);
        assert!(n.is_idle());
        n.hidden = false;
        n.update_targets(&cfg);
        assert!(!n.is_idle());
    }

    /// Pressing play while the player has nothing to play: the timeline stays
    /// where it is, and the button goes back to what is really going on.
    #[test]
    fn a_play_that_does_nothing_is_taken_back() {
        start_com();
        let gfx = Gfx::new().unwrap();
        let cfg = Config { peek_on_change: false, ..Default::default() };
        let mut n = playing(&gfx, &cfg, true);
        n.track.playing = false;
        n.track.pos = 5.0;
        n.guess(200);
        (n.track.playing, n.track.stalled) = (true, true);
        std::thread::sleep(std::time::Duration::from_millis(120));
        n.tick(&gfx, &cfg);
        assert!(n.track.playing && n.track.position() == 5.0);
        std::thread::sleep(std::time::Duration::from_millis(120));
        n.tick(&gfx, &cfg);
        assert!(!n.track.playing && n.guessed.is_none() && n.track.position() == 5.0);
        // If the player does start, its word counts.
        n.guess(50);
        n.on_media(&gfx, &cfg, Track { playing: true, at: Some(Instant::now()), ..n.track.clone() });
        std::thread::sleep(std::time::Duration::from_millis(80));
        n.tick(&gfx, &cfg);
        assert!(n.track.playing && n.track.position() > 5.0);
    }

    /// Only the change itself may redraw the whole open player.
    #[test]
    fn a_song_change_goes_back_to_cheap_frames() {
        start_com();
        let gfx = Gfx::new().unwrap();
        for accent_cover in [false, true] {
            let cfg = Config { accent_cover, peek_on_change: false, volume_hint: 1, ..Default::default() };
            let mut n = playing(&gfx, &cfg, true);
            let run = |n: &mut Notch, ms| {
                let (start, mut cheap) = (Instant::now(), 0);
                while start.elapsed().as_millis() < ms {
                    n.tick(&gfx, &cfg);
                    cheap += n.partial_open as u32;
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                cheap
            };
            assert!(run(&mut n, 60) > 2);
            n.play_demo(&gfx, &cfg, 1);
            assert_eq!(run(&mut n, 400), 0);
            assert_eq!(n.pictures.len(), 1);
            run(&mut n, 250); // the colors may take a moment longer
            assert!(n.timer_ms == 33 && n.partial_open, "accent_cover {accent_cover}");
            n.track.at = None;
            (n.partial_open, n.row_due) = (true, true);
            n.render_frame(&gfx, &cfg, true);
            let partial = pixels(&n);
            n.render(&gfx, &cfg);
            assert!(partial == pixels(&n));
        }
    }

    #[test]
    fn a_new_size_is_not_a_new_cover() {
        start_com();
        let gfx = Gfx::new().unwrap();
        let cfg = Config::default();
        let mut n = playing(&gfx, &cfg, true);
        n.swap = Change::new();
        (n.cover_thumb_id, n.cover_stale) = (5, true);
        n.track.cover = Cover::Art(5, Default::default());
        n.take_cover(&gfx, &cfg);
        assert!(!n.swap.moving() && n.pictures.len() == 1 && !n.cover_stale);
        n.track.cover = Cover::None;
        n.play_demo(&gfx, &cfg, 1);
        assert!(n.swap.moving() && n.pictures.len() == 2);
    }

    #[test]
    fn the_equalizer_can_be_clicked_without_opening_anything() {
        start_com();
        let gfx = Gfx::new().unwrap();
        for (expand_on_hover, idle_view) in [(true, 0), (false, 0), (true, 1)] {
            let cfg = Config { expand_on_hover, idle_view, ..Default::default() };
            let mut n = playing(&gfx, &cfg, false);
            let r = n.pill_rect(&cfg);
            let at = |n: &Notch, x: f32| ((x * n.k) as i32 - n.shown.0, 19 - n.shown.1);
            let (x, y) = at(&n, r.right - 20.0);
            n.mouse_move(x, y, &cfg);
            assert!(n.hover_pending.is_none() && n.over_button() && std::mem::take(&mut n.want_mute));
            n.lbutton_down(x, y, &cfg);
            assert!(n.lbutton_up(x, y, &cfg).mute);
            let (x, y) = at(&n, r.right - EQ_W - 4.0);
            n.mouse_move(x, y, &cfg);
            assert!(n.hover_pending.is_some_and(|p| p.0) && !n.in_eq && !n.want_mute);
        }
        // Once open, that corner is part of the player like any other.
        let cfg = Config::default();
        let mut n = playing(&gfx, &cfg, true);
        let x = (n.pill_rect(&cfg).right - 20.0) as i32 - n.shown.0;
        n.mouse_move(x, 19 - n.shown.1, &cfg);
        assert!(!n.in_eq && n.hover_pending.is_none());
    }

    #[test]
    fn hints_stop_once_they_are_known() {
        start_com();
        let gfx = Gfx::new().unwrap();
        for (clicks, shows) in [(0, 1.0), (HINT_CLICKS - 1, 1.0), (HINT_CLICKS, 0.0)] {
            let cfg = Config { cover_clicks: clicks, mute_clicks: clicks, ..Default::default() };
            let later = Instant::now() + std::time::Duration::from_secs(1);
            let mut n = playing(&gfx, &cfg, true);
            n.mouse = n.cover_hit.map(|r| (r.left + 20.0, r.top + 20.0));
            n.step_hints(&cfg, Instant::now());
            assert_eq!((n.arrow.value(later), n.speaker.value(later)), (shows, 0.0));
            let mut n = playing(&gfx, &cfg, false);
            n.mouse = Some((n.pill_rect(&cfg).right - 10.0, 19.0));
            n.step_hints(&cfg, Instant::now());
            assert_eq!((n.arrow.value(later), n.speaker.value(later)), (0.0, shows));
        }
    }

    #[test]
    fn reduced_motion_changes_size_at_once() {
        start_com();
        let gfx = Gfx::new().unwrap();
        crate::anim::set_reduced(true);
        let cfg = Config { peek_on_change: false, ..Default::default() };
        let mut n = playing(&gfx, &cfg, false);
        std::thread::sleep(std::time::Duration::from_millis(160));
        n.tick(&gfx, &cfg);
        assert_eq!(n.dip(), 1.0);
        n.hover = true;
        n.update_targets(&cfg);
        n.tick(&gfx, &cfg);
        assert!(n.w.value == EXPANDED.0 && n.h.value == EXPANDED.1 && n.expand.value == 1.0 && n.dip() < 0.5);
        let spin = n.spin;
        n.play_demo(&gfx, &cfg, 1);
        std::thread::sleep(std::time::Duration::from_millis(50));
        n.tick(&gfx, &cfg);
        assert!(n.swap.slide(n.now) == 1.0 && n.swap.back(n.now).is_none() && n.spin == spin);
        assert!(n.pictures.len() == 2 && n.swap.text(n.now).0 > 0.0); // still crossfading
        crate::anim::set_reduced(false);
    }

    /// The open player at rest redraws only what moves. That must give exactly
    /// the picture a full redraw gives.
    #[test]
    fn open_player_partial_frames_match_full_ones() {
        start_com();
        let gfx = Gfx::new().unwrap();
        for (timeline, scale) in [(0, 100), (1, 125), (2, 150), (0, 160)] {
            let cfg = Config { timeline, scale, ..Default::default() };
            let mut n = playing(&gfx, &cfg, true);
            n.track.at = None; // the clock stands still; the test moves it
            n.render(&gfx, &cfg);
            let start = pixels(&n);
            for step in 1..4 {
                n.track.pos = 83.0 + step as f64 * 20.0;
                n.spin = step as f32 * 2.1;
                n.phase += 1.0;
                n.hist.rotate_right(1);
                (n.partial_open, n.row_due) = (true, true);
                n.render_frame(&gfx, &cfg, true);
                let partial = pixels(&n);
                n.render(&gfx, &cfg);
                assert!(partial == pixels(&n), "timeline {timeline} at {scale}%, step {step}");
                assert!(partial != start);
            }
        }
    }

    /// A demo song on a real window that nobody sees: it is far off the screen.
    fn off_screen(gfx: &Gfx, cfg: &Config) -> Notch {
        let hwnd = unsafe {
            let style = WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
            CreateWindowExW(style, w!("Static"), w!(""), WS_POPUP, -30000, -30000, 1, 1, None, None, None, None)
        };
        let mut n = Notch::new(hwnd.unwrap());
        let r = RECT { left: -30000, top: -30000, right: -28080, bottom: -28920 };
        n.stage = Some(Mon { name: String::new(), rect: r, work: r, primary: true, dpi: 96 });
        n.reposition(cfg);
        n.play_demo(gfx, cfg, 0);
        n.skip_name_intro();
        n.update_targets(cfg);
        n.springs().into_iter().for_each(|s| s.snap());
        n.swap = Change::new();
        n.render(gfx, cfg);
        n
    }

    /// Lets time pass with the pointer at a point of the screen.
    fn wait(n: &mut Notch, gfx: &Gfx, cfg: &Config, ms: u128, at: (i32, i32)) {
        let start = Instant::now();
        while start.elapsed().as_millis() < ms {
            n.tuck_timer(Some(tuck::Pointer { x: at.0, y: at.1, pressed: false }), cfg);
            n.tick(gfx, cfg);
            std::thread::sleep(std::time::Duration::from_millis(4));
        }
    }

    fn lets_clicks_through(n: &Notch) -> bool {
        unsafe { GetWindowLongPtrW(n.hwnd, GWL_EXSTYLE) as u32 & WS_EX_TRANSPARENT.0 != 0 }
    }

    const AWAY: (i32, i32) = (-29900, -29000);

    #[test]
    fn every_way_out_takes_the_mouse_back() {
        start_com();
        let gfx = Gfx::new().unwrap();
        let cfg = Config::default();
        type Out = fn(&mut Notch, &Gfx, &Config);
        let ways: [(&str, Out); 5] = [
            ("the window is restored", |n, _, c| n.windows_changed(false, c)),
            ("the setting, or a snap to another place", |n, _, c| n.untuck(c)),
            ("hiding", |n, _, c| {
                n.hidden = true;
                n.untuck(c);
                n.sync_shown();
            }),
            ("full screen", |n, g, c| {
                n.untuck(c);
                n.set_suppressed(true, g, c);
            }),
            ("a volume message", |n, _, c| {
                n.show_hud(Hud::Volume(0.5));
                n.update_targets(c);
            }),
        ];
        for (name, out) in ways {
            let mut n = off_screen(&gfx, &cfg);
            assert!(!lets_clicks_through(&n));
            n.start_tuck(true, &cfg);
            assert!(n.tucked && lets_clicks_through(&n), "{name}");
            // Halfway there, and once it's there.
            for ms in [40, 500] {
                wait(&mut n, &gfx, &cfg, ms, AWAY);
                out(&mut n, &gfx, &cfg);
                assert!(!n.tucked && !lets_clicks_through(&n), "{name}");
                (n.hidden, n.hud_until) = (false, None);
                n.set_suppressed(false, &gfx, &cfg);
                n.start_tuck(true, &cfg);
                assert!(lets_clicks_through(&n), "{name}");
            }
        }
    }

    #[test]
    fn rests_wakes_opens_and_goes_straight_back() {
        start_com();
        let gfx = Gfx::new().unwrap();
        // At the top edge, and off it with the pointer just above the strip.
        for (y_off, y) in [(0, 2), (200, 200)] {
            let cfg = Config { y_off, ..Default::default() };
            let mut n = off_screen(&gfx, &cfg);
            n.start_tuck(true, &cfg);
            wait(&mut n, &gfx, &cfg, 900, AWAY);
            assert!(n.tucked && n.tuck.value == 1.0 && n.rest.is_some());
            let on = (-29040, -30000 + y);
            wait(&mut n, &gfx, &cfg, 150, on);
            assert!(n.tucked); // not yet
            wait(&mut n, &gfx, &cfg, 250, on);
            assert!(!n.tucked && n.awake && n.expand.target == 0.0 && n.w.target == COLLAPSED.0);
            wait(&mut n, &gfx, &cfg, 400, on);
            assert!(!n.awake && n.hover && n.expand.target == 1.0, "y {y_off}");
            wait(&mut n, &gfx, &cfg, 600, on);
            assert!(n.expand.target == 1.0); // and stays
            n.mouse_leave(&cfg, Some(AWAY));
            wait(&mut n, &gfx, &cfg, 250, AWAY);
            assert!(!n.tucked && n.expand.target == 1.0);
            let mut widths = Vec::new();
            for _ in 0..12 {
                wait(&mut n, &gfx, &cfg, 15, AWAY);
                widths.push(n.w.target);
            }
            assert!(n.tucked && !widths.contains(&COLLAPSED.0), "{widths:?}"); // not via the bar
        }
    }

    #[test]
    fn a_resting_pointer_never_makes_it_loop() {
        // Windows says "left" right after it opened, though the pointer rests on it.
        start_com();
        let gfx = Gfx::new().unwrap();
        for expand_on_hover in [true, false] {
            let cfg = Config { expand_on_hover, ..Default::default() };
            let mut n = off_screen(&gfx, &cfg);
            n.start_tuck(true, &cfg);
            let on = (-29040, -29998);
            wait(&mut n, &gfx, &cfg, 900, on);
            assert!(!n.tucked && n.hover);
            n.mouse_leave(&cfg, Some(on));
            for _ in 0..15 {
                wait(&mut n, &gfx, &cfg, 100, on);
                assert!(!n.tucked && n.hover, "expand {expand_on_hover}");
            }
            // And it still goes when the pointer does, with no word from Windows.
            wait(&mut n, &gfx, &cfg, 900, AWAY);
            assert!(n.tucked && !n.hover, "expand {expand_on_hover}");
        }
    }

    #[test]
    fn stays_as_it_is_while_the_menu_is_open() {
        start_com();
        let gfx = Gfx::new().unwrap();
        let cfg = Config::default();
        let on = (-29040, -29998);
        // Opened from the player: it stays open wherever the pointer goes.
        let mut n = off_screen(&gfx, &cfg);
        n.start_tuck(true, &cfg);
        wait(&mut n, &gfx, &cfg, 900, on);
        n.hold(true, &cfg);
        n.mouse_leave(&cfg, Some(on));
        for at in [on, AWAY, on] {
            wait(&mut n, &gfx, &cfg, 500, at);
            assert!(!n.tucked && n.hover);
        }
        n.hold(false, &cfg);
        wait(&mut n, &gfx, &cfg, 900, AWAY);
        assert!(n.tucked);
        // Opened from the tray while tucked: the pointer on the menu wakes nothing.
        n.hold(true, &cfg);
        wait(&mut n, &gfx, &cfg, 1000, on);
        assert!(n.tucked);
        n.hold(false, &cfg);
        wait(&mut n, &gfx, &cfg, 900, on);
        assert!(!n.tucked);
    }

    #[test]
    fn a_song_on_the_strip_does_not_open_the_player() {
        start_com();
        let gfx = Gfx::new().unwrap();
        let cfg = Config::default();
        let mut n = off_screen(&gfx, &cfg);
        n.start_tuck(true, &cfg);
        wait(&mut n, &gfx, &cfg, 600, AWAY);
        n.play_demo(&gfx, &cfg, 1);
        assert!(n.tucked && n.peek_until.is_none() && n.swap.back(Instant::now()).is_some());
        wait(&mut n, &gfx, &cfg, 450, AWAY);
        assert!(n.tucked && n.expand.value == 0.0);
        // At rest it waits for the playhead, and draws nothing until then.
        assert!(n.timer_ms >= 250 && !n.swap.moving(), "{}", n.timer_ms);
        let before = pixels(&n);
        n.strip_head = Some(n.strip_line(n.strip_room()));
        unsafe { std::ptr::write_bytes(n.bits, 7, (n.dib_w * n.dib_h * 4) as usize) };
        n.kick();
        n.tick(&gfx, &cfg);
        assert!(pixels(&n).iter().all(|v| *v == 7));
        n.track.pos += 10.0;
        n.tick(&gfx, &cfg);
        assert!(pixels(&n) != before && pixels(&n).iter().any(|v| *v != 7));
        // The music stops: nothing is left, and it comes back as a strip.
        n.on_media(&gfx, &cfg, Track::default());
        wait(&mut n, &gfx, &cfg, 900, AWAY);
        assert!(!n.is_shown() && n.rest.is_none());
        n.play_demo(&gfx, &cfg, 2);
        assert!(n.tucked && n.tuck.value == 1.0 && n.h.value == STRIP.1 && n.peek_until.is_none());
        n.tick(&gfx, &cfg);
        assert!(n.is_shown());
    }

    #[test]
    fn tucks_also_when_a_check_comes_just_before_the_timer() {
        start_com();
        let gfx = Gfx::new().unwrap();
        let cfg = Config::default();
        let mut n = off_screen(&gfx, &cfg);
        n.windows_changed(true, &cfg);
        assert!(!n.tucked && (500..=601).contains(&n.tuck_ms));
        std::thread::sleep(std::time::Duration::from_millis(610));
        n.windows_changed(true, &cfg);
        assert!(n.tucked);
    }

    #[test]
    fn never_tucks_while_in_use() {
        start_com();
        let gfx = Gfx::new().unwrap();
        let cfg = Config::default();
        type Use = fn(&mut Notch, &Config);
        let uses: [(&str, Use, Use); 5] = [
            ("hover", |n, _| n.hover = true, |n, _| n.hover = false),
            ("pointer on the equalizer", |n, _| n.mouse = Some((360.0, 19.0)), |n, _| n.mouse = None),
            ("button held", |n, c| n.lbutton_down(200, 19, c), |n, c| _ = n.lbutton_up(200, 19, c)),
            ("scrubbing", |n, _| n.scrubbing = true, |n, _| n.scrubbing = false),
            ("message", |n, _| n.show_hud(Hud::Mute(true)), |n, _| n.hud_until = None),
        ];
        for (name, start, end) in uses {
            let mut n = off_screen(&gfx, &cfg);
            start(&mut n, &cfg);
            n.start_tuck(true, &cfg);
            assert!(!n.tucked, "{name}");
            end(&mut n, &cfg);
            n.update_targets(&cfg);
            assert!(n.tucked, "{name}");
        }
    }

    /// Whole pixels, and the same edges of the screen, at any scale and place.
    #[test]
    fn the_strip_is_sharp_everywhere() {
        start_com();
        let gfx = Gfx::new().unwrap();
        let r = RECT { left: 0, top: 0, right: 1920, bottom: 1080 };
        for dpi in [96, 120, 144, 168, 192] {
            for scale in [70, 100, 115, 160] {
                for anchor in 0..3 {
                    for y_off in [0, 200, 800, 100_000] {
                        let cfg = Config { anchor, scale, y_off, ..Default::default() };
                        let mut n = Notch::new(HWND::default());
                        n.stage = Some(Mon { name: String::new(), rect: r, work: r, primary: true, dpi });
                        n.reposition(&cfg);
                        n.play_demo(&gfx, &cfg, 0);
                        n.start_tuck(true, &cfg);
                        n.springs().into_iter().for_each(|s| s.snap());
                        n.render(&gfx, &cfg);
                        let (s, px, w) = (n.strip_rect(&cfg), pixels(&n), n.dib_w);
                        let alpha = |x: i32, y: i32| px[((y * w + x) * 4 + 3) as usize];
                        let name = format!("{dpi} dpi, {scale}%, anchor {anchor}, y {y_off}");
                        let mid = (s.left + s.right) / 2;
                        for y in 0..n.dib_h {
                            let a = alpha(mid, y);
                            let on = (s.top..s.bottom).contains(&y);
                            // Off the edge there's a faint line around it.
                            assert!(
                                if on { a >= 254 } else { a <= if n.floating() { 24 } else { 1 } },
                                "{name}: {y} {a}"
                            );
                        }
                        let top = (n.pos.1 + s.top, n.pos.1 + s.bottom);
                        assert!(
                            (y_off == 0) == (top.0 == 0) && (y_off == 100_000) == (top.1 == 1080),
                            "{name} {top:?}"
                        );
                        let x = (n.pos.0 + s.left, n.pos.0 + s.right);
                        assert!((anchor == 0) == (x.0 == 0) && (anchor == 2) == (x.1 == 1920), "{name} {x:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn dark_cover_colors_become_readable() {
        let blue = readable([0.0, 0.27, 0.88]);
        assert!(blue[0] > 0.1 && blue[2] > blue[1] && blue[1] > blue[0], "{blue:?}");
        assert_eq!(readable(ORANGE), ORANGE); // bright enough already
    }
}
