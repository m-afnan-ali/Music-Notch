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
        Dwm::*,
        Gdi::InvalidateRect,
        Imaging::*,
    },
    Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow},
    Win32::UI::Input::KeyboardAndMouse::{TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT},
    Win32::UI::WindowsAndMessaging::*,
};

use crate::{
    anim::{lerp, Spring},
    config::Config,
    gfx::*,
};

pub const CLASS: PCWSTR = w!("MusicNotchSettings");
pub const W: f32 = 780.0;
pub const H: f32 = 560.0;
const T_ANIM: usize = 1;

const SIDE_W: f32 = 212.0;
const CX: f32 = SIDE_W + 32.0;
const CW: f32 = W - CX - 32.0;

const BG: u32 = 0x111113;
const SIDE: u32 = 0x18181b;
const CARD: u32 = 0x1a1a1e;
const CARD_HOT: u32 = 0x202025;
const LINE: u32 = 0x26262c;
const TEXT: u32 = 0xededf0;
const SUB: u32 = 0x8f8f99;
const ACCENT: u32 = 0xff6a55;
const DANGER: u32 = 0xff7a72;
const AUTHOR_CREDIT: &str = "by USRNME";
pub const AUTHOR_URL: &str = "https://github.com/m-afnan-ali/Music-Notch";

#[derive(Clone, Copy, PartialEq)]
pub enum Sl {
    X,
    Y,
    Scale,
    Opacity,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Hit {
    Nav(usize),
    Seg(i32),
    View(i32),
    Timeline(i32),
    Slider(Sl),
    Toggle(usize),
    Snap,
    MonPrev,
    MonNext,
    Quit,
    Credit,
    Tour,
}

pub enum Action {
    None,
    Slider(Sl, i32, bool),
    Anchor(i32),
    View(i32),
    Timeline(i32),
    Toggle(usize),
    Snap,
    Monitor(i32),
    Quit,
    OpenAuthor,
    Tour,
}

/// Switch labels and descriptions, by the index `toggle_value` and `main` use.
const TOGGLES: [(&str, &str); 9] = [
    ("Expand on hover", "When off, hovering shows compact controls instead"),
    ("Hide when nothing is playing", "The notch disappears until media starts"),
    ("Album colors", "Tint the equalizer and progress bar from the artwork"),
    ("Animated equalizer", "Turn off to use the least CPU"),
    ("Lock position", "Prevents dragging the notch by accident"),
    ("Scroll for volume", "Scroll over the notch to change the player's volume"),
    ("Hide during games and full screen", "Stays out of the way of full-screen apps"),
    ("Peek on track change", "Briefly shows the title of the new song"),
    ("Start with Windows", "Opens Music Notch when you sign in"),
];

/// Sidebar pages: name and Segoe Fluent / MDL2 icon glyph.
const PAGES: [(&str, &str); 5] = [
    ("General", "\u{E713}"),
    ("Appearance", "\u{E790}"),
    ("Position", "\u{E7F4}"),
    ("Controls", "\u{E962}"),
    ("About", "\u{E946}"),
];

const SHORTCUTS: [(&str, &str); 5] = [
    ("Open the player", "Click the album art"),
    ("Mute or unmute", "Middle-click, or click the visualizer"),
    ("Switch between players", "Scroll sideways"),
    ("Skip tracks", "Swipe sideways while locked"),
    ("Show or hide the notch", "Ctrl + Alt + N"),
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
    pub hwnd: HWND,
    rt: Option<ID2D1HwndRenderTarget>,
    brush: Option<ID2D1SolidColorBrush>,
    fonts: Option<Fonts>,
    /// The app icon, made for one render target (keyed by its pointer).
    icon: Option<(usize, ID2D1Bitmap)>,
    k: f32,
    hits: Vec<(Hit, D2D_RECT_F)>,
    tracks: [D2D_RECT_F; 4],
    hover: Option<Hit>,
    pressed: Option<Hit>,
    active: Option<Sl>,
    page: usize,
    nav: Spring,
    seg: Spring,
    seg_view: Spring,
    seg_tl: Spring,
    tog: [Spring; 9],
    timer: bool,
    last: Instant,
    tracking: bool,
    pub startup: bool,
    pub mons: Vec<Mon>,
}

pub fn toggle_value(cfg: &Config, startup: bool, i: usize) -> bool {
    match i {
        0 => cfg.expand_on_hover,
        1 => cfg.hide_when_idle,
        2 => cfg.album_tint,
        3 => cfg.animate_bars,
        4 => cfg.locked,
        5 => cfg.scroll_volume,
        6 => cfg.hide_fullscreen,
        7 => cfg.peek_on_change,
        _ => startup,
    }
}

impl SettingsWin {
    fn blank(hwnd: HWND, cfg: &Config, k: f32) -> Self {
        let startup = crate::config::autostart::enabled();
        let mut tog = [Spring::new(0.0, 260.0); 9];
        for (i, t) in tog.iter_mut().enumerate() {
            let v = if toggle_value(cfg, startup, i) { 1.0 } else { 0.0 };
            t.reset(v, v);
        }
        Self {
            hwnd,
            rt: None,
            brush: None,
            fonts: None,
            icon: None,
            k,
            hits: Vec::new(),
            tracks: [D2D_RECT_F::default(); 4],
            hover: None,
            pressed: None,
            active: None,
            page: 0,
            nav: Spring::new(0.0, 320.0),
            seg: Spring::new(cfg.anchor as f32, 260.0),
            seg_view: Spring::new(cfg.idle_view as f32, 260.0),
            seg_tl: Spring::new(if cfg.wave_timeline { 0.0 } else { 1.0 }, 260.0),
            tog,
            timer: false,
            last: Instant::now(),
            tracking: false,
            startup,
            mons: monitors(),
        }
    }

