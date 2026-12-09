//! The welcome tour: shown once after install, and any time from the tray menu
//! or Settings → About. It is hands-on: the stage is a small pretend screen
//! with a real, working notch on it (playing made-up songs), and each step
//! ticks off things to try as they are done. Nothing on the stage touches the
//! user's music or volume. Fully destroyed when closed.

#![allow(clippy::too_many_arguments)]

use std::time::Instant;

use windows::{
    core::*,
    Win32::Foundation::*,
    Win32::Graphics::{
        Direct2D::{Common::*, *},
        DirectWrite::*,
        Dwm::*,
        Gdi::{ClientToScreen, InvalidateRect},
        Imaging::*,
    },
    Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow},
    Win32::UI::Input::KeyboardAndMouse::{
        TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_ESCAPE, VK_LEFT, VK_RETURN, VK_RIGHT,
    },
    Win32::UI::WindowsAndMessaging::*,
};

use crate::{
    anim::{clamp01, ease, lerp, Spring},
    config::Config,
    gfx::*,
    media::Cmd,
    notch::{Hud, Notch, DEMO_SONGS},
    settings::Action,
};

pub const CLASS: PCWSTR = w!("MusicNotchTour");
pub const W: f32 = 640.0;
pub const H: f32 = 540.0;
pub const STEPS: usize = 8;
const STAGE_R: D2D_RECT_F = D2D_RECT_F { left: 32.0, top: 28.0, right: W - 32.0, bottom: 260.0 };
pub const PRACTICE_CLASS: PCWSTR = w!("MusicNotchPractice");
/// Runs only while something on the stage has to end by itself.
const T_STAGE: usize = 1;

const S_OPEN: usize = 1;
const S_TIMELINE: usize = 2;
const S_SOUND: usize = 3;
const S_MOVE: usize = 4;
const S_SWIPE: usize = 5;
const S_STYLE: usize = 6;
const S_FINISH: usize = 7;

const BG: u32 = 0x111113;
const STAGE: u32 = 0x1e252c;
const LINE: u32 = 0x26262c;
const TEXT: u32 = 0xededf0;
const SUB: u32 = 0x9a9aa4;
const ACCENT: u32 = 0xff6a55;

/// Title, text, and the text once everything in the step was done.
const COPY: [(&str, &str, &str); STEPS] = [
    ("Welcome to Music Notch", "Learn it by using it. This takes about a minute.", ""),
    (
        "Open the player",
        "This is a working notch with a demo song. Try it out.",
        "Move the mouse away and it closes again.",
    ),
    (
        "Control the song",
        "Point at the notch, then use the row at the bottom.",
        "Buttons your player doesn't support stay hidden.",
    ),
    (
        "Sound and player",
        "These work anywhere on the notch, open or closed.",
        "Only the app that's playing changes, not the rest of your PC.",
    ),
    (
        "Put it anywhere",
        "Think of this box as your screen. Drag the notch around it.",
        "It remembers its place, on any monitor.",
    ),
    (
        "Drag to change songs",
        "With the slim bar and a locked position, a drag skips instead of moving.",
        "Drag from the cover, or anywhere before the timeline appears.",
    ),
    ("Make it yours", "Click to compare. Your own notch changes to match.", ""),
    ("You're all set", "Play something and it shows up in the notch. Settings live in this tray icon.", ""),
];

/// Things to do in each hands-on step (empty = nothing in that place).
const TASKS: usize = 3;
const DO: [[&str; TASKS]; STEPS] = [
    [""; TASKS],
    ["Point at the notch to open it", "Pause the song, or play it again", "Skip to another song"],
    ["Drag the timeline to another spot", "Turn shuffle on or off", "Change the repeat mode"],
    ["Scroll on the notch for volume", "Middle-click it to mute", "Click the cover to open the player"],
    ["Drag the notch off the top edge", "Drop it on a side or the bottom", "Bring it back to the top center"],
    ["Drag the cover right for the next song", "Drag the cover left to go back", ""],
    [""; TASKS],
    [""; TASKS],
];

/// Style choices: name and the two variations.
const STYLES: [(&str, [&str; 2]); 4] = [
    ("On hover", ["Full player", "Slim bar"]),
    ("Closed", ["Song name", "Visualizer"]),
    ("Timeline", ["Waveform", "Classic"]),
    ("Colors", ["From album", "Standard"]),
];

/// Dragging the real notch changes songs.
fn swipes(cfg: &Config) -> bool {
    cfg.locked && !cfg.expand_on_hover
}

fn style_of(cfg: &Config, i: usize) -> usize {
    match i {
        0 => !cfg.expand_on_hover as usize,
        1 => cfg.idle_view as usize,
        2 => !cfg.wave_timeline as usize,
        _ => !cfg.album_tint as usize,
    }
}

pub enum TourAction {
    None,
    /// Finished, skipped or closed.
    Done,
    OpenSettings,
    ToggleStartup,
    /// A style choice (its row), applied to the real settings.
    Style(usize, Action),
    /// Turn drag-to-skip on or off for the real notch.
    Swipe,
}

#[derive(Clone, Copy, PartialEq)]
enum Hit {
    Next,
    Back,
    Skip,
    Settings,
    Startup,
    Dot(usize),
    /// Style row, variation.
    Style(usize, usize),
    Swipe,
}

struct Fonts {
    title: IDWriteTextFormat,
    body: IDWriteTextFormat,
    small: IDWriteTextFormat,
    button: IDWriteTextFormat,
    task: IDWriteTextFormat,
    tray: IDWriteTextFormat,
}

struct Pics {
    key: usize,
    icon: Option<ID2D1Bitmap>,
    icon_small: Option<ID2D1Bitmap>,
}

/// The working notch on the stage, with settings and sound of its own.
struct Practice {
    notch: Notch,
    cfg: Config,
    song: usize,
    volume: f32,
    muted: bool,
}

impl Practice {
    fn new(hwnd: HWND) -> Self {
        let cfg = Config { peek_on_change: false, ..Default::default() };
        Self { notch: Notch::new(hwnd), cfg, song: 0, volume: 0.6, muted: false }
    }

    fn refresh(&mut self, gfx: &Gfx) {
        self.notch.reposition(&self.cfg);
        self.notch.update_targets(&self.cfg);
        self.notch.render(gfx, &self.cfg);
    }

