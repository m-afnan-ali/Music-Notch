//! The settings window. Custom drawn with Direct2D so it matches the notch,
//! created on demand and fully destroyed (render target and all) when closed.

// Drawing helpers take a render target, brush, fonts and geometry; bundling
// them into structs would only add noise.
#![allow(clippy::too_many_arguments)]

use std::time::Instant;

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
    anim::{lerp, Spring},
    config::Config,
    gfx::*,
    panel::{inset, mix, switch, text, Panel, CENTER, LEAD, TRAIL},
};

pub const CLASS: PCWSTR = w!("MusicNotchSettings");
pub const W: f32 = 780.0;
pub const H: f32 = 600.0;
const T_ANIM: usize = 1;

const SIDE_W: f32 = 212.0;
const CX: f32 = SIDE_W + 32.0;
const CW: f32 = W - CX - 32.0;

const BG: u32 = 0x12100e;
const SIDE: u32 = 0x181512;
const CARD: u32 = 0x1c1916;
const CARD_HOT: u32 = 0x23201c;
const LINE: u32 = 0x2c2823;
const TEXT: u32 = 0xefe7da;
const SUB: u32 = 0xa89c8b;
const ACCENT: u32 = 0xff5a36;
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

#[derive(Clone, Copy, PartialEq)]
pub enum Hit {
    Nav(usize),
    Seg(i32),
    View(i32),
    Timeline(i32),
    Accent(i32),
    Edge(i32),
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
    Anchor(i32),
    View(i32),
    Timeline(i32),
    Accent(i32),
    Edge(i32),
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
    fonts: Option<Fonts>,
    /// The app icon, made for one render target (keyed by its pointer).
    icon: Option<(usize, ID2D1Bitmap)>,
    tracks: [D2D_RECT_F; 5],
    active: Option<Sl>,
    page: usize,
    nav: Spring,
    seg: Spring,
    seg_view: Spring,
    seg_tl: Spring,
    seg_acc: Spring,
    seg_edge: Spring,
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
            let v = if toggle_value(cfg, startup, i) { 1.0 } else { 0.0 };
            t.reset(v, v);
        }
        Self {
            ui,
            fonts: None,
            icon: None,
            tracks: [D2D_RECT_F::default(); 5],
            active: None,
            page: 0,
            nav: Spring::new(0.0, 320.0),
            seg: Spring::new(cfg.anchor as f32, 260.0),
            seg_view: Spring::new(cfg.idle_view as f32, 260.0),
            seg_tl: Spring::new(cfg.timeline as f32, 260.0),
            seg_acc: Spring::new(if cfg.accent_cover { 1.0 } else { 0.0 }, 260.0),
            seg_edge: Spring::new(cfg.edge_glow as f32, 260.0),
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
        let ui = Panel::create(cfg, hinst, CLASS, w!("Music Notch Settings"), style, 0x121518, W, H)?;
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
        self.nav.reset(self.page as f32, self.page as f32);
    }

    /// Overrides the "Start with Windows" state (and its switch position).
    pub fn set_startup(&mut self, on: bool) {
        self.startup = on;
        let v = if on { 1.0 } else { 0.0 };
        self.tog[8].reset(v, v);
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
            self.fonts = f().ok();
        }
    }

    pub fn paint(&mut self, gfx: &Gfx, cfg: &Config) {
        let Some((rt, b, fresh)) = self.ui.begin(gfx) else { return };
        if fresh {
            self.forget_bitmaps();
        }
        unsafe { self.draw(&rt, &b, gfx, cfg) };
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
        let r = crate::panel::render_png(gfx, self.ui.k, W, H, path, |rt, b| unsafe { self.draw(rt, b, gfx, cfg) });
        self.forget_bitmaps();
        r
    }

    /// They belong to one render target.
    fn forget_bitmaps(&mut self) {
        self.icon = None;
        self.rows.iter_mut().for_each(|r| r.bmp = None);
    }

    fn animating(&self) -> bool {
        !self.nav.settled()
            || !self.seg.settled()
            || !self.seg_view.settled()
            || !self.seg_tl.settled()
            || !self.seg_acc.settled()
            || !self.seg_edge.settled()
            || self.tog.iter().any(|t| !t.settled())
            || self.rows.iter().any(|r| !r.on.settled())
    }

    pub fn tick(&mut self) {
        let now = Instant::now();
        let dt = (now - self.last).as_secs_f32().min(0.05);
        self.last = now;
        self.nav.step(dt);
        self.seg.step(dt);
        self.seg_view.step(dt);
        self.seg_tl.step(dt);
        self.seg_acc.step(dt);
        self.seg_edge.step(dt);
        for t in self.tog.iter_mut().chain(self.rows.iter_mut().map(|r| &mut r.on)) {
            t.step(dt);
        }
        if !self.animating() {
            unsafe {
                let _ = KillTimer(Some(self.ui.hwnd), T_ANIM);
            }
            self.timer = false;
        }
        self.ui.invalidate();
    }

    // ---------------------------------------------------------------- drawing

    fn font(&self, pick: fn(&Fonts) -> &IDWriteTextFormat) -> Option<IDWriteTextFormat> {
        self.fonts.as_ref().map(|f| pick(f).clone())
    }

    /// The app icon, cached for this render target.
    unsafe fn app_icon(&mut self, rt: &ID2D1RenderTarget, gfx: &Gfx, px: i32) -> Option<ID2D1Bitmap> {
        let key = rt.as_raw() as usize;
        if let Some((k, bmp)) = &self.icon {
            if *k == key {
                return Some(bmp.clone());
            }
        }
        let bmp = gfx.icon_bitmap(rt, px)?;
        self.icon = Some((key, bmp.clone()));
        Some(bmp)
    }

    /// A card holding rows of the given heights; returns each row's rectangle.
    unsafe fn card(&self, rt: &ID2D1RenderTarget, b: &ID2D1SolidColorBrush, y: f32, rows: &[f32]) -> Vec<D2D_RECT_F> {
        let total: f32 = rows.iter().sum();
        let r = rect(CX, y, CW, total);
        b.SetColor(&hex(CARD, 1.0));
        rt.FillRoundedRectangle(&rr(r, 8.0), b);
        let mut out = Vec::with_capacity(rows.len());
        let mut top = y;
        for (i, h) in rows.iter().enumerate() {
            let row = rect(CX, top, CW, *h);
            if i > 0 {
                b.SetColor(&hex(LINE, 1.0));
                rt.FillRectangle(&rect(CX + 16.0, top, CW - 32.0, 1.0), b);
            }
            out.push(row);
            top += h;
        }
        b.SetColor(&hex(LINE, 1.0));
        let inset = D2D_RECT_F { left: r.left + 0.5, top: r.top + 0.5, right: r.right - 0.5, bottom: r.bottom - 0.5 };
        rt.DrawRoundedRectangle(&rr(inset, 8.0), b, 1.0, None);
        out
    }

    /// Group heading above a card; returns where the card starts.
    unsafe fn heading(&self, rt: &ID2D1RenderTarget, gfx: &Gfx, b: &ID2D1SolidColorBrush, title: &str, y: f32) -> f32 {
        if let Some(f) = self.font(|f| &f.head) {
            text(rt, gfx, b, &f, title, rect(CX + 2.0, y, CW, 20.0), TEXT, 1.0, DWRITE_TEXT_ALIGNMENT_LEADING);
        }
        y + 28.0
    }

    /// Label (and optional description) on the left of a row.
    unsafe fn row_label(
        &self,
        rt: &ID2D1RenderTarget,
        gfx: &Gfx,
        b: &ID2D1SolidColorBrush,
        row: D2D_RECT_F,
        label: &str,
        desc: &str,
        width: f32,
    ) {
        let (Some(body), Some(small)) = (self.font(|f| &f.body), self.font(|f| &f.small)) else { return };
        let x = row.left + 18.0;
        if desc.is_empty() {
            text(rt, gfx, b, &body, label, rect(x, row.top, width, row.bottom - row.top), TEXT, 1.0, LEAD);
        } else {
            let cy = (row.top + row.bottom) / 2.0;
            text(rt, gfx, b, &body, label, rect(x, cy - 20.0, width, 20.0), TEXT, 1.0, LEAD);
            text(rt, gfx, b, &small, desc, rect(x, cy + 1.0, width, 18.0), SUB, 1.0, LEAD);
        }
    }

    /// A full switch row: label, description, "On"/"Off" and the switch.
    unsafe fn switch_row(
        &mut self,
        rt: &ID2D1RenderTarget,
        gfx: &Gfx,
        b: &ID2D1SolidColorBrush,
        cfg: &Config,
        i: usize,
        row: D2D_RECT_F,
    ) {
        let (name, desc) = TOGGLES[i];
        if self.ui.hover == Some(Hit::Toggle(i)) {
            b.SetColor(&hex(CARD_HOT, 1.0));
            rt.FillRoundedRectangle(&rr(inset(row, 1.0), 7.0), b);
        }
        self.row_label(rt, gfx, b, row, name, desc, CW - 150.0);
        let on = toggle_value(cfg, self.startup, i);
        self.tog[i].target = if on { 1.0 } else { 0.0 };
        self.row_switch(rt, gfx, b, row, Hit::Toggle(i), on, self.tog[i].value);
        self.ui.hits.push((Hit::Toggle(i), row));
    }

    /// "On"/"Off" and a switch, `v` of the way to on, at the right of a row.
    unsafe fn row_switch(
        &self,
        rt: &ID2D1RenderTarget,
        gfx: &Gfx,
        b: &ID2D1SolidColorBrush,
        row: D2D_RECT_F,
        hit: Hit,
        on: bool,
        v: f32,
    ) {
        let t = v.clamp(0.0, 1.0);
        let cy = (row.top + row.bottom) / 2.0;
        let sw = rect(row.right - 18.0 - 40.0, cy - 10.0, 40.0, 20.0);
        if let Some(small) = self.font(|f| &f.body) {
            let label = if on { "On" } else { "Off" };
            text(rt, gfx, b, &small, label, rect(sw.left - 52.0, cy - 10.0, 42.0, 20.0), SUB, 1.0, TRAIL);
        }
        let hot = self.ui.hover == Some(hit);
        let track = if hot { 0x2e2a25 } else { 0x26221e };
        let knob = if hot { 6.0 } else { 5.5 } + t * 0.5;
        switch(rt, b, sw, v, 1.0, track, ACCENT, knob);
    }

    unsafe fn button(
        &mut self,
        rt: &ID2D1RenderTarget,
        gfx: &Gfx,
        b: &ID2D1SolidColorBrush,
        hit: Hit,
        r: D2D_RECT_F,
        label: &str,
        color: u32,
    ) {
        let hov = self.ui.hover == Some(hit);
        let down = hov && self.ui.pressed == Some(hit);
        b.SetColor(&hex(
            if down {
                0x332e28
            } else if hov {
                0x2e2a25
            } else {
                0x28241f
            },
            1.0,
        ));
        rt.FillRoundedRectangle(&rr(r, 6.0), b);
        b.SetColor(&hex(0x35302a, 1.0));
        rt.DrawRoundedRectangle(&rr(inset(r, 0.5), 6.0), b, 1.0, None);
        if let Some(f) = self.font(|f| &f.body) {
            text(rt, gfx, b, &f, label, r, color, 1.0, CENTER);
        }
        self.ui.hits.push((hit, r));
    }

    /// A segmented control with a sliding (spring-animated) selection.
    unsafe fn segmented(
        &mut self,
        rt: &ID2D1RenderTarget,
        gfx: &Gfx,
        b: &ID2D1SolidColorBrush,
        seg: D2D_RECT_F,
        options: &[&str],
        value: f32,
        hit: fn(i32) -> Hit,
    ) {
        let Some(font) = self.font(|f| &f.small) else { return };
        let (w, h) = (seg.right - seg.left, seg.bottom - seg.top);
        b.SetColor(&hex(0x15120f, 1.0));
        rt.FillRoundedRectangle(&rr(seg, 7.0), b);
        b.SetColor(&hex(LINE, 1.0));
        let inset =
            D2D_RECT_F { left: seg.left + 0.5, top: seg.top + 0.5, right: seg.right - 0.5, bottom: seg.bottom - 0.5 };
        rt.DrawRoundedRectangle(&rr(inset, 7.0), b, 1.0, None);
        let n = options.len() as f32;
        let sw = (w - 6.0) / n;
        let sel = rect(seg.left + 3.0 + value * sw, seg.top + 3.0, sw, h - 6.0);
        b.SetColor(&hex(0x35302a, 1.0));
        rt.FillRoundedRectangle(&rr(sel, 5.0), b);
        for (i, name) in options.iter().enumerate() {
            let r = rect(seg.left + 3.0 + i as f32 * sw, seg.top, sw, h);
            let on = (1.0 - (value - i as f32).abs()).clamp(0.0, 1.0);
            let hot = self.ui.hover == Some(hit(i as i32));
            let c = mix(if hot { 0xd4cab8 } else { SUB }, TEXT, on);
            text(rt, gfx, b, &font, name, r, c, 1.0, CENTER);
            self.ui.hits.push((hit(i as i32), r));
        }
    }

    /// A slider on the right of a row, with its value next to it.
    unsafe fn slider(
        &mut self,
        rt: &ID2D1RenderTarget,
        gfx: &Gfx,
        b: &ID2D1SolidColorBrush,
        cfg: &Config,
        sl: Sl,
        row: D2D_RECT_F,
    ) {
        let (lo, hi) = self.range(cfg, sl);
        let v = slider_value(cfg, sl);
        let unit = if matches!(sl, Sl::X | Sl::Y) { " px" } else { "%" };
        let cy = (row.top + row.bottom) / 2.0;
        if let Some(f) = self.font(|f| &f.body) {
            let vr = rect(row.right - 18.0 - 64.0, cy - 10.0, 64.0, 20.0);
            text(rt, gfx, b, &f, &format!("{v}{unit}"), vr, SUB, 1.0, TRAIL);
        }
        let tr = D2D_RECT_F {
            left: row.right - 18.0 - 64.0 - 16.0 - 200.0,
            top: cy - 2.0,
            right: row.right - 18.0 - 64.0 - 16.0,
            bottom: cy + 2.0,
        };
        let frac = if hi > lo { (v - lo) as f32 / (hi - lo) as f32 } else { 0.0 }.clamp(0.0, 1.0);
        let kx = lerp(tr.left, tr.right, frac);
        b.SetColor(&hex(0x38322b, 1.0));
        rt.FillRoundedRectangle(&rr(tr, 2.0), b);
        b.SetColor(&hex(ACCENT, 1.0));
        rt.FillRoundedRectangle(&rr(D2D_RECT_F { right: kx, ..tr }, 2.0), b);
        let big = self.ui.hover == Some(Hit::Slider(sl)) || self.active == Some(sl);
        // Windows-style thumb: a ring with an accent center
        b.SetColor(&hex(0x2e2a25, 1.0));
        rt.FillEllipse(&D2D1_ELLIPSE { point: v2(kx, cy), radiusX: 10.0, radiusY: 10.0 }, b);
        b.SetColor(&hex(0x433c34, 1.0));
        rt.DrawEllipse(&D2D1_ELLIPSE { point: v2(kx, cy), radiusX: 9.5, radiusY: 9.5 }, b, 1.0, None);
        let kr = if big { 6.5 } else { 5.0 };
        b.SetColor(&hex(ACCENT, 1.0));
        rt.FillEllipse(&D2D1_ELLIPSE { point: v2(kx, cy), radiusX: kr, radiusY: kr }, b);
        self.tracks[sl as usize] = tr;
        self.ui.hits.push((
            Hit::Slider(sl),
            D2D_RECT_F { left: tr.left - 12.0, top: row.top, right: tr.right + 12.0, bottom: row.bottom },
        ));
    }

    unsafe fn draw(&mut self, rt: &ID2D1RenderTarget, b: &ID2D1SolidColorBrush, gfx: &Gfx, cfg: &Config) {
        self.ensure_fonts(gfx);
        let Some(f) = &self.fonts else { return };
        let (f_title, f_brand, f_body, f_icons) = (f.title.clone(), f.brand.clone(), f.body.clone(), f.icons.clone());
        self.ui.hits.clear();
        rt.Clear(Some(&hex(BG, 1.0)));

        // ---------------- sidebar
        b.SetColor(&hex(SIDE, 1.0));
        rt.FillRectangle(&rect(0.0, 0.0, SIDE_W, H), b);
        if let Some(icon) = self.app_icon(rt, gfx, (28.0 * self.ui.k).round() as i32) {
            rt.DrawBitmap(&icon, Some(&rect(22.0, 22.0, 28.0, 28.0)), 1.0, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, None);
        }
        text(rt, gfx, b, &f_brand, "Music Notch", rect(60.0, 22.0, SIDE_W - 70.0, 28.0), TEXT, 1.0, LEAD);

        let nav_y = |i: f32| 78.0 + i * 40.0;
        self.nav.target = self.page as f32;
        let sel_y = nav_y(self.nav.value);
        b.SetColor(&hex(0x28241f, 1.0));
        rt.FillRoundedRectangle(&rr(rect(12.0, sel_y, SIDE_W - 24.0, 36.0), 6.0), b);
        for (i, (name, glyph)) in PAGES.iter().enumerate() {
            let r = rect(12.0, nav_y(i as f32), SIDE_W - 24.0, 36.0);
            let hot = self.ui.hover == Some(Hit::Nav(i));
            if hot && i != self.page {
                b.SetColor(&hex(0x211d19, 1.0));
                rt.FillRoundedRectangle(&rr(r, 6.0), b);
            }
            let on = i == self.page;
            let c = if on || hot { TEXT } else { 0xc4baa9 };
            text(
                rt,
                gfx,
                b,
                &f_icons,
                glyph,
                rect(r.left + 14.0, r.top, 20.0, 36.0),
                c,
                1.0,
                DWRITE_TEXT_ALIGNMENT_CENTER,
            );
            text(rt, gfx, b, &f_body, name, rect(r.left + 46.0, r.top, 130.0, 36.0), c, 1.0, LEAD);
            self.ui.hits.push((Hit::Nav(i), r));
        }
        // the accent marker slides between items
        let stretch = 1.0 - ((self.nav.value - self.nav.value.round()).abs() * 2.0).min(1.0);
        let mh = 16.0 * (0.6 + 0.4 * stretch);
        b.SetColor(&hex(ACCENT, 1.0));
        rt.FillRoundedRectangle(&rr(rect(12.0, sel_y + 18.0 - mh / 2.0, 3.0, mh), 1.5), b);

        // ---------------- page
        let (title, _) = PAGES[self.page];
        text(rt, gfx, b, &f_title, title, rect(CX, 22.0, CW, 40.0), TEXT, 1.0, LEAD);
        let y0 = 84.0;
        match self.page {
            0 => self.page_general(rt, gfx, b, cfg, y0),
            1 => self.page_apps(rt, gfx, b, cfg, y0),
            2 => self.page_appearance(rt, gfx, b, cfg, y0),
            3 => self.page_glow(rt, gfx, b, cfg, y0),
            4 => self.page_position(rt, gfx, b, cfg, y0),
            5 => self.page_controls(rt, gfx, b, cfg, y0),
            _ => self.page_about(rt, gfx, b, y0),
        }
        if cfg.save_failed {
            let s = "Couldn't save your settings. Changes will be lost when Music Notch closes.";
            text(rt, gfx, b, &f_body, s, rect(CX + 2.0, H - 40.0, CW, 24.0), DANGER, 1.0, LEAD);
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

    unsafe fn page_apps(&mut self, rt: &ID2D1RenderTarget, gfx: &Gfx, b: &ID2D1SolidColorBrush, cfg: &Config, y: f32) {
        self.sync_rows(cfg);
        let rows = self.card(rt, b, y, &[64.0]);
        self.switch_row(rt, gfx, b, cfg, 9, rows[0]);
        let (Some(body), Some(small)) = (self.font(|f| &f.body), self.font(|f| &f.small)) else { return };
        let note = |s: &str, y: f32| {
            text(rt, gfx, b, &small, s, rect(CX + 2.0, y, CW - 4.0, 18.0), SUB, 1.0, LEAD);
        };
        let any_on = cfg.apps.iter().any(|a| a.on);
        note(
            match (cfg.only_my_apps, any_on) {
                (false, _) => "Right now every app can appear on the notch.",
                (true, true) => "Apps that play for the first time are added to the list turned off.",
                (true, false) => "Every app is off, so the notch stays empty.",
            },
            rows[0].bottom + 10.0,
        );
        if !cfg.only_my_apps {
            return;
        }
        self.heading(rt, gfx, b, "Your apps", APPS_Y - 28.0);
        if self.rows.is_empty() {
            let row = self.card(rt, b, APPS_Y, &[64.0])[0];
            self.row_label(rt, gfx, b, row, "No apps yet", "Play something and it shows up here", CW - 40.0);
            return;
        }
        let h = (self.rows.len() as f32 * APP_ROW).min(APPS_H);
        let area = self.card(rt, b, APPS_Y, &[h])[0];
        note("Windows sees a browser as one app, so its sites can't be turned off one by one.", area.bottom + 10.0);

        let long = self.max_scroll() > 0.0;
        rt.PushAxisAlignedClip(&inset(area, 1.0), D2D1_ANTIALIAS_MODE_ALIASED);
        for i in 0..self.rows.len() {
            let row = rect(CX, APPS_Y + i as f32 * APP_ROW - self.scroll, CW, APP_ROW);
            if row.bottom <= area.top || row.top >= area.bottom {
                continue;
            }
            let hit = Hit::App(i);
            if self.ui.hover == Some(hit) {
                b.SetColor(&hex(CARD_HOT, 1.0));
                rt.FillRoundedRectangle(&rr(inset(row, 1.0), 7.0), b);
            }
            if i > 0 {
                b.SetColor(&hex(LINE, 1.0));
                rt.FillRectangle(&rect(CX + 16.0, row.top, CW - 32.0, 1.0), b);
            }
            let k = self.ui.k;
            let r = &mut self.rows[i];
            if r.name.is_empty() {
                r.name = crate::apps::display_name(&r.id);
                if r.name.trim().is_empty() {
                    r.name = "Unknown app".into();
                }
                r.icon = crate::apps::icon(&r.id, (24.0 * k).round() as u32);
            }
            if r.bmp.is_none() {
                r.bmp = r.icon.as_ref().and_then(|(px, n)| bitmap_from_pixels(rt, px, *n));
            }
            let at = rect(row.left + 18.0, row.top + 12.0, 24.0, 24.0);
            match &r.bmp {
                Some(bmp) => draw_bitmap_rounded(rt, bmp, at, 4.0, 1.0),
                None => {
                    if let Some(icons) = self.font(|f| &f.icons) {
                        text(rt, gfx, b, &icons, "\u{E8D6}", at, SUB, 1.0, CENTER);
                    }
                }
            }
            let r = &self.rows[i];
            let name = rect(row.left + 56.0, row.top, CW - 56.0 - 130.0, APP_ROW);
            text(rt, gfx, b, &body, &r.name, name, TEXT, 1.0, LEAD);
            let end = if long { row.right - 8.0 } else { row.right };
            let on = cfg.apps.get(i).is_some_and(|a| a.on);
            self.row_switch(rt, gfx, b, D2D_RECT_F { right: end, ..row }, hit, on, r.on.value);
            let seen = D2D_RECT_F { top: row.top.max(area.top), bottom: row.bottom.min(area.bottom), ..row };
            self.ui.hits.push((hit, seen));
        }
        rt.PopAxisAlignedClip();
        if long {
            let hot = self.grab.is_some() || self.ui.hover == Some(Hit::Scroll);
            let t = self.thumb();
            b.SetColor(&hex(if hot { 0x6b5f52 } else { 0x433c34 }, 1.0));
            rt.FillRoundedRectangle(&rr(t, 2.0), b);
            self.ui.hits.push((Hit::Scroll, D2D_RECT_F { left: t.left - 5.0, right: CX + CW, ..t }));
        }
    }

    unsafe fn page_general(
        &mut self,
        rt: &ID2D1RenderTarget,
        gfx: &Gfx,
        b: &ID2D1SolidColorBrush,
        cfg: &Config,
        y: f32,
    ) {
        let y = self.heading(rt, gfx, b, "Startup", y);
        let rows = self.card(rt, b, y, &[64.0]);
        self.switch_row(rt, gfx, b, cfg, 8, rows[0]);
        let y = self.heading(rt, gfx, b, "Visibility", rows[0].bottom + 24.0);
        let rows = self.card(rt, b, y, &[64.0; 4]);
        for (row, i) in rows.into_iter().zip([1, 2, 6, 7]) {
            self.switch_row(rt, gfx, b, cfg, i, row);
        }
    }

    unsafe fn page_appearance(
        &mut self,
        rt: &ID2D1RenderTarget,
        gfx: &Gfx,
        b: &ID2D1SolidColorBrush,
        cfg: &Config,
        y: f32,
    ) {
        let y = self.heading(rt, gfx, b, "Notch", y);
        let rows = self.card(rt, b, y, &[52.0, 52.0, 52.0, 52.0, 52.0]);
        self.row_label(rt, gfx, b, rows[0], "Size", "", 160.0);
        self.slider(rt, gfx, b, cfg, Sl::Scale, rows[0]);
        self.row_label(rt, gfx, b, rows[1], "Opacity", "", 160.0);
        self.slider(rt, gfx, b, cfg, Sl::Opacity, rows[1]);
        self.row_label(rt, gfx, b, rows[2], "When collapsed, show", "", 220.0);
        self.seg_view.target = cfg.idle_view as f32;
        let v = self.seg_view.value;
        let seg = |row: D2D_RECT_F| rect(row.right - 18.0 - 300.0, row.top + 10.0, 300.0, 32.0);
        self.segmented(rt, gfx, b, seg(rows[2]), &["Song name", "Visualizer"], v, Hit::View);
        self.row_label(rt, gfx, b, rows[3], "Timeline style", "", 220.0);
        self.seg_tl.target = cfg.timeline as f32;
        let v = self.seg_tl.value;
        self.segmented(rt, gfx, b, seg(rows[3]), &["Writing", "OG waveform", "Plain bar"], v, Hit::Timeline);
        self.row_label(rt, gfx, b, rows[4], "Accent color", "", 220.0);
        self.seg_acc.target = if cfg.accent_cover { 1.0 } else { 0.0 };
        let v = self.seg_acc.value;
        self.segmented(rt, gfx, b, seg(rows[4]), &["Orange", "From cover"], v, Hit::Accent);

        let y = self.heading(rt, gfx, b, "Motion", rows[4].bottom + 24.0);
        let rows = self.card(rt, b, y, &[60.0]);
        self.switch_row(rt, gfx, b, cfg, 3, rows[0]);
    }

    unsafe fn page_glow(&mut self, rt: &ID2D1RenderTarget, gfx: &Gfx, b: &ID2D1SolidColorBrush, cfg: &Config, y: f32) {
        let rows = self.card(rt, b, y, &[96.0, 52.0, 64.0]);
        let r = rows[0];
        let label = D2D_RECT_F { bottom: r.top + 48.0, ..r };
        self.row_label(rt, gfx, b, label, "Light around the screen, in the cover's colors", "", CW - 40.0);
        self.seg_edge.target = cfg.edge_glow as f32;
        let v = self.seg_edge.value;
        let seg = rect(r.left + 18.0, r.top + 48.0, CW - 36.0, 32.0);
        self.segmented(rt, gfx, b, seg, &["Off", "All around", "From the notch", "New songs only"], v, Hit::Edge);
        self.row_label(rt, gfx, b, rows[1], "Strength", "", 160.0);
        self.slider(rt, gfx, b, cfg, Sl::Edge, rows[1]);
        self.switch_row(rt, gfx, b, cfg, 10, rows[2]);
        let Some(small) = self.font(|f| &f.small) else { return };
        let what = match cfg.edge_glow {
            1 => "Moves with the bass, voices and highs of the music, all around the screen.",
            2 => "Moves with the bass, voices and highs of the music, brightest at the notch.",
            3 => "Runs once around the screen when a song starts, then disappears.",
            _ => "Pick a style to see it.",
        };
        let app = match (cfg.app_glow, cfg.only_my_apps) {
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
        let mut y = rows[2].bottom + 10.0;
        for s in [what, app, listens, rest].into_iter().filter(|s| !s.is_empty()) {
            text(rt, gfx, b, &small, s, rect(CX + 2.0, y, CW - 4.0, 18.0), SUB, 1.0, LEAD);
            y += 20.0;
        }
    }

    unsafe fn page_position(
        &mut self,
        rt: &ID2D1RenderTarget,
        gfx: &Gfx,
        b: &ID2D1SolidColorBrush,
        cfg: &Config,
        y: f32,
    ) {
        let y = self.heading(rt, gfx, b, "Placement", y);
        let rows = self.card(rt, b, y, &[60.0, 52.0, 52.0, 52.0]);
        self.row_label(rt, gfx, b, rows[0], "Alignment", "You can also drag the notch anywhere", 230.0);
        self.seg.target = cfg.anchor as f32;
        let v = self.seg.value;
        let r0 = rows[0];
        self.segmented(
            rt,
            gfx,
            b,
            rect(r0.right - 18.0 - 236.0, r0.top + 14.0, 236.0, 32.0),
            &["Left", "Center", "Right"],
            v,
            Hit::Seg,
        );
        let x_label = if cfg.anchor == 1 { "Horizontal offset" } else { "Distance from edge" };
        self.row_label(rt, gfx, b, rows[1], x_label, "", 160.0);
        self.slider(rt, gfx, b, cfg, Sl::X, rows[1]);
        self.row_label(rt, gfx, b, rows[2], "Distance from top", "", 160.0);
        self.slider(rt, gfx, b, cfg, Sl::Y, rows[2]);

        // display picker
        let row = rows[3];
        self.row_label(rt, gfx, b, row, "Display", "", 160.0);
        let cur = self.mons.iter().position(|m| m.name == pick_monitor(cfg).name).unwrap_or(0);
        let label = self
            .mons
            .get(cur)
            .map(|m| {
                let name = if m.primary { "Primary".to_string() } else { format!("Display {}", cur + 1) };
                format!("{name}  ·  {} × {}", m.width(), m.height())
            })
            .unwrap_or_else(|| "Display 1".into());
        let many = self.mons.len() > 1;
        let cy = (row.top + row.bottom) / 2.0;
        let nr = rect(row.right - 18.0 - 30.0, cy - 15.0, 30.0, 30.0);
        let pr = rect(nr.left - 220.0, cy - 15.0, 30.0, 30.0);
        if many {
            self.button(rt, gfx, b, Hit::MonPrev, pr, "‹", TEXT);
            self.button(rt, gfx, b, Hit::MonNext, nr, "›", TEXT);
        }
        if let Some(f) = self.font(|f| &f.body) {
            let lr = if many {
                D2D_RECT_F { left: pr.right, right: nr.left, ..row }
            } else {
                D2D_RECT_F { left: pr.left, right: nr.right, ..row }
            };
            text(rt, gfx, b, &f, &label, lr, SUB, 1.0, if many { DWRITE_TEXT_ALIGNMENT_CENTER } else { TRAIL });
        }

        let y = self.heading(rt, gfx, b, "Movement", rows[3].bottom + 24.0);
        let rows = self.card(rt, b, y, &[64.0, 64.0]);
        self.switch_row(rt, gfx, b, cfg, 4, rows[0]);
        self.row_label(rt, gfx, b, rows[1], "Reset position", "Move the notch back to the top center", 300.0);
        let r1 = rows[1];
        self.button(rt, gfx, b, Hit::Snap, rect(r1.right - 18.0 - 96.0, r1.top + 16.0, 96.0, 32.0), "Reset", TEXT);
    }

    unsafe fn page_controls(
        &mut self,
        rt: &ID2D1RenderTarget,
        gfx: &Gfx,
        b: &ID2D1SolidColorBrush,
        cfg: &Config,
        y: f32,
    ) {
        let y = self.heading(rt, gfx, b, "Mouse", y);
        let rows = self.card(rt, b, y, &[64.0, 64.0]);
        self.switch_row(rt, gfx, b, cfg, 0, rows[0]);
        self.switch_row(rt, gfx, b, cfg, 5, rows[1]);
        let y = self.heading(rt, gfx, b, "Gestures and shortcuts", rows[1].bottom + 24.0);
        let rows = self.card(rt, b, y, &[44.0; 5]);
        let Some(body) = self.font(|f| &f.body) else { return };
        for (row, (what, how)) in rows.into_iter().zip(SHORTCUTS) {
            let how = if how.is_empty() { crate::hotkey::label() } else { how };
            self.row_label(rt, gfx, b, row, what, "", 220.0);
            text(
                rt,
                gfx,
                b,
                &body,
                how,
                D2D_RECT_F { left: row.left + 240.0, right: row.right - 18.0, ..row },
                SUB,
                1.0,
                TRAIL,
            );
        }
    }

    unsafe fn page_about(&mut self, rt: &ID2D1RenderTarget, gfx: &Gfx, b: &ID2D1SolidColorBrush, y: f32) {
        let (Some(title), Some(body)) = (self.font(|f| &f.brand), self.font(|f| &f.body)) else { return };
        let rows = self.card(rt, b, y, &[88.0]);
        let r = rows[0];
        let big = self.big_icon(rt, gfx);
        if let Some(big) = big {
            rt.DrawBitmap(
                &big,
                Some(&rect(r.left + 18.0, r.top + 16.0, 56.0, 56.0)),
                1.0,
                D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                None,
            );
        }
        text(rt, gfx, b, &title, "Music Notch", rect(r.left + 90.0, r.top + 22.0, 300.0, 22.0), TEXT, 1.0, LEAD);
        text(
            rt,
            gfx,
            b,
            &body,
            concat!("Version ", env!("CARGO_PKG_VERSION")),
            rect(r.left + 90.0, r.top + 46.0, 300.0, 20.0),
            SUB,
            1.0,
            LEAD,
        );
        // author credit: opens the project page
        let hot = self.ui.hover == Some(Hit::Credit);
        let cr = rect(r.right - 18.0 - 160.0, r.top, 160.0, r.bottom - r.top);
        text(rt, gfx, b, &body, AUTHOR_CREDIT, cr, if hot { ACCENT } else { SUB }, 1.0, TRAIL);
        self.ui.hits.push((
            Hit::Credit,
            D2D_RECT_F { left: cr.right - 80.0, top: r.top + 30.0, bottom: r.bottom - 30.0, ..cr },
        ));

        let y = self.heading(rt, gfx, b, "Project", r.bottom + 24.0);
        let rows = self.card(rt, b, y, &[64.0, 64.0]);
        let r = rows[0];
        self.row_label(rt, gfx, b, r, "Source code", "Open-source under the MIT License", 300.0);
        self.button(rt, gfx, b, Hit::Credit, rect(r.right - 18.0 - 110.0, r.top + 16.0, 110.0, 32.0), "GitHub", TEXT);
        let r = rows[1];
        self.row_label(rt, gfx, b, r, "Check for updates", "Opens the latest release in your browser", 300.0);
        self.button(rt, gfx, b, Hit::Updates, rect(r.right - 18.0 - 110.0, r.top + 16.0, 110.0, 32.0), "Check", TEXT);

        let y = self.heading(rt, gfx, b, "App", r.bottom + 24.0);
        let rows = self.card(rt, b, y, &[64.0, 64.0]);
        let r = rows[0];
        self.row_label(rt, gfx, b, r, "Welcome tour", "A quick look at how Music Notch works", 300.0);
        self.button(rt, gfx, b, Hit::Tour, rect(r.right - 18.0 - 110.0, r.top + 16.0, 110.0, 32.0), "Start tour", TEXT);
        let r = rows[1];
        self.row_label(rt, gfx, b, r, "Quit Music Notch", "Closes the notch and its tray icon", 300.0);
        self.button(rt, gfx, b, Hit::Quit, rect(r.right - 18.0 - 110.0, r.top + 16.0, 110.0, 32.0), "Quit", DANGER);
    }

    /// A larger copy of the app icon for the About page (not cached: rarely drawn).
    unsafe fn big_icon(&mut self, rt: &ID2D1RenderTarget, gfx: &Gfx) -> Option<ID2D1Bitmap> {
        let saved = self.icon.take();
        let bmp = self.app_icon(rt, gfx, (56.0 * self.ui.k).round() as i32);
        self.icon = saved;
        bmp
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
            Hit::Seg(i) => Action::Anchor(i),
            Hit::View(i) => Action::View(i),
            Hit::Timeline(i) => Action::Timeline(i),
            Hit::Accent(i) => Action::Accent(i),
            Hit::Edge(i) => Action::Edge(i),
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
        let step = match sl {
            Sl::X | Sl::Y => 4,
            _ => 1,
        };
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
