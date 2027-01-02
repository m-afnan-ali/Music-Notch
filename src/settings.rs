//! The settings window. Custom drawn with Direct2D so it matches the notch,
//! created on demand and fully destroyed (render target and all) when closed.

use std::{rc::Rc, time::Instant};

use windows::{
    core::*,
    Win32::Foundation::*,
    Win32::Graphics::{
        Direct2D::{Common::*, *},
        DirectWrite::*,
    },
    Win32::UI::WindowsAndMessaging::*,
};

use crate::{
    anim::{clamp01, lerp, Spring},
    config::Config,
    gfx::*,
    panel::*,
};

pub const CLASS: PCWSTR = w!("MusicNotchSettings");
pub const W: f32 = 780.0;
pub const H: f32 = 600.0;
const T_ANIM: usize = 1;

const SIDE_W: f32 = 212.0;
const CX: f32 = SIDE_W + 32.0;
const CW: f32 = W - CX - 32.0;

const SIDE: u32 = 0x181512;
const CARD: u32 = 0x1c1916;
const CARD_HOT: u32 = 0x23201c;
const DANGER: u32 = 0xff7a72;
const AUTHOR_CREDIT: &str = "by USRNME";
const AUTHOR_URL: &str = "https://github.com/m-afnan-ali/Music-Notch";
const UPDATES_URL: &str = "https://github.com/m-afnan-ali/Music-Notch/releases/latest";
/// The app list: where it starts, its row height and how much of it shows.
const APPS_Y: f32 = 228.0;
const APP_ROW: f32 = 48.0;
const APPS_H: f32 = APP_ROW * 5.5;

#[derive(Clone, Copy, PartialEq)]
pub enum Sl {
    X,
    Y,
    Scale,
    Opacity,
    Edge,
}

/// Settings with a few options to choose from.
#[derive(Clone, Copy, PartialEq)]
pub enum Pick {
    Anchor,
    View,
    Timeline,
    Accent,
    Edge,
}

impl Pick {
    const ALL: [Self; 5] = [Self::Anchor, Self::View, Self::Timeline, Self::Accent, Self::Edge];