    fn skip(&mut self, gfx: &Gfx, by: usize) {
        self.song = (self.song + by) % DEMO_SONGS;
        self.notch.play_demo(gfx, &self.cfg, self.song);
    }

    fn mute(&mut self) {
        self.muted ^= true;
        self.notch.show_hud(Hud::Mute(self.muted));
    }
}

pub struct Tour {
    pub hwnd: HWND,
    rt: Option<ID2D1HwndRenderTarget>,
    brush: Option<ID2D1SolidColorBrush>,
    fonts: Option<Fonts>,
    pics: Option<Pics>,
    k: f32,
    step: usize,
    pos: Spring,
    sw: Spring,
    hits: Vec<(Hit, D2D_RECT_F)>,
    hover: Option<Hit>,
    pressed: Option<Hit>,
    tracking: bool,
    last: Instant,
    pub startup: bool,
    practice: Option<Practice>,
    /// The step the stage is set up for.
    staged: Option<usize>,
    done: [[bool; TASKS]; STEPS],
    checks: [[Spring; TASKS]; STEPS],
    styles: [Spring; 4],
    swipe: Spring,
    /// (locked, expand on hover) from before drag-to-skip was turned on here.
    before_swipe: Option<(bool, bool)>,
    /// The pretend player window that rises when the cover is clicked.
    player: Spring,
    player_until: Option<Instant>,
    /// Until when a style preview holds the notch open.
    hold_until: Option<Instant>,
}

impl Tour {
    fn blank(hwnd: HWND, k: f32) -> Self {
        let startup = crate::config::autostart::enabled();
        let v = if startup { 1.0 } else { 0.0 };
        let mut sw = Spring::new(v, 260.0);
        sw.reset(v, v);
        Self {
            hwnd,
            rt: None,
            brush: None,
            fonts: None,
            pics: None,
            k,
            step: 0,
            pos: Spring::new(0.0, 210.0),
            sw,
            hits: Vec::new(),
            hover: None,
            pressed: None,
            tracking: false,
            last: Instant::now(),
            startup,
            practice: None,
            staged: None,
            done: Default::default(),
            checks: [[Spring::new(0.0, 260.0); TASKS]; STEPS],
            styles: [Spring::new(0.0, 260.0); 4],
            swipe: Spring::new(0.0, 260.0),
            before_swipe: None,
            player: Spring::new(0.0, 150.0),
            player_until: None,
            hold_until: None,
        }
    }

    /// Starts the style switches where the settings are, without sliding there.
    fn snap_styles(&mut self, cfg: &Config) {
        for (i, sp) in self.styles.iter_mut().enumerate() {
            let v = style_of(cfg, i) as f32;
            sp.reset(v, v);
        }
        let v = swipes(cfg) as u8 as f32;
        self.swipe.reset(v, v);
    }

    /// Switches drag-to-skip for the real notch. Off puts back what was there.
    pub fn toggle_swipe(&mut self, cfg: &mut Config) {
        if swipes(cfg) {
            (cfg.locked, cfg.expand_on_hover) = self.before_swipe.take().unwrap_or((false, cfg.expand_on_hover));
        } else {
            self.before_swipe = Some((cfg.locked, cfg.expand_on_hover));
            (cfg.locked, cfg.expand_on_hover) = (true, false);
        }
        self.last = Instant::now();
        self.invalidate();
    }

    /// Choosing the full player ends drag-to-skip. If the lock was only there
    /// for that, release it, or the notch could be neither moved nor swiped.
    pub fn release_lock(&mut self, cfg: &mut Config) -> bool {
        if !cfg.expand_on_hover {
            return false;
        }
        let Some((locked, _)) = self.before_swipe.take() else { return false };
        cfg.locked = locked;
        true
    }