    pub fn open(cfg: &Config, hinst: HINSTANCE) -> Option<Self> {
        unsafe {
            let mon = pick_monitor(cfg);
            let k = mon.dpi as f32 / 96.0;
            let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;
            let mut rc = RECT { left: 0, top: 0, right: (W * k) as i32, bottom: (H * k) as i32 };
            let _ = AdjustWindowRectExForDpi(&mut rc, style, false, WINDOW_EX_STYLE(0), mon.dpi);
            let (ww, wh) = (rc.right - rc.left, rc.bottom - rc.top);
            let wa = mon.work;
            let x = wa.left + ((wa.right - wa.left) - ww) / 2;
            let y = wa.top + ((wa.bottom - wa.top) - wh) / 2;
            let hwnd = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                CLASS,
                w!("Music Notch Settings"),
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
            let caption = COLORREF(0x1b1818); // BGR of the sidebar color
            let _ = DwmSetWindowAttribute(hwnd, DWMWA_CAPTION_COLOR, &caption as *const _ as *const _, 4);
            let s = Self::blank(hwnd, cfg, GetDpiForWindow(hwnd) as f32 / 96.0);
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = SetForegroundWindow(hwnd);
            Some(s)
        }
    }

    /// Offscreen instance used for README screenshots.
    pub fn headless(cfg: &Config) -> Self {
        Self::blank(HWND::default(), cfg, 2.0)
    }

    /// Shows a page right away (screenshot mode).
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

    pub fn invalidate(&self) {
        if !self.hwnd.is_invalid() {
            unsafe {
                let _ = InvalidateRect(Some(self.hwnd), None, false);
            }
        }
    }