    /// The option chosen now.
    fn value(self, cfg: &Config) -> f32 {
        (match self {
            Self::Anchor => cfg.anchor,
            Self::View => cfg.idle_view,
            Self::Timeline => cfg.timeline,
            Self::Accent => cfg.accent_cover as i32,
            Self::Edge => cfg.edge_glow,
        }) as f32
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Hit {
    Nav(usize),
    /// One of the options of a choice.
    Pick(Pick, i32),
    Slider(Sl),
    Toggle(usize),
    Snap,
    MonPrev,
    MonNext,
    Quit,
    Credit,
    Tour,
    Updates,
    App(usize),
    Scroll,
}

pub enum Action {
    None,
    Slider(Sl, i32, bool),
    Pick(Pick, i32),
    Toggle(usize),
    Snap,
    Monitor(i32),
    Quit,
    /// Open one of our own pages in the browser.
    Open(&'static str),
    Tour,
    /// Turn an app in the list on or off (by app id).
    App(String),
}

/// A row of the app list. Names and icons come from Windows and can be slow,
/// so each is looked up once, when its row first shows.
struct AppRow {
    id: String,
    name: String,
    icon: Option<(Vec<u8>, u32)>,
    bmp: Option<ID2D1Bitmap>,
    on: Spring,
}

/// Switch labels and descriptions, by the index `toggle_value` and `main` use.
const TOGGLES: [(&str, &str); 11] = [
    ("Expand on hover", "When off, hovering shows compact controls instead"),
    ("Hide when nothing is playing", "The notch disappears until media starts"),
    ("Tuck over maximized and split windows", "Shrinks to a thin strip so your tabs stay free"),
    ("Animated equalizer", "Turn off to save CPU. The waveform is then just a pattern"),
    ("Lock position", "Prevents dragging the notch by accident"),
    ("Scroll for volume", "Scroll over the notch to change the player's volume"),
    ("Hide during games and full screen", "Stays out of the way of full-screen apps"),
    ("Peek on track change", "Briefly shows the title of the new song"),
    ("Start with Windows", "Opens Music Notch when you sign in"),
    ("Only show my music apps", "Apps you leave out never appear on the notch"),
    ("Glow around my music app", "When it fills the screen, even if the glow is off or nothing plays"),
];

/// Sidebar pages: name and Segoe Fluent / MDL2 icon glyph.
const PAGES: [(&str, &str); 7] = [
    ("General", "\u{E713}"),
    ("Apps", "\u{E8D6}"),
    ("Appearance", "\u{E790}"),
    ("Screen glow", "\u{E706}"),
    ("Position", "\u{E7F4}"),
    ("Controls", "\u{E962}"),
    ("About", "\u{E946}"),
];

/// The page with the app list, in `PAGES`.
pub const APPS_PAGE: usize = 1;

const SHORTCUTS: [(&str, &str); 5] = [
    ("Open the player", "Click the album art"),
    ("Mute or unmute", "Click the equalizer, or middle-click"),
    ("Switch between players", "Scroll sideways"),
    ("Skip tracks", "Swipe sideways while locked"),
    ("Show or hide the notch", ""), // see `hotkey::label`
];

type Pen<'a> = crate::gfx::Pen<'a, Fonts>;

struct Fonts {
    title: IDWriteTextFormat,
    brand: IDWriteTextFormat,
    head: IDWriteTextFormat,
    body: IDWriteTextFormat,
    small: IDWriteTextFormat,
    icons: IDWriteTextFormat,
}

pub struct SettingsWin {
    pub ui: Panel<Hit>,
    fonts: Option<Rc<Fonts>>,
    /// The app's icon for the sidebar. It belongs to one render target.
    icon: Option<ID2D1Bitmap>,
    tracks: [D2D_RECT_F; 5],
    active: Option<Sl>,
    page: usize,
    nav: Spring,
    picks: [Spring; 5],
    tog: [Spring; 11],
    rows: Vec<AppRow>,
    /// How far the app list is scrolled, and where its bar was grabbed.
    scroll: f32,
    grab: Option<f32>,
    timer: bool,
    last: Instant,
    pub startup: bool,
    pub mons: Vec<Mon>,
}

pub fn toggle_value(cfg: &Config, startup: bool, i: usize) -> bool {
    match i {
        0 => cfg.expand_on_hover,
        1 => cfg.hide_when_idle,
        2 => cfg.tuck,
        3 => cfg.animate_bars,
        4 => cfg.locked,
        5 => cfg.scroll_volume,
        6 => cfg.hide_fullscreen,
        7 => cfg.peek_on_change,
        9 => cfg.only_my_apps,
        10 => cfg.app_glow,
        _ => startup,
    }
}

impl SettingsWin {
    fn blank(ui: Panel<Hit>, cfg: &Config) -> Self {
        let startup = crate::config::autostart::enabled();
        let mut tog = [Spring::new(0.0, 260.0); 11];
        for (i, t) in tog.iter_mut().enumerate() {
            t.place(toggle_value(cfg, startup, i) as u8 as f32);
        }
        Self {
            ui,
            fonts: None,
            icon: None,
            tracks: [D2D_RECT_F::default(); 5],
            active: None,
            page: 0,
            nav: Spring::new(0.0, 320.0),
            picks: Pick::ALL.map(|p| Spring::new(p.value(cfg), 260.0)),
            tog,
            rows: Vec::new(),
            scroll: 0.0,
            grab: None,
            timer: false,
            last: Instant::now(),
            startup,
            mons: monitors(),
        }
    }

    pub fn open(cfg: &Config, hinst: HINSTANCE) -> Option<Self> {
        let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;
        // Caption: the sidebar color, as 0xBBGGRR.
        let ui = Panel::create(cfg, hinst, CLASS, w!("Music Notch Settings"), style, 0x121518, (W, H))?;
        let s = Self::blank(ui, cfg);
        s.ui.show();
        Some(s)
    }

    #[cfg(feature = "dev")]
    /// Offscreen instance used for README screenshots.
    pub fn headless(cfg: &Config) -> Self {
        Self::blank(Panel::new(HWND::default(), 2.0), cfg)
    }

    /// Shows a page right away.
    pub fn show_page(&mut self, page: usize) {
        self.page = page.min(PAGES.len() - 1);
        self.nav.place(self.page as f32);
    }

    /// Overrides the "Start with Windows" state (and its switch position).
    pub fn set_startup(&mut self, on: bool) {
        self.startup = on;
        self.tog[8].place(on as u8 as f32);
    }

    pub fn dpi_changed(&mut self, suggested: &RECT) {
        self.icon = None;
        self.ui.dpi_changed(suggested);
    }

    fn ensure_fonts(&mut self, gfx: &Gfx) {
        if self.fonts.is_none() {
            let f = || -> Result<Fonts> {
                Ok(Fonts {
                    title: gfx.title_format(28.0, true, false)?,
                    brand: gfx.title_format(15.5, true, false)?,
                    head: gfx.format(13.0, true, false)?,
                    body: gfx.format(14.0, false, true)?,
                    small: gfx.format(12.0, false, true)?,
                    icons: gfx.icon_format(16.0)?,
                })
            };
            self.fonts = f().ok().map(Rc::new);
        }
    }

    pub fn paint(&mut self, gfx: &Gfx, cfg: &Config) {
        let Some((rt, b, fresh)) = self.ui.begin(gfx) else { return };
        if fresh {
            self.forget_bitmaps();
        }
        self.draw(&rt, &b, gfx, cfg);
        self.ui.end(&rt);
        if self.animating() && !self.timer {
            unsafe {
                SetTimer(Some(self.ui.hwnd), T_ANIM, 16, None);
            }
            self.timer = true;
            self.last = Instant::now();
        }
    }

    /// Renders the window into a PNG (screenshot mode).
    #[cfg(feature = "dev")]
    pub fn save_png(&mut self, gfx: &Gfx, cfg: &Config, path: &str) -> Result<()> {
        self.forget_bitmaps();
        let r = crate::panel::render_png(gfx, self.ui.k, W, H, path, |rt, b| self.draw(rt, b, gfx, cfg));
        self.forget_bitmaps();
        r
    }

    /// They belong to one render target.
    fn forget_bitmaps(&mut self) {
        self.icon = None;
        self.rows.iter_mut().for_each(|r| r.bmp = None);
    }

    /// Everything on it that moves.
    fn springs(&mut self) -> impl Iterator<Item = &mut Spring> {
        let rows = self.rows.iter_mut().map(|r| &mut r.on);
        std::iter::once(&mut self.nav).chain(&mut self.picks).chain(&mut self.tog).chain(rows)
    }

    fn animating(&mut self) -> bool {
        self.springs().any(|s| !s.settled())
    }

    pub fn tick(&mut self) {
        let now = Instant::now();
        let dt = (now - self.last).as_secs_f32().min(0.05);
        self.last = now;
        self.springs().for_each(|s| _ = s.step(dt));
        if !self.animating() {
            unsafe {
                let _ = KillTimer(Some(self.ui.hwnd), T_ANIM);
            }
            self.timer = false;
        }
        self.ui.invalidate();
    }

    // ---------------------------------------------------------------- drawing

    /// A card holding rows of the given heights; returns each row's rectangle.
    fn card<const N: usize>(&self, pen: Pen, y: f32, heights: [f32; N]) -> [D2D_RECT_F; N] {
        let r = rect(CX, y, CW, heights.iter().sum());
        pen.fill(r, 8.0, hex(CARD, 1.0));
        let mut top = y;
        let rows = heights.map(|h| {
            top += h;
            rect(CX, top - h, CW, h)
        });
        rows.iter().skip(1).for_each(|r| self.divider(pen, r.top));
        pen.outline(inset(r, 0.5), 8.0, 1.0, hex(LINE, 1.0));
        rows
    }

    fn divider(&self, pen: Pen, y: f32) {
        pen.block(rect(CX + 16.0, y, CW - 32.0, 1.0), hex(LINE, 1.0));
    }

    /// Group heading above a card; returns where the card starts.
    fn heading(&self, pen: Pen, title: &str, y: f32) -> f32 {
        pen.label(&pen.f.head, title, rect(CX + 2.0, y, CW, 20.0), TEXT, 1.0, LEAD);
        y + 28.0
    }

    /// A line of small print below a card.
    fn note(&self, pen: Pen, s: &str, y: f32) {
        pen.label(&pen.f.small, s, rect(CX + 2.0, y, CW - 4.0, 18.0), SUB, 1.0, LEAD);
    }

    /// Label (and optional description) on the left of a row.
    fn row_label(&self, pen: Pen, row: D2D_RECT_F, label: &str, desc: &str) {
        let (x, w) = (row.left + 18.0, CW - 150.0);
        if desc.is_empty() {
            return pen.label(&pen.f.body, label, rect(x, row.top, w, row.bottom - row.top), TEXT, 1.0, LEAD);
        }
        let cy = (row.top + row.bottom) / 2.0;
        pen.label(&pen.f.body, label, rect(x, cy - 20.0, w, 20.0), TEXT, 1.0, LEAD);
        pen.label(&pen.f.small, desc, rect(x, cy + 1.0, w, 18.0), SUB, 1.0, LEAD);
    }

    /// A full switch row: label, description, "On"/"Off" and the switch.
    fn switch_row(&mut self, pen: Pen, cfg: &Config, i: usize, row: D2D_RECT_F) {
        let hit = Hit::Toggle(i);
        self.row_glow(pen, hit, row);
        self.row_label(pen, row, TOGGLES[i].0, TOGGLES[i].1);
        let on = toggle_value(cfg, self.startup, i);
        self.tog[i].target = on as u8 as f32;
        self.row_switch(pen, row, hit, on, self.tog[i].value);
        self.ui.hits.push((hit, row));
    }

    /// Lights up a row the mouse is on.
    fn row_glow(&self, pen: Pen, hit: Hit, row: D2D_RECT_F) {
        if self.ui.hover == Some(hit) {
            pen.fill(inset(row, 1.0), 7.0, hex(CARD_HOT, 1.0));
        }
    }

    /// "On"/"Off" and a switch, `v` of the way to on, at the right of a row.
    fn row_switch(&self, pen: Pen, row: D2D_RECT_F, hit: Hit, on: bool, v: f32) {
        let sw = rect(row.right - 58.0, (row.top + row.bottom) / 2.0 - 10.0, 40.0, 20.0);
        let label = if on { "On" } else { "Off" };
        pen.label(&pen.f.body, label, rect(sw.left - 52.0, sw.top, 42.0, 20.0), SUB, 1.0, TRAIL);
        let (track, knob) = if self.ui.hover == Some(hit) { (0x2e2a25, 6.0) } else { (0x26221e, 5.5) };
        pen.switch(sw, v, 1.0, track, knob + clamp01(v) * 0.5);
    }

    fn button(&mut self, pen: Pen, hit: Hit, r: D2D_RECT_F, label: &str, color: u32) {
        let fill = match (self.ui.hover == Some(hit), self.ui.pressed == Some(hit)) {
            (true, true) => 0x332e28,
            (true, false) => 0x2e2a25,
            _ => 0x28241f,
        };
        pen.fill(r, 6.0, hex(fill, 1.0));
        pen.outline(inset(r, 0.5), 6.0, 1.0, hex(0x35302a, 1.0));
        pen.label(&pen.f.body, label, r, color, 1.0, CENTER);
        self.ui.hits.push((hit, r));
    }

    /// A row with a label, a description and a button.
    fn button_row(&mut self, pen: Pen, row: D2D_RECT_F, (label, desc): (&str, &str), hit: Hit, name: &str, w: f32) {
        self.row_label(pen, row, label, desc);
        let color = if hit == Hit::Quit { DANGER } else { TEXT };
        self.button(pen, hit, rect(row.right - 18.0 - w, row.top + 16.0, w, 32.0), name, color);
    }

    /// A segmented control with a sliding (spring-animated) selection.
    fn segmented(&mut self, pen: Pen, cfg: &Config, pick: Pick, r: D2D_RECT_F, options: &[&str]) {
        let spring = &mut self.picks[pick as usize];
        spring.target = pick.value(cfg);
        let value = spring.value;
        pen.fill(r, 7.0, hex(0x15120f, 1.0));
        pen.outline(inset(r, 0.5), 7.0, 1.0, hex(LINE, 1.0));
        let (w, h) = ((r.right - r.left - 6.0) / options.len() as f32, r.bottom - r.top);
        pen.fill(rect(r.left + 3.0 + value * w, r.top + 3.0, w, h - 6.0), 5.0, hex(0x35302a, 1.0));
        for (i, name) in options.iter().enumerate() {
            let (hit, r) = (Hit::Pick(pick, i as i32), rect(r.left + 3.0 + i as f32 * w, r.top, w, h));
            let on = clamp01(1.0 - (value - i as f32).abs());
            let c = mix(if self.ui.hover == Some(hit) { 0xd4cab8 } else { SUB }, TEXT, on);
            pen.label(&pen.f.small, name, r, c, 1.0, CENTER);
            self.ui.hits.push((hit, r));
        }
    }

    /// A label, and a segmented control `w` wide on the right.
    fn pick_row(&mut self, pen: Pen, cfg: &Config, row: D2D_RECT_F, label: &str, pick: Pick, options: &[&str]) {
        self.row_label(pen, row, label, "");
        self.segmented(pen, cfg, pick, rect(row.right - 318.0, row.top + 10.0, 300.0, 32.0), options);
    }

    /// A label, a slider and its value.
    fn slider(&mut self, pen: Pen, cfg: &Config, row: D2D_RECT_F, label: &str, sl: Sl) {
        self.row_label(pen, row, label, "");
        let (lo, hi) = self.range(cfg, sl);
        let v = slider_value(cfg, sl);
        let unit = if matches!(sl, Sl::X | Sl::Y) { " px" } else { "%" };
        let cy = (row.top + row.bottom) / 2.0;
        let value = rect(row.right - 82.0, cy - 10.0, 64.0, 20.0);
        pen.label(&pen.f.body, &format!("{v}{unit}"), value, SUB, 1.0, TRAIL);
        let tr = rect(row.right - 298.0, cy - 2.0, 200.0, 4.0);
        let frac = if hi > lo { clamp01((v - lo) as f32 / (hi - lo) as f32) } else { 0.0 };
        let at = v2(lerp(tr.left, tr.right, frac), cy);
        pen.fill(tr, 2.0, hex(0x38322b, 1.0));
        pen.fill(D2D_RECT_F { right: at.X, ..tr }, 2.0, hex(ACCENT, 1.0));
        // Windows-style thumb: a ring with an accent center
        pen.disc(at, 10.0, hex(0x2e2a25, 1.0));
        pen.ring(at, 9.5, 1.0, hex(0x433c34, 1.0));
        let big = self.ui.hover == Some(Hit::Slider(sl)) || self.active == Some(sl);
        pen.disc(at, if big { 6.5 } else { 5.0 }, hex(ACCENT, 1.0));
        self.tracks[sl as usize] = tr;
        let hit = D2D_RECT_F { left: tr.left - 12.0, right: tr.right + 12.0, ..row };
        self.ui.hits.push((Hit::Slider(sl), hit));
    }

    fn draw(&mut self, rt: &ID2D1RenderTarget, b: &ID2D1SolidColorBrush, gfx: &Gfx, cfg: &Config) {
        self.ensure_fonts(gfx);
        let Some(f) = self.fonts.clone() else { return };
        let pen = Pen { rt, gfx, b, f: &f };
        self.ui.hits.clear();
        unsafe { rt.Clear(Some(&hex(BG, 1.0))) };

        // ---------------- sidebar
        pen.block(rect(0.0, 0.0, SIDE_W, H), hex(SIDE, 1.0));
        if self.icon.is_none() {
            self.icon = gfx.icon_bitmap(rt, (28.0 * self.ui.k).round() as i32);
        }
        if let Some(icon) = &self.icon {
            pen.image(icon, rect(22.0, 22.0, 28.0, 28.0), 1.0);
        }
        pen.label(&f.brand, "Music Notch", rect(60.0, 22.0, SIDE_W - 70.0, 28.0), TEXT, 1.0, LEAD);

        let item = |i: f32| rect(12.0, 78.0 + i * 40.0, SIDE_W - 24.0, 36.0);
        self.nav.target = self.page as f32;
        let sel = item(self.nav.value);
        pen.fill(sel, 6.0, hex(0x28241f, 1.0));
        for (i, (name, glyph)) in PAGES.iter().enumerate() {
            let r = item(i as f32);
            let (on, hot) = (i == self.page, self.ui.hover == Some(Hit::Nav(i)));
            if hot && !on {
                pen.fill(r, 6.0, hex(0x211d19, 1.0));
            }
            let c = if on || hot { TEXT } else { 0xc4baa9 };
            pen.label(&f.icons, glyph, rect(r.left + 14.0, r.top, 20.0, 36.0), c, 1.0, CENTER);
            pen.label(&f.body, name, rect(r.left + 46.0, r.top, 130.0, 36.0), c, 1.0, LEAD);
            self.ui.hits.push((Hit::Nav(i), r));
        }
        // the accent marker slides between items
        let stretch = 1.0 - ((self.nav.value - self.nav.value.round()).abs() * 2.0).min(1.0);
        let mh = 16.0 * (0.6 + 0.4 * stretch);
        pen.fill(rect(12.0, sel.top + 18.0 - mh / 2.0, 3.0, mh), 1.5, hex(ACCENT, 1.0));

        // ---------------- page
        pen.label(&f.title, PAGES[self.page].0, rect(CX, 22.0, CW, 40.0), TEXT, 1.0, LEAD);
        let y = 84.0;
        match self.page {
            0 => self.page_general(pen, cfg, y),
            1 => self.page_apps(pen, cfg, y),
            2 => self.page_appearance(pen, cfg, y),
            3 => self.page_glow(pen, cfg, y),
            4 => self.page_position(pen, cfg, y),
            5 => self.page_controls(pen, cfg, y),
            _ => self.page_about(pen, y),
        }
        if cfg.save_failed {
            let s = "Couldn't save your settings. Changes will be lost when Music Notch closes.";
            pen.label(&f.body, s, rect(CX + 2.0, H - 40.0, CW, 24.0), DANGER, 1.0, LEAD);
        }
    }

    /// Matches the rows to the apps in the settings, keeping what's loaded.
    fn sync_rows(&mut self, cfg: &Config) {
        if !self.rows.iter().map(|r| &r.id).eq(cfg.apps.iter().map(|a| &a.id)) {
            let mut old = std::mem::take(&mut self.rows);
            for a in &cfg.apps {
                let known = old.iter().position(|r| r.id == a.id).map(|i| old.swap_remove(i));
                self.rows.push(known.unwrap_or_else(|| AppRow {
                    id: a.id.clone(),
                    name: String::new(),
                    icon: None,
                    bmp: None,
                    on: Spring::new(if a.on { 1.0 } else { 0.0 }, 260.0),
                }));
            }
        }
        for (r, a) in self.rows.iter_mut().zip(&cfg.apps) {
            r.on.target = if a.on { 1.0 } else { 0.0 };
        }
        self.scroll = self.scroll.clamp(0.0, self.max_scroll());
    }

    fn max_scroll(&self) -> f32 {
        (self.rows.len() as f32 * APP_ROW - APPS_H).max(0.0)
    }

    /// The scroll bar's handle.
    fn thumb(&self) -> D2D_RECT_F {
        let full = self.rows.len() as f32 * APP_ROW;
        let h = (APPS_H - 12.0) * APPS_H / full.max(APPS_H);
        let y = APPS_Y + 6.0 + (APPS_H - 12.0 - h) * self.scroll / self.max_scroll().max(1.0);
        rect(CX + CW - 9.0, y, 4.0, h)
    }

    fn page_apps(&mut self, pen: Pen, cfg: &Config, y: f32) {
        self.sync_rows(cfg);
        let [only] = self.card(pen, y, [64.0]);
        self.switch_row(pen, cfg, 9, only);
        let any_on = cfg.apps.iter().any(|a| a.on);
        let state = match (cfg.only_my_apps, any_on) {
            (false, _) => "Right now every app can appear on the notch.",
            (true, true) => "Apps that play for the first time are added to the list turned off.",
            (true, false) => "Every app is off, so the notch stays empty.",
        };
        self.note(pen, state, only.bottom + 10.0);
        if !cfg.only_my_apps {
            return;
        }
        self.heading(pen, "Your apps", APPS_Y - 28.0);
        if self.rows.is_empty() {
            let [row] = self.card(pen, APPS_Y, [64.0]);
            return self.row_label(pen, row, "No apps yet", "Play something and it shows up here");
        }
        let [area] = self.card(pen, APPS_Y, [(self.rows.len() as f32 * APP_ROW).min(APPS_H)]);
        let browsers = "Windows sees a browser as one app, so its sites can't be turned off one by one.";
        self.note(pen, browsers, area.bottom + 10.0);

        let long = self.max_scroll() > 0.0;
        unsafe { pen.rt.PushAxisAlignedClip(&inset(area, 1.0), D2D1_ANTIALIAS_MODE_ALIASED) };
        for i in 0..self.rows.len() {
            let row = rect(CX, APPS_Y + i as f32 * APP_ROW - self.scroll, CW, APP_ROW);
            if row.bottom <= area.top || row.top >= area.bottom {
                continue;
            }
            let hit = Hit::App(i);
            self.row_glow(pen, hit, row);
            if i > 0 {
                self.divider(pen, row.top);
            }
            let r = &mut self.rows[i];
            if r.name.is_empty() {
                r.name = crate::apps::display_name(&r.id);
                if r.name.trim().is_empty() {
                    r.name = "Unknown app".into();
                }
                r.icon = crate::apps::icon(&r.id, (24.0 * self.ui.k).round() as u32);
            }
            if r.bmp.is_none() {
                r.bmp = r.icon.as_ref().and_then(|(px, n)| bitmap_of(pen.rt, px, *n, *n));
            }
            let at = rect(row.left + 18.0, row.top + 12.0, 24.0, 24.0);
            match &r.bmp {
                Some(bmp) => draw_bitmap_rounded(pen.rt, bmp, at, 4.0, 1.0),
                None => pen.label(&pen.f.icons, "\u{E8D6}", at, SUB, 1.0, CENTER),
            }
            let name = rect(row.left + 56.0, row.top, CW - 56.0 - 130.0, APP_ROW);
            pen.label(&pen.f.body, &r.name, name, TEXT, 1.0, LEAD);
            let (on, v) = (cfg.apps.get(i).is_some_and(|a| a.on), r.on.value);
            let end = if long { row.right - 8.0 } else { row.right };
            self.row_switch(pen, D2D_RECT_F { right: end, ..row }, hit, on, v);
            let seen = D2D_RECT_F { top: row.top.max(area.top), bottom: row.bottom.min(area.bottom), ..row };
            self.ui.hits.push((hit, seen));
        }
        unsafe { pen.rt.PopAxisAlignedClip() };
        if long {
            let hot = self.grab.is_some() || self.ui.hover == Some(Hit::Scroll);
            let t = self.thumb();
            pen.fill(t, 2.0, hex(if hot { 0x6b5f52 } else { 0x433c34 }, 1.0));
            self.ui.hits.push((Hit::Scroll, D2D_RECT_F { left: t.left - 5.0, right: CX + CW, ..t }));
        }
    }

    fn page_general(&mut self, pen: Pen, cfg: &Config, y: f32) {
        let y = self.heading(pen, "Startup", y);
        let [startup] = self.card(pen, y, [64.0]);
        self.switch_row(pen, cfg, 8, startup);
        let y = self.heading(pen, "Visibility", startup.bottom + 24.0);
        for (row, i) in self.card(pen, y, [64.0; 4]).into_iter().zip([1, 2, 6, 7]) {
            self.switch_row(pen, cfg, i, row);
        }
    }

    fn page_appearance(&mut self, pen: Pen, cfg: &Config, y: f32) {
        let y = self.heading(pen, "Notch", y);
        let [size, opacity, view, timeline, accent] = self.card(pen, y, [52.0; 5]);
        self.slider(pen, cfg, size, "Size", Sl::Scale);
        self.slider(pen, cfg, opacity, "Opacity", Sl::Opacity);
        self.pick_row(pen, cfg, view, "When collapsed, show", Pick::View, &["Song name", "Visualizer"]);
        let styles = ["Writing", "OG waveform", "Plain bar"];
        self.pick_row(pen, cfg, timeline, "Timeline style", Pick::Timeline, &styles);
        self.pick_row(pen, cfg, accent, "Accent color", Pick::Accent, &["Orange", "From cover"]);

        let y = self.heading(pen, "Motion", accent.bottom + 24.0);
        let [bars] = self.card(pen, y, [60.0]);
        self.switch_row(pen, cfg, 3, bars);
    }

    fn page_glow(&mut self, pen: Pen, cfg: &Config, y: f32) {
        let [style, strength, app] = self.card(pen, y, [96.0, 52.0, 64.0]);
        let label = D2D_RECT_F { bottom: style.top + 48.0, ..style };
        self.row_label(pen, label, "Light around the screen, in the cover's colors", "");
        let seg = rect(style.left + 18.0, style.top + 48.0, CW - 36.0, 32.0);
        self.segmented(pen, cfg, Pick::Edge, seg, &["Off", "All around", "From the notch", "New songs only"]);
        self.slider(pen, cfg, strength, "Strength", Sl::Edge);
        self.switch_row(pen, cfg, 10, app);
        let what = match cfg.edge_glow {
            1 => "Moves with the bass, voices and highs of the music, all around the screen.",
            2 => "Moves with the bass, voices and highs of the music, brightest at the notch.",
            3 => "Runs once around the screen when a song starts, then disappears.",
            _ => "Pick a style to see it.",
        };
        let apps = match (cfg.app_glow, cfg.only_my_apps) {
            (true, false) => "For the glow around your music app, choose your apps on the Apps page first.",
            (true, true) => "Every app you turned on in Apps counts as a music app, except browsers.",
            _ => "",
        };
        let listens = if matches!(cfg.edge_glow, 1 | 2) || (cfg.app_glow && cfg.only_my_apps) {
            "To move with the music it listens to what your PC plays. No sound is saved or sent."
        } else {
            ""
        };
        let rest = "It keeps small around maximized and split windows, and hides in full screen.";
        for (i, s) in [what, apps, listens, rest].into_iter().filter(|s| !s.is_empty()).enumerate() {
            self.note(pen, s, app.bottom + 10.0 + i as f32 * 20.0);
        }
    }

    fn page_position(&mut self, pen: Pen, cfg: &Config, y: f32) {
        let y = self.heading(pen, "Placement", y);
        let [align, x, top, display] = self.card(pen, y, [60.0, 52.0, 52.0, 52.0]);
        self.row_label(pen, align, "Alignment", "You can also drag the notch anywhere");
        let seg = rect(align.right - 254.0, align.top + 14.0, 236.0, 32.0);
        self.segmented(pen, cfg, Pick::Anchor, seg, &["Left", "Center", "Right"]);
        let x_label = if cfg.anchor == 1 { "Horizontal offset" } else { "Distance from edge" };
        self.slider(pen, cfg, x, x_label, Sl::X);
        self.slider(pen, cfg, top, "Distance from top", Sl::Y);

        // display picker
        self.row_label(pen, display, "Display", "");
        let cur = self.mons.iter().position(|m| m.name == pick_monitor(cfg).name).unwrap_or(0);
        let label = self.mons.get(cur).map_or("Display 1".into(), |m| {
            let name = if m.primary { "Primary".to_string() } else { format!("Display {}", cur + 1) };
            format!("{name}  ·  {} × {}", m.width(), m.height())
        });
        let cy = (display.top + display.bottom) / 2.0;
        let next = rect(display.right - 48.0, cy - 15.0, 30.0, 30.0);
        let prev = rect(next.left - 220.0, cy - 15.0, 30.0, 30.0);
        if self.mons.len() > 1 {
            self.button(pen, Hit::MonPrev, prev, "‹", TEXT);
            self.button(pen, Hit::MonNext, next, "›", TEXT);
            let between = D2D_RECT_F { left: prev.right, right: next.left, ..display };
            pen.label(&pen.f.body, &label, between, SUB, 1.0, CENTER);
        } else {
            let all = D2D_RECT_F { left: prev.left, right: next.right, ..display };
            pen.label(&pen.f.body, &label, all, SUB, 1.0, TRAIL);
        }

        let y = self.heading(pen, "Movement", display.bottom + 24.0);
        let [lock, reset] = self.card(pen, y, [64.0; 2]);
        self.switch_row(pen, cfg, 4, lock);
        let text = ("Reset position", "Move the notch back to the top center");
        self.button_row(pen, reset, text, Hit::Snap, "Reset", 96.0);
    }

    fn page_controls(&mut self, pen: Pen, cfg: &Config, y: f32) {
        let y = self.heading(pen, "Mouse", y);
        let [hover, scroll] = self.card(pen, y, [64.0; 2]);
        self.switch_row(pen, cfg, 0, hover);
        self.switch_row(pen, cfg, 5, scroll);
        let y = self.heading(pen, "Gestures and shortcuts", scroll.bottom + 24.0);
        for (row, (what, how)) in self.card(pen, y, [44.0; 5]).into_iter().zip(SHORTCUTS) {
            let how = if how.is_empty() { crate::hotkey::label() } else { how };
            self.row_label(pen, row, what, "");
            let r = D2D_RECT_F { left: row.left + 240.0, right: row.right - 18.0, ..row };
            pen.label(&pen.f.body, how, r, SUB, 1.0, TRAIL);
        }
    }

    fn page_about(&mut self, pen: Pen, y: f32) {
        let [r] = self.card(pen, y, [88.0]);
        // Not kept: this page is rarely drawn.
        if let Some(icon) = pen.gfx.icon_bitmap(pen.rt, (56.0 * self.ui.k).round() as i32) {
            pen.image(&icon, rect(r.left + 18.0, r.top + 16.0, 56.0, 56.0), 1.0);
        }
        let (x, version) = (r.left + 90.0, concat!("Version ", env!("CARGO_PKG_VERSION")));
        pen.label(&pen.f.brand, "Music Notch", rect(x, r.top + 22.0, 300.0, 22.0), TEXT, 1.0, LEAD);
        pen.label(&pen.f.body, version, rect(x, r.top + 46.0, 300.0, 20.0), SUB, 1.0, LEAD);
        // author credit: opens the project page
        let hot = self.ui.hover == Some(Hit::Credit);
        let credit = D2D_RECT_F { left: r.right - 178.0, right: r.right - 18.0, ..r };
        pen.label(&pen.f.body, AUTHOR_CREDIT, credit, if hot { ACCENT } else { SUB }, 1.0, TRAIL);
        self.ui.hits.push((Hit::Credit, rect(credit.right - 80.0, r.top + 30.0, 80.0, 28.0)));

        let y = self.heading(pen, "Project", r.bottom + 24.0);
        let [code, updates] = self.card(pen, y, [64.0; 2]);
        let text = ("Source code", "Open-source under the MIT License");
        self.button_row(pen, code, text, Hit::Credit, "GitHub", 110.0);
        let text = ("Check for updates", "Opens the latest release in your browser");
        self.button_row(pen, updates, text, Hit::Updates, "Check", 110.0);

        let y = self.heading(pen, "App", updates.bottom + 24.0);
        let [tour, quit] = self.card(pen, y, [64.0; 2]);
        let text = ("Welcome tour", "A quick look at how Music Notch works");
        self.button_row(pen, tour, text, Hit::Tour, "Start tour", 110.0);
        let text = ("Quit Music Notch", "Closes the notch and its tray icon");
        self.button_row(pen, quit, text, Hit::Quit, "Quit", 110.0);
    }

    // ---------------------------------------------------------------- input

    fn range(&self, cfg: &Config, sl: Sl) -> (i32, i32) {
        let m = pick_monitor(cfg);
        match sl {
            Sl::X if cfg.anchor == 1 => (-m.width() / 2, m.width() / 2),
            Sl::X => (0, (m.width() - 300).max(0)),
            Sl::Y => {
                let coll_h = (38.0 * m.dpi as f32 / 96.0 * cfg.scale as f32 / 100.0).round() as i32;
                (0, (m.height() - coll_h).max(0))
            }
            Sl::Scale => (70, 160),
            Sl::Opacity => (30, 100),
            Sl::Edge => (10, 100),
        }
    }

    fn value_at(&self, cfg: &Config, sl: Sl, x: f32) -> i32 {
        let tr = self.tracks[sl as usize];
        let (lo, hi) = self.range(cfg, sl);
        let frac = ((x - tr.left) / (tr.right - tr.left).max(1.0)).clamp(0.0, 1.0);
        let mut v = (lo as f32 + frac * (hi - lo) as f32).round() as i32;
        if sl == Sl::X && cfg.anchor == 1 && v.abs() < (hi - lo) / 80 {
            v = 0; // gentle detent at center
        }
        v
    }

    pub fn on_move(&mut self, x: i32, y: i32, cfg: &Config) -> Action {
        let (lx, ly) = self.ui.logical(x, y);
        if let Some(at) = self.grab {
            let t = self.thumb();
            let room = APPS_H - 12.0 - (t.bottom - t.top);
            self.scroll = ((ly - at - APPS_Y - 6.0) / room.max(1.0)).clamp(0.0, 1.0) * self.max_scroll();
            self.ui.track();
            self.ui.invalidate();
            return Action::None;
        }
        if let Some(sl) = self.active {
            self.ui.track();
            return Action::Slider(sl, self.value_at(cfg, sl, lx), false);
        }
        self.ui.mouse_move(lx, ly);
        Action::None
    }

    /// The mouse button went up somewhere else. A slider stays where it was.
    pub fn let_go(&mut self, cfg: &Config) -> Action {
        (self.grab, self.ui.pressed) = (None, None);
        self.active.take().map_or(Action::None, |sl| Action::Slider(sl, slider_value(cfg, sl), true))
    }

    pub fn on_leave(&mut self) {
        // While a slider is dragged it keeps its highlight.
        self.ui.mouse_leave(self.active.is_none());
    }

    pub fn on_down(&mut self, x: i32, y: i32, cfg: &Config) -> Action {
        let (lx, ly) = self.ui.logical(x, y);
        let h = self.ui.hit(lx, ly);
        self.ui.pressed = h;
        self.ui.invalidate();
        if h == Some(Hit::Scroll) {
            self.grab = Some(ly - self.thumb().top);
        }
        if let Some(Hit::Slider(sl)) = h {
            self.active = Some(sl);
            return Action::Slider(sl, self.value_at(cfg, sl, lx), false);
        }
        Action::None
    }

    pub fn on_up(&mut self, x: i32, y: i32, cfg: &Config) -> Action {
        let (lx, ly) = self.ui.logical(x, y);
        if let Some(sl) = self.active.take() {
            self.ui.pressed = None;
            self.ui.invalidate();
            return Action::Slider(sl, self.value_at(cfg, sl, lx), true);
        }
        self.grab = None;
        let Some(h) = self.ui.click(lx, ly) else { return Action::None };
        match h {
            Hit::Nav(i) => {
                if i != self.page {
                    self.page = i;
                    self.ui.hover = None;
                    self.active = None;
                    self.ui.invalidate();
                }
                Action::None
            }
            Hit::Pick(what, i) => Action::Pick(what, i),
            Hit::Toggle(i) => Action::Toggle(i),
            Hit::Snap => Action::Snap,
            Hit::MonPrev => Action::Monitor(-1),
            Hit::MonNext => Action::Monitor(1),
            Hit::Quit => Action::Quit,
            Hit::Credit => Action::Open(AUTHOR_URL),
            Hit::Updates => Action::Open(UPDATES_URL),
            Hit::Tour => Action::Tour,
            Hit::App(i) => self.rows.get(i).map_or(Action::None, |r| Action::App(r.id.clone())),
            Hit::Slider(_) | Hit::Scroll => Action::None,
        }
    }

    pub fn on_wheel(&mut self, delta: i32, cfg: &Config) -> Action {
        if matches!(self.ui.hover, Some(Hit::App(_) | Hit::Scroll)) {
            let by = delta as f32 / WHEEL_DELTA as f32 * APP_ROW;
            self.scroll = (self.scroll - by).clamp(0.0, self.max_scroll());
            self.ui.hover = None; // another row is under the mouse now
            self.ui.invalidate();
            return Action::None;
        }
        let Some(Hit::Slider(sl)) = self.ui.hover else { return Action::None };
        let step = if matches!(sl, Sl::X | Sl::Y) { 4 } else { 1 };
        let (lo, hi) = self.range(cfg, sl);
        let v = (slider_value(cfg, sl) + step * delta.signum()).clamp(lo, hi);
        Action::Slider(sl, v, true)
    }
}

fn slider_value(cfg: &Config, sl: Sl) -> i32 {
    match sl {
        Sl::X => cfg.x_off,
        Sl::Y => cfg.y_off,
        Sl::Scale => cfg.scale,
        Sl::Opacity => cfg.opacity,
        Sl::Edge => cfg.edge_strength,
    }
}