    pub fn open(cfg: &Config, hinst: HINSTANCE) -> Option<Self> {
        unsafe {
            let mon = pick_monitor(cfg);
            let k = mon.dpi as f32 / 96.0;
            let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU;
            let mut rc = RECT { left: 0, top: 0, right: (W * k) as i32, bottom: (H * k) as i32 };
            let _ = AdjustWindowRectExForDpi(&mut rc, style, false, WINDOW_EX_STYLE(0), mon.dpi);
            let (ww, wh) = (rc.right - rc.left, rc.bottom - rc.top);
            let wa = mon.work;
            let x = wa.left + ((wa.right - wa.left) - ww) / 2;
            let y = wa.top + ((wa.bottom - wa.top) - wh) / 2;
            let hwnd = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                CLASS,
                w!("Welcome to Music Notch"),
                style,
                x,
                y.max(wa.top),
                ww,
                wh,
                None,
                None,
                Some(hinst),
                None,
            )
            .ok()?;
            let dark = BOOL(1);
            let _ = DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, &dark as *const _ as *const _, 4);
            let caption = COLORREF(0x131111);
            let _ = DwmSetWindowAttribute(hwnd, DWMWA_CAPTION_COLOR, &caption as *const _ as *const _, 4);
            let mut t = Self::blank(hwnd, GetDpiForWindow(hwnd) as f32 / 96.0);
            // Owned by the tour: always right above it, and closed with it.
            t.practice = CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                PRACTICE_CLASS,
                w!("Practice notch"),
                WS_POPUP,
                0,
                0,
                1,
                1,
                Some(hwnd),
                None,
                Some(hinst),
                None,
            )
            .ok()
            .map(Practice::new);
            t.snap_styles(cfg);
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = SetForegroundWindow(hwnd);
            Some(t)
        }
    }

    /// Offscreen instance used for screenshots.
    pub fn headless() -> Self {
        Self::blank(HWND::default(), 2.0)
    }

    /// Poses a step for a screenshot.
    pub fn show_step(&mut self, gfx: &Gfx, cfg: &Config, step: usize) {
        self.step = step.min(STEPS - 1);
        self.pos.reset(self.step as f32, self.step as f32);
        self.done = Default::default();
        self.done[self.step][0] = !DO[self.step][0].is_empty();
        for (d, c) in self.done.iter().flatten().zip(self.checks.iter_mut().flatten()) {
            let v = *d as u8 as f32;
            c.reset(v, v);
        }
        self.snap_styles(cfg);
        let mut p = Practice::new(HWND::default());
        p.notch.stage = self.stage_screen();
        p.notch.reposition(&p.cfg);
        p.notch.demo(gfx, &p.cfg);
        self.practice = Some(p);
        self.staged = None;
        self.set_stage(gfx, cfg);
        if let Some(p) = self.practice.as_mut() {
            if (S_OPEN..=S_SOUND).contains(&step) {
                p.notch.force_hover = Some(true);
            }
            if step == S_SOUND {
                p.notch.show_hud(Hud::Volume(0.64));
            }
            if step == S_MOVE {
                (p.cfg.x_off, p.cfg.y_off) = ((-60.0 * self.k) as i32, (84.0 * self.k) as i32);
            }
            p.notch.reposition(&p.cfg);
            p.notch.update_targets(&p.cfg);
            p.notch.settle();
            p.notch.render(gfx, &p.cfg);
        }
    }

    pub fn set_startup(&mut self, on: bool) {
        self.startup = on;
        if self.hwnd.is_invalid() {
            let v = if on { 1.0 } else { 0.0 };
            self.sw.reset(v, v);
        }
    }

    pub fn focus(&self) {
        unsafe {
            let _ = SetForegroundWindow(self.hwnd);
        }
    }

    fn invalidate(&self) {
        if !self.hwnd.is_invalid() {
            unsafe {
                let _ = InvalidateRect(Some(self.hwnd), None, false);
            }
        }
    }

    pub fn resize(&mut self) {
        unsafe {
            if let Some(rt) = &self.rt {
                let mut rc = RECT::default();
                let _ = GetClientRect(self.hwnd, &mut rc);
                let _ = rt.Resize(&D2D_SIZE_U { width: rc.right as u32, height: rc.bottom as u32 });
            }
        }
        self.invalidate();
    }

    pub fn dpi_changed(&mut self, suggested: &RECT) {
        unsafe {
            self.k = GetDpiForWindow(self.hwnd) as f32 / 96.0;
            let _ = SetWindowPos(
                self.hwnd,
                None,
                suggested.left,
                suggested.top,
                suggested.right - suggested.left,
                suggested.bottom - suggested.top,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
        self.pics = None;
        self.resize();
    }

    // ---------------------------------------------------------------- stage

    /// The stage as a screen for the practice notch (physical screen pixels).
    fn stage_screen(&self) -> Option<Mon> {
        let mut o = POINT::default();
        if !self.hwnd.is_invalid() && !unsafe { ClientToScreen(self.hwnd, &mut o) }.as_bool() {
            return None;
        }
        let px = |v: f32| (v * self.k).round() as i32;
        let r = RECT {
            left: o.x + px(STAGE_R.left),
            top: o.y + px(STAGE_R.top),
            right: o.x + px(STAGE_R.right),
            bottom: o.y + px(STAGE_R.bottom),
        };
        Some(Mon { name: String::new(), rect: r, work: r, primary: false, dpi: (self.k * 96.0).round() as u32 })
    }

    /// The tour window moved or changed size: take the notch along.
    pub fn moved(&mut self, gfx: &Gfx) {
        let screen = self.stage_screen();
        if let (Some(p), Some(screen)) = (self.practice.as_mut(), screen) {
            p.notch.stage = Some(screen);
            if self.staged.is_some() {
                p.refresh(gfx);
            }
        }
    }

    /// Gets the practice notch ready for the current step.
    fn set_stage(&mut self, gfx: &Gfx, real: &Config) {
        if self.staged == Some(self.step) {
            return;
        }
        let screen = self.stage_screen();
        let (step, before) = (self.step, self.staged.replace(self.step));
        self.hold_until = None;
        self.player_until = None;
        self.player.target = 0.0;
        let Some(p) = self.practice.as_mut() else { return };
        p.notch.stage = screen;
        if step == 0 {
            p.notch.set_suppressed(true, gfx, &p.cfg);
            return;
        }
        p.cfg = Config { peek_on_change: false, ..Default::default() };
        if step == S_SWIPE {
            (p.cfg.locked, p.cfg.expand_on_hover) = (true, false);
        }
        if step >= S_STYLE {
            copy_style(real, &mut p.cfg);
        }
        // While learning to move it, it stays small.
        p.notch.force_hover = (step == S_MOVE).then_some(false);
        p.notch.reposition(&p.cfg);
        if !p.notch.track.active {
            p.notch.play_demo(gfx, &p.cfg, p.song);
        }
        p.notch.skip_name_intro();
        if before.unwrap_or(0) == 0 {
            p.notch.fade_in();
            p.notch.set_suppressed(false, gfx, &p.cfg);
        }
        p.notch.retint(&p.cfg);
        p.refresh(gfx);
    }

    /// Shows a style choice on the practice notch right after it was made.
    pub fn restyle(&mut self, gfx: &Gfx, real: &Config, row: usize) {
        let Some(p) = self.practice.as_mut() else { return };
        copy_style(real, &mut p.cfg);
        p.notch.skip_name_intro();
        p.notch.retint(&p.cfg);
        self.hold_until = None;
        p.notch.force_hover = None;
        match row {
            0 => {
                p.notch.force_hover = Some(true);
                self.hold_until = Some(Instant::now() + std::time::Duration::from_millis(2600));
            }
            1 => {}
            _ => p.notch.peek(&p.cfg),
        }
        p.refresh(gfx);
        self.arm_timer();
        self.last = Instant::now();
        self.invalidate();
    }

    fn arm_timer(&self) {
        unsafe {
            if self.hold_until.is_some() || self.player_until.is_some() {
                SetTimer(Some(self.hwnd), T_STAGE, 100, None);
            } else {
                let _ = KillTimer(Some(self.hwnd), T_STAGE);
            }
        }
    }

    pub fn on_timer(&mut self) {
        let now = Instant::now();
        if self.hold_until.is_some_and(|t| now >= t) {
            self.hold_until = None;
            if let Some(p) = self.practice.as_mut() {
                p.notch.force_hover = None;
                p.notch.update_targets(&p.cfg);
            }
        }
        if self.player_until.is_some_and(|t| now >= t) {
            self.player_until = None;
            self.player.target = 0.0;
            self.last = now;
            self.invalidate();
        }
        self.arm_timer();
    }

    /// Ticks off a task, if its step is the one being shown.
    fn did(&mut self, step: usize, task: usize) {
        if self.step == step && !self.done[step][task] {
            self.done[step][task] = true;
            self.checks[step][task].target = 1.0;
            self.last = Instant::now();
            self.invalidate();
        }
    }

    /// Everything there is to do in a step was done.
    fn complete(&self, step: usize) -> bool {
        DO[step].iter().zip(&self.done[step]).all(|(what, done)| *done || what.is_empty())
    }

    pub fn over_button(&self) -> bool {
        self.practice.as_ref().is_some_and(|p| p.notch.over_button())
    }

    pub fn practice_tick(&mut self, gfx: &Gfx, frame: bool) {
        let Some(p) = self.practice.as_mut() else { return };
        if frame {
            p.notch.on_frame(gfx, &p.cfg);
        } else {
            p.notch.tick(gfx, &p.cfg);
        }
        if p.notch.track.playing && p.notch.track.position() >= p.notch.track.dur {
            p.skip(gfx, 1);
        }
        if p.notch.opened_by_mouse() {
            self.did(S_OPEN, 0);
        }
    }

    pub fn practice_move(&mut self, gfx: &Gfx, x: i32, y: i32) {
        let Some(p) = self.practice.as_mut() else { return };
        if p.notch.drag_move(&mut p.cfg) {
            p.refresh(gfx);
        } else {
            p.notch.mouse_move(x, y, &p.cfg);
        }
    }

    pub fn practice_leave(&mut self) {
        if let Some(p) = self.practice.as_mut() {
            p.notch.mouse_leave();
        }
    }

    pub fn practice_down(&mut self, x: i32, y: i32) {
        if let Some(p) = self.practice.as_mut() {
            p.notch.lbutton_down(x, y, &p.cfg);
        }
    }

    pub fn practice_up(&mut self, gfx: &Gfx, x: i32, y: i32) {
        let Some(p) = self.practice.as_mut() else { return };
        let click = p.notch.lbutton_up(x, y, &p.cfg);
        match click.cmd {
            Some(Cmd::Next) => p.skip(gfx, 1),
            Some(Cmd::Prev) => p.skip(gfx, DEMO_SONGS - 1),
            _ => {}
        }
        if click.mute {
            p.mute();
        }
        p.notch.kick();
        let (top, bottom, side) = p.notch.edges();
        let centered = p.cfg.anchor == 1 && p.cfg.x_off == 0;
        match click.cmd {
            Some(Cmd::Toggle) => self.did(S_OPEN, 1),
            Some(Cmd::Next | Cmd::Prev) => self.did(S_OPEN, 2),
            Some(Cmd::Shuffle) => self.did(S_TIMELINE, 1),
            Some(Cmd::Repeat) => self.did(S_TIMELINE, 2),
            None => {}
        }
        // The slim bar has no skip buttons: these can only come from a drag.
        match click.cmd {
            Some(Cmd::Next) => self.did(S_SWIPE, 0),
            Some(Cmd::Prev) => self.did(S_SWIPE, 1),
            _ => {}
        }
        if click.seek.is_some() {
            self.did(S_TIMELINE, 0);
        }
        if click.mute {
            self.did(S_SOUND, 1);
        }
        if click.focus {
            self.player.target = 1.0;
            self.player_until = Some(Instant::now() + std::time::Duration::from_millis(2400));
            self.arm_timer();
            self.last = Instant::now();
            self.invalidate();
            self.did(S_SOUND, 2);
        }
        if click.dragged {
            if !top {
                self.did(S_MOVE, 0);
            }
            if side || bottom {
                self.did(S_MOVE, 1);
            }
            if top && centered && self.done[S_MOVE][0] {
                self.did(S_MOVE, 2);
            }
        }
    }

    pub fn practice_mute(&mut self) {
        if let Some(p) = self.practice.as_mut() {
            p.mute();
            self.did(S_SOUND, 1);
        }
    }

    /// Wheel over the practice notch (screen coordinates).
    pub fn practice_wheel(&mut self, delta: i32, sx: i32, sy: i32) {
        let Some(p) = self.practice.as_mut() else { return };
        if self.step == 0 || !p.notch.hit_screen(&p.cfg, sx, sy) {
            return;
        }
        p.volume = clamp01(p.volume + delta as f32 / WHEEL_DELTA as f32 * 0.04);
        p.notch.show_hud(Hud::Volume(p.volume));
        self.did(S_SOUND, 0);
    }

    fn animating(&self) -> bool {
        [&self.pos, &self.sw, &self.player, &self.swipe]
            .into_iter()
            .chain(self.checks.iter().flatten())
            .chain(&self.styles)
            .any(|s| !s.settled())
    }

    pub fn paint(&mut self, gfx: &Gfx, cfg: &Config) {
        self.set_stage(gfx, cfg);
        let now = Instant::now();
        let dt = (now - self.last).as_secs_f32().min(0.05);
        self.last = now;
        self.pos.step(dt);
        self.sw.step(dt);
        self.player.step(dt);
        self.swipe.target = swipes(cfg) as u8 as f32;
        self.swipe.step(dt);
        for (i, sp) in self.styles.iter_mut().enumerate() {
            sp.target = style_of(cfg, i) as f32;
            sp.step(dt);
        }
        for c in self.checks.iter_mut().flatten() {
            c.step(dt);
        }
        unsafe {
            if self.rt.is_none() {
                let mut rc = RECT::default();
                let _ = GetClientRect(self.hwnd, &mut rc);
                let hp = D2D1_HWND_RENDER_TARGET_PROPERTIES {
                    hwnd: self.hwnd,
                    pixelSize: D2D_SIZE_U { width: rc.right as u32, height: rc.bottom as u32 },
                    presentOptions: D2D1_PRESENT_OPTIONS_NONE,
                };
                self.rt = gfx.d2d.CreateHwndRenderTarget(&rt_props(true), &hp).ok();
                self.brush = None;
                self.pics = None;
            }
            let Some(rt) = self.rt.clone() else { return };
            if self.brush.is_none() {
                self.brush = rt.CreateSolidColorBrush(&hex(0, 1.0), None).ok();
            }
            let Some(b) = self.brush.clone() else { return };
            rt.BeginDraw();
            rt.SetTransform(&scale(self.k));
            self.draw(&rt, &b, gfx);
            if rt.EndDraw(None, None).is_err() {
                self.rt = None;
            }
            if self.animating() {
                // Next frame on the display's next refresh: smooth, and only
                // while something moves.
                let _ = DwmFlush();
                self.invalidate();
            }
        }
    }

    pub fn save_png(&mut self, gfx: &Gfx, path: &str) -> Result<()> {
        unsafe {
            let (w, h) = ((W * self.k) as u32, (H * self.k) as u32);
            let bmp = gfx.wic.CreateBitmap(w, h, &GUID_WICPixelFormat32bppPBGRA, WICBitmapCacheOnLoad)?;
            let rt = gfx.d2d.CreateWicBitmapRenderTarget(&bmp, &rt_props(true))?;
            let b = rt.CreateSolidColorBrush(&hex(0, 1.0), None)?;
            self.pics = None;
            rt.BeginDraw();
            rt.SetTransform(&scale(self.k));
            self.draw(&rt, &b, gfx);
            rt.SetTransform(&identity());
            if let (Some(p), true) = (&self.practice, self.step > 0) {
                p.notch.blit(&rt);
            }
            rt.EndDraw(None, None)?;
            self.pics = None;
            gfx.save_source(&bmp.cast()?, w, h, path)
        }
    }

    // ---------------------------------------------------------------- drawing

    fn ensure_fonts(&mut self, gfx: &Gfx) {
        if self.fonts.is_none() {
            let f = || -> Result<Fonts> {
                let body = gfx.format(14.5, false, false)?;
                unsafe {
                    body.SetWordWrapping(DWRITE_WORD_WRAPPING_WRAP)?;
                    body.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER)?;
                }
                let task = gfx.format(13.0, true, false)?;
                unsafe { task.SetWordWrapping(DWRITE_WORD_WRAPPING_WRAP)? };
                Ok(Fonts {
                    title: gfx.format(24.0, true, false)?,
                    body,
                    small: gfx.format(12.5, false, true)?,
                    button: gfx.format(14.0, true, false)?,
                    task,
                    tray: gfx.icon_format(14.0)?,
                })
            };
            self.fonts = f().ok();
        }
    }

    unsafe fn ensure_pics(&mut self, rt: &ID2D1RenderTarget, gfx: &Gfx) {
        let key = rt.as_raw() as usize;
        if self.pics.as_ref().is_some_and(|p| p.key == key) {
            return;
        }
        self.pics = Some(Pics {
            key,
            icon: gfx.icon_bitmap(rt, (112.0 * self.k).round() as i32),
            icon_small: gfx.icon_bitmap(rt, (18.0 * self.k).round() as i32),
        });
    }

    unsafe fn text(
        &self,
        rt: &ID2D1RenderTarget,
        gfx: &Gfx,
        b: &ID2D1SolidColorBrush,
        fmt: &IDWriteTextFormat,
        s: &str,
        r: D2D_RECT_F,
        color: u32,
        alpha: f32,
        align: DWRITE_TEXT_ALIGNMENT,
    ) {
        if let Some(t) = gfx.layout(s, fmt, r.right - r.left, r.bottom - r.top) {
            let _ = t.l.SetTextAlignment(align);
            let _ = t.l.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
            b.SetColor(&hex(color, alpha));
            rt.DrawTextLayout(v2(r.left, r.top), &t.l, b, D2D1_DRAW_TEXT_OPTIONS_NONE);
        }
    }

    unsafe fn draw(&mut self, rt: &ID2D1RenderTarget, b: &ID2D1SolidColorBrush, gfx: &Gfx) {
        self.ensure_fonts(gfx);
        self.ensure_pics(rt, gfx);
        let Some(f) = &self.fonts else { return };
        let (f_title, f_body, f_button, f_tray) = (f.title.clone(), f.body.clone(), f.button.clone(), f.tray.clone());
        self.hits.clear();
        rt.Clear(Some(&hex(BG, 1.0)));

        let stage = STAGE_R;
        // the stage stays put; what's on it cross-fades and slides
        b.SetColor(&hex(STAGE, 1.0));
        rt.FillRoundedRectangle(&rr(stage, 8.0), b);
        rt.PushAxisAlignedClip(&stage, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
        for i in 0..STEPS {
            let d = i as f32 - self.pos.value;
            let a = clamp01(1.0 - d.abs() * 1.6);
            if a <= 0.001 {
                continue;
            }
            let dx = d * 70.0;
            self.draw_stage(rt, gfx, b, &f_tray, i, stage, dx, a);
        }
        self.draw_player(rt, gfx, b, stage);
        rt.PopAxisAlignedClip();

        // title and text
        for (i, &(title, todo, finished)) in COPY.iter().enumerate() {
            let d = i as f32 - self.pos.value;
            let a = clamp01(1.0 - d.abs() * 1.8);
            if a <= 0.001 {
                continue;
            }
            let dx = d * 40.0;
            let hands_on = !DO[i][0].is_empty();
            let body = if hands_on && self.complete(i) { finished } else { todo };
            self.text(rt, gfx, b, &f_title, title, rect(40.0 + dx, 280.0, W - 80.0, 34.0), TEXT, a, CENTER);
            self.text(rt, gfx, b, &f_body, body, rect(40.0 + dx, 316.0, W - 80.0, 26.0), SUB, a, CENTER);
            if hands_on {
                self.draw_tasks(rt, gfx, b, i, dx, a);
            }
            if i == S_SWIPE {
                self.draw_swipe(rt, gfx, b, dx, a);
            }
            if i == S_STYLE {
                self.draw_styles(rt, gfx, b, dx, a);
            }
            if i == S_FINISH {
                self.draw_startup(rt, gfx, b, dx, a);
            }
        }

        // footer: progress dots, back, next
        let fy = H - 64.0;
        b.SetColor(&hex(LINE, 1.0));
        rt.FillRectangle(&rect(0.0, fy - 16.0, W, 1.0), b);
        let cy = fy + 18.0;
        let total = (STEPS - 1) as f32 * 14.0 + 22.0;
        let mut x = (W - total) / 2.0;
        for i in 0..STEPS {
            let on = clamp01(1.0 - (i as f32 - self.pos.value).abs());
            let w = lerp(8.0, 22.0, ease(on));
            b.SetColor(&hex(if on > 0.5 { ACCENT } else { 0x4a4a52 }, lerp(0.9, 1.0, on)));
            if on > 0.01 && on < 0.99 {
                b.SetColor(&hex(mix(0x4a4a52, ACCENT, on), 1.0));
            }
            let r = rect(x, cy - 4.0, w, 8.0);
            rt.FillRoundedRectangle(&rr(r, 4.0), b);
            self.hits.push((Hit::Dot(i), rect(x - 3.0, cy - 10.0, w + 6.0, 20.0)));
            x += w + 6.0;
        }
        let next = match self.step {
            0 => "Get started",
            s if s == STEPS - 1 => "Done",
            s if !self.complete(s) => "Skip step",
            _ => "Next",
        };
        let nr = rect(W - 32.0 - 128.0, cy - 18.0, 128.0, 36.0);
        self.button(rt, gfx, b, &f_button, Hit::Next, nr, next, self.complete(self.step));
        if self.step > 0 {
            self.button(rt, gfx, b, &f_button, Hit::Back, rect(32.0, cy - 18.0, 96.0, 36.0), "Back", false);
        } else {
            let r = rect(32.0, cy - 18.0, 96.0, 36.0);
            let hot = self.hover == Some(Hit::Skip);
            self.text(rt, gfx, b, &f_body, "Skip tour", r, if hot { TEXT } else { SUB }, 1.0, LEAD);
            self.hits.push((Hit::Skip, r));
        }
    }

    unsafe fn draw_stage(
        &mut self,
        rt: &ID2D1RenderTarget,
        gfx: &Gfx,
        b: &ID2D1SolidColorBrush,
        f_tray: &IDWriteTextFormat,
        i: usize,
        stage: D2D_RECT_F,
        dx: f32,
        a: f32,
    ) {
        let Some(p) = &self.pics else { return };
        let (cx, cy) = ((stage.left + stage.right) / 2.0 + dx, (stage.top + stage.bottom) / 2.0);
        match i {
            0 => {
                if let Some(icon) = &p.icon {
                    let s = 112.0;
                    rt.DrawBitmap(
                        icon,
                        Some(&rect(cx - s / 2.0, cy - s / 2.0, s, s)),
                        a,
                        D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                        None,
                    );
                }
            }
            S_FINISH => {
                // a taskbar along the bottom, with the tray icon picked out
                let tb =
                    D2D_RECT_F { left: stage.left, top: stage.bottom - 40.0, right: stage.right, bottom: stage.bottom };
                b.SetColor(&hex(0x15191d, a));
                rt.FillRectangle(&tb, b);
                let ty = tb.top + 20.0;
                let mut x = tb.right - 18.0;
                if let Some(fs) = self.fonts.as_ref().map(|f| f.small.clone()) {
                    self.text(rt, gfx, b, &fs, "10:24", rect(x - 44.0 + dx, ty - 10.0, 44.0, 20.0), 0xc8c8d0, a, TRAIL);
                }
                x -= 46.0;
                for g in ["\u{E767}", "\u{E701}"] {
                    x -= 30.0;
                    self.text(rt, gfx, b, f_tray, g, rect(x - 10.0 + dx, ty - 10.0, 20.0, 20.0), 0xc8c8d0, a, CENTER);
                }
                x -= 36.0;
                b.SetColor(&hex(0x2a3138, a));
                rt.FillRoundedRectangle(&rr(rect(x - 16.0 + dx, ty - 16.0, 32.0, 32.0), 6.0), b);
                b.SetColor(&hex(ACCENT, a));
                rt.DrawRoundedRectangle(&rr(rect(x - 16.0 + dx, ty - 16.0, 32.0, 32.0), 6.0), b, 1.5, None);
                if let Some(ic) = &p.icon_small {
                    rt.DrawBitmap(
                        ic,
                        Some(&rect(x - 9.0 + dx, ty - 9.0, 18.0, 18.0)),
                        a,
                        D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                        None,
                    );
                }
                x -= 34.0;
                self.text(
                    rt,
                    gfx,
                    b,
                    f_tray,
                    "\u{E70E}",
                    rect(x - 10.0 + dx, ty - 10.0, 20.0, 20.0),
                    0xc8c8d0,
                    a,
                    CENTER,
                );
                // a label pointing at it
                let lw = 118.0;
                let lr = rect(x + 34.0 - lw / 2.0 + dx, tb.top - 44.0, lw, 30.0);
                b.SetColor(&hex(0x2a3138, a));
                rt.FillRoundedRectangle(&rr(lr, 6.0), b);
                if let Some(fs) = self.fonts.as_ref().map(|f| f.small.clone()) {
                    self.text(rt, gfx, b, &fs, "Music Notch", lr, TEXT, a, CENTER);
                }
            }
            _ => {}
        }
    }

    /// The pretend player window that comes up when the cover is clicked.
    unsafe fn draw_player(&self, rt: &ID2D1RenderTarget, gfx: &Gfx, b: &ID2D1SolidColorBrush, stage: D2D_RECT_F) {
        let t = self.player.value;
        let Some(f) = self.fonts.as_ref().filter(|_| t > 0.002) else { return };
        let (w, h) = (300.0, 68.0);
        let r = rect((stage.left + stage.right - w) / 2.0, stage.bottom - h * t, w, h + 20.0);
        let a = clamp01(t * 1.5);
        b.SetColor(&hex(0x2c353d, a));
        rt.FillRoundedRectangle(&rr(r, 8.0), b);
        b.SetColor(&hex(0x46525c, a));
        rt.DrawRoundedRectangle(&rr(r, 8.0), b, 1.0, None);
        self.text(rt, gfx, b, &f.button, "Your music player", rect(r.left, r.top + 12.0, w, 22.0), TEXT, a, CENTER);
        let sub = "Its window comes to the front";
        self.text(rt, gfx, b, &f.small, sub, rect(r.left, r.top + 34.0, w, 20.0), 0xb4bcc4, a, CENTER);
    }

    unsafe fn draw_tasks(
        &self,
        rt: &ID2D1RenderTarget,
        gfx: &Gfx,
        b: &ID2D1SolidColorBrush,
        step: usize,
        dx: f32,
        a: f32,
    ) {
        let Some(f) = &self.fonts else { return };
        let (gap, h) = (12.0, 64.0);
        let w = (W - 64.0 - gap * (TASKS - 1) as f32) / TASKS as f32;
        let current = self.done[step].iter().position(|d| !d);
        for (i, label) in DO[step].iter().enumerate().filter(|(_, l)| !l.is_empty()) {
            let r = rect(32.0 + dx + i as f32 * (w + gap), 364.0, w, h);
            let t = self.checks[step][i].value;
            let now = current == Some(i);
            b.SetColor(&hex(if now { 0x222227 } else { 0x1a1a1e }, a));
            rt.FillRoundedRectangle(&rr(r, 8.0), b);
            let c = v2(r.left + 26.0, r.top + h / 2.0);
            if t < 0.99 {
                b.SetColor(&hex(if now { ACCENT } else { 0x5a5a64 }, a * clamp01(1.0 - t)));
                rt.DrawEllipse(&D2D1_ELLIPSE { point: c, radiusX: 10.5, radiusY: 10.5 }, b, 1.5, None);
            }
            if t > 0.01 {
                b.SetColor(&hex(ACCENT, a));
                rt.FillEllipse(&D2D1_ELLIPSE { point: c, radiusX: 11.0 * t, radiusY: 11.0 * t }, b);
                b.SetColor(&hex(0x1a0d0a, a * clamp01(t)));
                let p = |x: f32, y: f32| v2(c.X + x * t, c.Y + y * t);
                rt.DrawLine(p(-4.5, 0.2), p(-1.4, 3.4), b, 2.0, None);
                rt.DrawLine(p(-1.9, 3.4), p(4.6, -3.4), b, 2.0, None);
            }
            let color = if self.done[step][i] { SUB } else { TEXT };
            self.text(rt, gfx, b, &f.task, label, rect(r.left + 48.0, r.top, w - 56.0, h), color, a, LEAD);
        }
    }

    /// The third card of the drag-to-skip step: use it on the real notch.
    unsafe fn draw_swipe(&mut self, rt: &ID2D1RenderTarget, gfx: &Gfx, b: &ID2D1SolidColorBrush, dx: f32, a: f32) {
        let Some(f_task) = self.fonts.as_ref().map(|f| f.task.clone()) else { return };
        let (w, h) = ((W - 64.0 - 24.0) / 3.0, 64.0);
        let r = rect(W - 32.0 - w + dx, 364.0, w, h);
        b.SetColor(&hex(if self.hover == Some(Hit::Swipe) { 0x222227 } else { 0x1a1a1e }, a));
        rt.FillRoundedRectangle(&rr(r, 8.0), b);
        let label = "Use this on my notch";
        self.text(rt, gfx, b, &f_task, label, rect(r.left + 16.0, r.top, w - 84.0, h), TEXT, a, LEAD);
        draw_switch(rt, b, rect(r.right - 56.0, r.top + 22.0, 40.0, 20.0), self.swipe.value, a);
        if a > 0.5 {
            self.hits.push((Hit::Swipe, r));
        }
    }

    unsafe fn draw_styles(&mut self, rt: &ID2D1RenderTarget, gfx: &Gfx, b: &ID2D1SolidColorBrush, dx: f32, a: f32) {
        let Some((f_label, f_opt)) = self.fonts.as_ref().map(|f| (f.task.clone(), f.small.clone())) else { return };
        let (cw, ch, gap) = ((W - 64.0 - 12.0) / 2.0, 42.0, 8.0);
        for (i, (name, options)) in STYLES.iter().enumerate() {
            let x = 32.0 + dx + (i % 2) as f32 * (cw + 12.0);
            let y = 354.0 + (i / 2) as f32 * (ch + gap);
            b.SetColor(&hex(0x1a1a1e, a));
            rt.FillRoundedRectangle(&rr(rect(x, y, cw, ch), 8.0), b);
            self.text(rt, gfx, b, &f_label, name, rect(x + 14.0, y, 70.0, ch), TEXT, a, LEAD);
            let ow = 94.0;
            let x0 = x + cw - 6.0 - ow * 2.0;
            let t = self.styles[i].value;
            b.SetColor(&hex(0x111113, a));
            rt.FillRoundedRectangle(&rr(rect(x0, y + 6.0, ow * 2.0, ch - 12.0), 6.0), b);
            b.SetColor(&hex(0x3a3a42, a));
            rt.FillRoundedRectangle(&rr(rect(x0 + 2.0 + (ow * t), y + 8.0, ow - 4.0, ch - 16.0), 5.0), b);
            for (o, label) in options.iter().enumerate() {
                let r = rect(x0 + o as f32 * ow, y + 6.0, ow, ch - 12.0);
                let on = (t > 0.5) == (o == 1);
                let hot = self.hover == Some(Hit::Style(i, o));
                let inner = rect(r.left + 4.0, r.top, ow - 8.0, ch - 12.0);
                self.text(rt, gfx, b, &f_opt, label, inner, if on || hot { TEXT } else { SUB }, a, CENTER);
                if a > 0.5 {
                    self.hits.push((Hit::Style(i, o), r));
                }
            }
        }
    }

    unsafe fn draw_startup(&mut self, rt: &ID2D1RenderTarget, gfx: &Gfx, b: &ID2D1SolidColorBrush, dx: f32, a: f32) {
        let Some(f_body) = self.fonts.as_ref().map(|f| f.button.clone()) else { return };
        let x0 = (W - (290.0 + 12.0 + 190.0)) / 2.0 + dx;
        let r = rect(x0, 374.0, 290.0, 40.0);
        let hot = self.hover == Some(Hit::Startup);
        b.SetColor(&hex(if hot { 0x202025 } else { 0x1a1a1e }, a));
        rt.FillRoundedRectangle(&rr(r, 8.0), b);
        self.text(rt, gfx, b, &f_body, "Start with Windows", rect(r.left + 16.0, r.top, 200.0, 40.0), TEXT, a, LEAD);
        self.sw.target = if self.startup { 1.0 } else { 0.0 };
        draw_switch(rt, b, rect(r.right - 56.0, r.top + 10.0, 40.0, 20.0), self.sw.value, a);
        if a > 0.5 {
            self.hits.push((Hit::Startup, r));
        }
        let sr = rect(r.right + 12.0, r.top, 190.0, 40.0);
        let hot = self.hover == Some(Hit::Settings);
        b.SetColor(&hex(if hot { 0x202025 } else { 0x1a1a1e }, a));
        rt.FillRoundedRectangle(&rr(sr, 8.0), b);
        self.text(rt, gfx, b, &f_body, "Open Settings", rect(sr.left + 16.0, sr.top, 140.0, 40.0), TEXT, a, LEAD);
        if let Some(fi) = self.fonts.as_ref().map(|f| f.tray.clone()) {
            self.text(rt, gfx, b, &fi, "\u{E76C}", rect(sr.right - 34.0, sr.top, 20.0, 40.0), SUB, a, CENTER);
        }
        if a > 0.5 {
            self.hits.push((Hit::Settings, sr));
        }
    }

    unsafe fn button(
        &mut self,
        rt: &ID2D1RenderTarget,
        gfx: &Gfx,
        b: &ID2D1SolidColorBrush,
        font: &IDWriteTextFormat,
        hit: Hit,
        r: D2D_RECT_F,
        label: &str,
        primary: bool,
    ) {
        let hov = self.hover == Some(hit);
        let down = hov && self.pressed == Some(hit);
        let fill = match (primary, hov, down) {
            (true, _, true) => 0xe85c48,
            (true, true, _) => 0xff7c69,
            (true, ..) => ACCENT,
            (false, _, true) => 0x2e2e35,
            (false, true, _) => 0x2a2a30,
            _ => 0x222227,
        };
        b.SetColor(&hex(fill, 1.0));
        rt.FillRoundedRectangle(&rr(r, 6.0), b);
        if !primary {
            b.SetColor(&hex(0x313138, 1.0));
            let i = D2D_RECT_F { left: r.left + 0.5, top: r.top + 0.5, right: r.right - 0.5, bottom: r.bottom - 0.5 };
            rt.DrawRoundedRectangle(&rr(i, 6.0), b, 1.0, None);
        }
        self.text(rt, gfx, b, font, label, r, if primary { 0x1a0d0a } else { TEXT }, 1.0, CENTER);
        self.hits.push((hit, r));
    }

    // ---------------------------------------------------------------- input

    fn go(&mut self, step: usize) {
        let step = step.min(STEPS - 1);
        if step != self.step {
            self.step = step;
            self.pos.target = step as f32;
            self.last = Instant::now();
            self.invalidate();
        }
    }

    fn hit(&self, x: f32, y: f32) -> Option<Hit> {
        self.hits.iter().rev().find(|(_, r)| contains(r, x, y)).map(|(h, _)| *h)
    }

    pub fn on_move(&mut self, x: i32, y: i32) {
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
        }
        let h = self.hit(x as f32 / self.k, y as f32 / self.k);
        if h != self.hover {
            self.hover = h;
            self.invalidate();
        }
    }

    pub fn on_leave(&mut self) {
        self.tracking = false;
        self.hover = None;
        self.invalidate();
    }

    pub fn on_down(&mut self, x: i32, y: i32) {
        self.pressed = self.hit(x as f32 / self.k, y as f32 / self.k);
        self.invalidate();
    }

    pub fn on_up(&mut self, x: i32, y: i32) -> TourAction {
        let h = self.hit(x as f32 / self.k, y as f32 / self.k);
        let p = self.pressed.take();
        self.invalidate();
        if h.is_none() || h != p {
            return TourAction::None;
        }
        match h.unwrap() {
            Hit::Next if self.step == STEPS - 1 => TourAction::Done,
            Hit::Next => {
                self.go(self.step + 1);
                TourAction::None
            }
            Hit::Back => {
                self.go(self.step.saturating_sub(1));
                TourAction::None
            }
            Hit::Dot(i) => {
                self.go(i);
                TourAction::None
            }
            Hit::Style(row, option) => {
                // Clicking the variation already chosen just shows it again.
                let act = match row {
                    _ if self.styles[row].target as usize == option => Action::None,
                    0 => Action::Toggle(0),
                    1 => Action::View(option as _),
                    2 => Action::Timeline(option as _),
                    _ => Action::Toggle(2),
                };
                TourAction::Style(row, act)
            }
            Hit::Swipe => TourAction::Swipe,
            Hit::Skip => TourAction::Done,
            Hit::Settings => TourAction::OpenSettings,
            Hit::Startup => {
                self.last = Instant::now();
                TourAction::ToggleStartup
            }
        }
    }

    pub fn on_key(&mut self, vk: u16) -> TourAction {
        match vk {
            k if k == VK_RIGHT.0 => self.go(self.step + 1),
            k if k == VK_LEFT.0 => self.go(self.step.saturating_sub(1)),
            k if k == VK_RETURN.0 => {
                if self.step == STEPS - 1 {
                    return TourAction::Done;
                }
                self.go(self.step + 1);
            }
            k if k == VK_ESCAPE.0 => return TourAction::Done,
            _ => {}
        }
        TourAction::None
    }
}