    pub fn focus(&self) {
        unsafe {
            if IsIconic(self.hwnd).as_bool() {
                let _ = ShowWindow(self.hwnd, SW_RESTORE);
            }
            let _ = SetForegroundWindow(self.hwnd);
        }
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
        self.icon = None;
        self.resize();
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

    fn ensure_fonts(&mut self, gfx: &Gfx) {
        if self.fonts.is_none() {
            let f = || -> Result<Fonts> {
                Ok(Fonts {
                    title: gfx.format(26.0, true, false)?,
                    brand: gfx.format(14.5, true, false)?,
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
                self.icon = None;
            }
            let Some(rt) = self.rt.clone() else { return };
            if self.brush.is_none() {
                self.brush = rt.CreateSolidColorBrush(&hex(0, 1.0), None).ok();
            }
            let Some(b) = self.brush.clone() else { return };
            rt.BeginDraw();
            rt.SetTransform(&scale(self.k));
            self.draw(&rt, &b, gfx, cfg);
            if rt.EndDraw(None, None).is_err() {
                self.rt = None;
            }
        }
        if self.animating() && !self.timer {
            unsafe {
                SetTimer(Some(self.hwnd), T_ANIM, 16, None);
            }
            self.timer = true;
            self.last = Instant::now();
        }
    }

    /// Renders the window into a PNG (screenshot mode).
    pub fn save_png(&mut self, gfx: &Gfx, cfg: &Config, path: &str) -> Result<()> {
        unsafe {
            let (w, h) = ((W * self.k) as u32, (H * self.k) as u32);
            let bmp = gfx.wic.CreateBitmap(w, h, &GUID_WICPixelFormat32bppPBGRA, WICBitmapCacheOnLoad)?;
            let rt = gfx.d2d.CreateWicBitmapRenderTarget(&bmp, &rt_props(true))?;
            let b = rt.CreateSolidColorBrush(&hex(0, 1.0), None)?;
            self.icon = None;
            rt.BeginDraw();
            rt.SetTransform(&scale(self.k));
            self.draw(&rt, &b, gfx, cfg);
            rt.EndDraw(None, None)?;
            self.icon = None;
            gfx.save_source(&bmp.cast()?, w, h, path)
        }
    }

    fn animating(&self) -> bool {
        !self.nav.settled()
            || !self.seg.settled()
            || !self.seg_view.settled()
            || !self.seg_tl.settled()
            || self.tog.iter().any(|t| !t.settled())
    }

    pub fn tick(&mut self) {
        let now = Instant::now();
        let dt = (now - self.last).as_secs_f32().min(0.05);
        self.last = now;
        self.nav.step(dt);
        self.seg.step(dt);
        self.seg_view.step(dt);
        self.seg_tl.step(dt);
        for t in &mut self.tog {
            t.step(dt);
        }
        if !self.animating() {
            unsafe {
                let _ = KillTimer(Some(self.hwnd), T_ANIM);
            }
            self.timer = false;
        }
        self.invalidate();
    }

    // ---------------------------------------------------------------- drawing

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
            rt.DrawTextLayout(v2(r.left, r.top), &t.l, b, D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT);
        }
    }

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
            self.text(rt, gfx, b, &f, title, rect(CX + 2.0, y, CW, 20.0), TEXT, 1.0, DWRITE_TEXT_ALIGNMENT_LEADING);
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
            self.text(rt, gfx, b, &body, label, rect(x, row.top, width, row.bottom - row.top), TEXT, 1.0, LEAD);
        } else {
            let cy = (row.top + row.bottom) / 2.0;
            self.text(rt, gfx, b, &body, label, rect(x, cy - 20.0, width, 20.0), TEXT, 1.0, LEAD);
            self.text(rt, gfx, b, &small, desc, rect(x, cy + 1.0, width, 18.0), SUB, 1.0, LEAD);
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
        if self.hover == Some(Hit::Toggle(i)) {
            b.SetColor(&hex(CARD_HOT, 1.0));
            let hr = D2D_RECT_F {
                left: row.left + 1.0,
                top: row.top + 1.0,
                right: row.right - 1.0,
                bottom: row.bottom - 1.0,
            };
            rt.FillRoundedRectangle(&rr(hr, 7.0), b);
        }
        self.row_label(rt, gfx, b, row, name, desc, CW - 150.0);
        let on = toggle_value(cfg, self.startup, i);
        self.tog[i].target = if on { 1.0 } else { 0.0 };
        let t = self.tog[i].value.clamp(0.0, 1.0);
        let cy = (row.top + row.bottom) / 2.0;
        let sw = rect(row.right - 18.0 - 40.0, cy - 10.0, 40.0, 20.0);
        if let Some(small) = self.font(|f| &f.body) {
            let label = if on { "On" } else { "Off" };
            self.text(rt, gfx, b, &small, label, rect(sw.left - 52.0, cy - 10.0, 42.0, 20.0), SUB, 1.0, TRAIL);
        }
        let hot = self.hover == Some(Hit::Toggle(i));
        // off: outlined track with a grey knob; on: filled accent with a white knob
        b.SetColor(&hex(mix(if hot { 0x2a2a30 } else { 0x222227 }, ACCENT, t), 1.0));
        rt.FillRoundedRectangle(&rr(sw, 10.0), b);
        if t < 0.999 {
            b.SetColor(&hex(0x8a8a94, 1.0 - t));
            let inset =
                D2D_RECT_F { left: sw.left + 0.5, top: sw.top + 0.5, right: sw.right - 0.5, bottom: sw.bottom - 0.5 };
            rt.DrawRoundedRectangle(&rr(inset, 9.5), b, 1.0, None);
        }
        let kr = if hot { 6.0 } else { 5.5 } + t * 0.5;
        let kx = lerp(sw.left + 10.0, sw.right - 10.0, self.tog[i].value);
        b.SetColor(&hex(mix(0xc8c8d0, 0xffffff, t), 1.0));
        rt.FillEllipse(&D2D1_ELLIPSE { point: v2(kx, cy), radiusX: kr, radiusY: kr }, b);
        self.hits.push((Hit::Toggle(i), row));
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
        let hov = self.hover == Some(hit);
        let down = hov && self.pressed == Some(hit);
        b.SetColor(&hex(
            if down {
                0x2e2e35
            } else if hov {
                0x2a2a30
            } else {
                0x242429
            },
            1.0,
        ));
        rt.FillRoundedRectangle(&rr(r, 6.0), b);
        b.SetColor(&hex(0x313138, 1.0));
        let inset = D2D_RECT_F { left: r.left + 0.5, top: r.top + 0.5, right: r.right - 0.5, bottom: r.bottom - 0.5 };
        rt.DrawRoundedRectangle(&rr(inset, 6.0), b, 1.0, None);
        if let Some(f) = self.font(|f| &f.body) {
            self.text(rt, gfx, b, &f, label, r, color, 1.0, DWRITE_TEXT_ALIGNMENT_CENTER);
        }
        self.hits.push((hit, r));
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
        b.SetColor(&hex(0x141417, 1.0));
        rt.FillRoundedRectangle(&rr(seg, 7.0), b);
        b.SetColor(&hex(LINE, 1.0));
        let inset =
            D2D_RECT_F { left: seg.left + 0.5, top: seg.top + 0.5, right: seg.right - 0.5, bottom: seg.bottom - 0.5 };
        rt.DrawRoundedRectangle(&rr(inset, 7.0), b, 1.0, None);
        let n = options.len() as f32;
        let sw = (w - 6.0) / n;
        let sel = rect(seg.left + 3.0 + value * sw, seg.top + 3.0, sw, h - 6.0);
        b.SetColor(&hex(0x313138, 1.0));
        rt.FillRoundedRectangle(&rr(sel, 5.0), b);
        for (i, name) in options.iter().enumerate() {
            let r = rect(seg.left + 3.0 + i as f32 * sw, seg.top, sw, h);
            let on = (1.0 - (value - i as f32).abs()).clamp(0.0, 1.0);
            let hot = self.hover == Some(hit(i as i32));
            let c = mix(if hot { 0xc4c4cc } else { SUB }, TEXT, on);
            self.text(rt, gfx, b, &font, name, r, c, 1.0, DWRITE_TEXT_ALIGNMENT_CENTER);
            self.hits.push((hit(i as i32), r));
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
            self.text(rt, gfx, b, &f, &format!("{v}{unit}"), vr, SUB, 1.0, TRAIL);
        }
        let tr = D2D_RECT_F {
            left: row.right - 18.0 - 64.0 - 16.0 - 200.0,
            top: cy - 2.0,
            right: row.right - 18.0 - 64.0 - 16.0,
            bottom: cy + 2.0,
        };
        let frac = if hi > lo { (v - lo) as f32 / (hi - lo) as f32 } else { 0.0 }.clamp(0.0, 1.0);
        let kx = lerp(tr.left, tr.right, frac);
        b.SetColor(&hex(0x34343b, 1.0));
        rt.FillRoundedRectangle(&rr(tr, 2.0), b);
        b.SetColor(&hex(ACCENT, 1.0));
        rt.FillRoundedRectangle(&rr(D2D_RECT_F { right: kx, ..tr }, 2.0), b);
        let big = self.hover == Some(Hit::Slider(sl)) || self.active == Some(sl);
        // Windows-style thumb: a ring with an accent center
        b.SetColor(&hex(0x2a2a30, 1.0));
        rt.FillEllipse(&D2D1_ELLIPSE { point: v2(kx, cy), radiusX: 10.0, radiusY: 10.0 }, b);
        b.SetColor(&hex(0x3a3a42, 1.0));
        rt.DrawEllipse(&D2D1_ELLIPSE { point: v2(kx, cy), radiusX: 9.5, radiusY: 9.5 }, b, 1.0, None);
        let kr = if big { 6.5 } else { 5.0 };
        b.SetColor(&hex(ACCENT, 1.0));
        rt.FillEllipse(&D2D1_ELLIPSE { point: v2(kx, cy), radiusX: kr, radiusY: kr }, b);
        self.tracks[sl as usize] = tr;
        self.hits.push((
            Hit::Slider(sl),
            D2D_RECT_F { left: tr.left - 12.0, top: row.top, right: tr.right + 12.0, bottom: row.bottom },
        ));
    }