fn copy_style(from: &Config, to: &mut Config) {
    to.expand_on_hover = from.expand_on_hover;
    to.idle_view = from.idle_view;
    to.wave_timeline = from.wave_timeline;
    to.album_tint = from.album_tint;
    to.locked = from.locked;
}

/// An on/off switch, `v` of the way to on.
unsafe fn draw_switch(rt: &ID2D1RenderTarget, b: &ID2D1SolidColorBrush, sw: D2D_RECT_F, v: f32, a: f32) {
    let t = clamp01(v);
    b.SetColor(&hex(mix(0x222227, ACCENT, t), a));
    rt.FillRoundedRectangle(&rr(sw, 10.0), b);
    if t < 0.999 {
        b.SetColor(&hex(0x8a8a94, a * (1.0 - t)));
        let i = D2D_RECT_F { left: sw.left + 0.5, top: sw.top + 0.5, right: sw.right - 0.5, bottom: sw.bottom - 0.5 };
        rt.DrawRoundedRectangle(&rr(i, 9.5), b, 1.0, None);
    }
    let kx = lerp(sw.left + 10.0, sw.right - 10.0, v);
    b.SetColor(&hex(mix(0xc8c8d0, 0xffffff, t), a));
    rt.FillEllipse(&D2D1_ELLIPSE { point: v2(kx, sw.top + 10.0), radiusX: 6.0, radiusY: 6.0 }, b);
}

const LEAD: DWRITE_TEXT_ALIGNMENT = DWRITE_TEXT_ALIGNMENT_LEADING;
const TRAIL: DWRITE_TEXT_ALIGNMENT = DWRITE_TEXT_ALIGNMENT_TRAILING;
const CENTER: DWRITE_TEXT_ALIGNMENT = DWRITE_TEXT_ALIGNMENT_CENTER;

fn mix(a: u32, b: u32, t: f32) -> u32 {
    let ch = |s: u32| {
        let x = ((a >> s) & 255) as f32;
        let y = ((b >> s) & 255) as f32;
        (lerp(x, y, t).round() as u32) << s
    };
    ch(16) | ch(8) | ch(0)
}