    unsafe fn draw(&mut self, rt: &ID2D1RenderTarget, b: &ID2D1SolidColorBrush, gfx: &Gfx, cfg: &Config) {
        self.ensure_fonts(gfx);
        let Some(f) = &self.fonts else { return };
        let (f_title, f_brand, f_body, f_icons) = (f.title.clone(), f.brand.clone(), f.body.clone(), f.icons.clone());
        self.hits.clear();
        rt.Clear(Some(&hex(BG, 1.0)));

        // ---------------- sidebar
        b.SetColor(&hex(SIDE, 1.0));
        rt.FillRectangle(&rect(0.0, 0.0, SIDE_W, H), b);
        if let Some(icon) = self.app_icon(rt, gfx, (28.0 * self.k).round() as i32) {
            rt.DrawBitmap(&icon, Some(&rect(22.0, 22.0, 28.0, 28.0)), 1.0, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, None);
        }
        self.text(rt, gfx, b, &f_brand, "Music Notch", rect(60.0, 22.0, SIDE_W - 70.0, 28.0), TEXT, 1.0, LEAD);

        let nav_y = |i: f32| 78.0 + i * 40.0;
        self.nav.target = self.page as f32;
        let sel_y = nav_y(self.nav.value);
        b.SetColor(&hex(0x24242a, 1.0));
        rt.FillRoundedRectangle(&rr(rect(12.0, sel_y, SIDE_W - 24.0, 36.0), 6.0), b);
        for (i, (name, glyph)) in PAGES.iter().enumerate() {
            let r = rect(12.0, nav_y(i as f32), SIDE_W - 24.0, 36.0);
            let hot = self.hover == Some(Hit::Nav(i));
            if hot && i != self.page {
                b.SetColor(&hex(0x1f1f24, 1.0));
                rt.FillRoundedRectangle(&rr(r, 6.0), b);
            }
            let on = i == self.page;
            let c = if on || hot { TEXT } else { 0xb4b4bd };
            self.text(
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
            self.text(rt, gfx, b, &f_body, name, rect(r.left + 46.0, r.top, 130.0, 36.0), c, 1.0, LEAD);
            self.hits.push((Hit::Nav(i), r));
        }
        // the accent marker slides between items
        let stretch = 1.0 - ((self.nav.value - self.nav.value.round()).abs() * 2.0).min(1.0);
        let mh = 16.0 * (0.6 + 0.4 * stretch);
        b.SetColor(&hex(ACCENT, 1.0));
        rt.FillRoundedRectangle(&rr(rect(12.0, sel_y + 18.0 - mh / 2.0, 3.0, mh), 1.5), b);

        // ---------------- page
        let (title, _) = PAGES[self.page];
        self.text(rt, gfx, b, &f_title, title, rect(CX, 22.0, CW, 40.0), TEXT, 1.0, LEAD);
        let y0 = 84.0;
        match self.page {
            0 => self.page_general(rt, gfx, b, cfg, y0),
            1 => self.page_appearance(rt, gfx, b, cfg, y0),
            2 => self.page_position(rt, gfx, b, cfg, y0),
            3 => self.page_controls(rt, gfx, b, cfg, y0),
            _ => self.page_about(rt, gfx, b, y0),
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
        let rows = self.card(rt, b, y, &[64.0, 64.0, 64.0]);
        for (row, i) in rows.into_iter().zip([1, 6, 7]) {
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
        let rows = self.card(rt, b, y, &[52.0, 52.0, 52.0, 52.0]);
        self.row_label(rt, gfx, b, rows[0], "Size", "", 160.0);
        self.slider(rt, gfx, b, cfg, Sl::Scale, rows[0]);
        self.row_label(rt, gfx, b, rows[1], "Opacity", "", 160.0);
        self.slider(rt, gfx, b, cfg, Sl::Opacity, rows[1]);
        self.row_label(rt, gfx, b, rows[2], "When collapsed, show", "", 220.0);
        self.seg_view.target = cfg.idle_view as f32;
        let v = self.seg_view.value;
        let seg = |row: D2D_RECT_F| rect(row.right - 18.0 - 236.0, row.top + 10.0, 236.0, 32.0);
        self.segmented(rt, gfx, b, seg(rows[2]), &["Song name", "Visualizer"], v, Hit::View);
        self.row_label(rt, gfx, b, rows[3], "Timeline style", "", 220.0);
        self.seg_tl.target = if cfg.wave_timeline { 0.0 } else { 1.0 };
        let v = self.seg_tl.value;
        self.segmented(rt, gfx, b, seg(rows[3]), &["Waveform", "Classic"], v, Hit::Timeline);

        let y = self.heading(rt, gfx, b, "Color and motion", rows[3].bottom + 24.0);
        let rows = self.card(rt, b, y, &[64.0, 64.0]);
        self.switch_row(rt, gfx, b, cfg, 2, rows[0]);
        self.switch_row(rt, gfx, b, cfg, 3, rows[1]);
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
            self.text(rt, gfx, b, &f, &label, lr, SUB, 1.0, if many { DWRITE_TEXT_ALIGNMENT_CENTER } else { TRAIL });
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
            self.row_label(rt, gfx, b, row, what, "", 220.0);
            self.text(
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
        self.text(rt, gfx, b, &title, "Music Notch", rect(r.left + 90.0, r.top + 22.0, 300.0, 22.0), TEXT, 1.0, LEAD);
        self.text(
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
        let hot = self.hover == Some(Hit::Credit);
        let cr = rect(r.right - 18.0 - 160.0, r.top, 160.0, r.bottom - r.top);
        self.text(rt, gfx, b, &body, AUTHOR_CREDIT, cr, if hot { ACCENT } else { SUB }, 1.0, TRAIL);
        self.hits.push((
            Hit::Credit,
            D2D_RECT_F { left: cr.right - 80.0, top: r.top + 30.0, bottom: r.bottom - 30.0, ..cr },
        ));

        let y = self.heading(rt, gfx, b, "Project", r.bottom + 24.0);
        let rows = self.card(rt, b, y, &[64.0]);
        let r = rows[0];
        self.row_label(rt, gfx, b, r, "Source code and releases", "Open-source under the MIT License", 300.0);
        self.button(rt, gfx, b, Hit::Credit, rect(r.right - 18.0 - 110.0, r.top + 16.0, 110.0, 32.0), "GitHub", TEXT);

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
        let bmp = self.app_icon(rt, gfx, (56.0 * self.k).round() as i32);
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
        }
    }

    fn hit(&self, x: f32, y: f32) -> Option<Hit> {
        self.hits.iter().rev().find(|(_, r)| contains(r, x, y)).map(|(h, _)| *h)
    }

    fn logical(&self, x: i32, y: i32) -> (f32, f32) {
        (x as f32 / self.k, y as f32 / self.k)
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
        let (lx, ly) = self.logical(x, y);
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
        if let Some(sl) = self.active {
            return Action::Slider(sl, self.value_at(cfg, sl, lx), false);
        }
        let h = self.hit(lx, ly);
        if h != self.hover {
            self.hover = h;
            self.invalidate();
        }
        Action::None
    }

    pub fn on_leave(&mut self) {
        self.tracking = false;
        if self.active.is_none() {
            self.hover = None;
            self.invalidate();
        }
    }

    pub fn on_down(&mut self, x: i32, y: i32, cfg: &Config) -> Action {
        let (lx, ly) = self.logical(x, y);
        let h = self.hit(lx, ly);
        self.pressed = h;
        self.invalidate();
        if let Some(Hit::Slider(sl)) = h {
            self.active = Some(sl);
            return Action::Slider(sl, self.value_at(cfg, sl, lx), false);
        }
        Action::None
    }

    pub fn on_up(&mut self, x: i32, y: i32, cfg: &Config) -> Action {
        let (lx, ly) = self.logical(x, y);
        if let Some(sl) = self.active.take() {
            self.pressed = None;
            self.invalidate();
            return Action::Slider(sl, self.value_at(cfg, sl, lx), true);
        }
        let h = self.hit(lx, ly);
        let p = self.pressed.take();
        self.invalidate();
        if h.is_none() || h != p {
            return Action::None;
        }
        match h.unwrap() {
            Hit::Nav(i) => {
                if i != self.page {
                    self.page = i;
                    self.hover = None;
                    self.active = None;
                    self.invalidate();
                }
                Action::None
            }
            Hit::Seg(i) => Action::Anchor(i),
            Hit::View(i) => Action::View(i),
            Hit::Timeline(i) => Action::Timeline(i),
            Hit::Toggle(i) => Action::Toggle(i),
            Hit::Snap => Action::Snap,
            Hit::MonPrev => Action::Monitor(-1),
            Hit::MonNext => Action::Monitor(1),
            Hit::Quit => Action::Quit,
            Hit::Credit => Action::OpenAuthor,
            Hit::Tour => Action::Tour,
            Hit::Slider(_) => Action::None,
        }
    }

    pub fn on_wheel(&mut self, delta: i32, cfg: &Config) -> Action {
        let Some(Hit::Slider(sl)) = self.hover else { return Action::None };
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
    }
}

const LEAD: DWRITE_TEXT_ALIGNMENT = DWRITE_TEXT_ALIGNMENT_LEADING;
const TRAIL: DWRITE_TEXT_ALIGNMENT = DWRITE_TEXT_ALIGNMENT_TRAILING;

fn mix(a: u32, b: u32, t: f32) -> u32 {
    let ch = |s: u32| {
        let x = ((a >> s) & 255) as f32;
        let y = ((b >> s) & 255) as f32;
        (lerp(x, y, t).round() as u32) << s
    };
    ch(16) | ch(8) | ch(0)
}
