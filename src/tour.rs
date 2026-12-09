//! The welcome tour: a few illustrated steps shown once after install, and
//! any time from the tray menu or Settings → About. Custom drawn like the
//! settings window, and fully destroyed when closed.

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
    Win32::UI::Input::KeyboardAndMouse::{
        TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_ESCAPE, VK_LEFT, VK_RETURN, VK_RIGHT,
    },
    Win32::UI::WindowsAndMessaging::*,
};

use crate::{
    anim::{clamp01, ease, lerp, Spring},
    config::Config,
    gfx::*,
};

pub const CLASS: PCWSTR = w!("MusicNotchTour");
pub const W: f32 = 640.0;
pub const H: f32 = 500.0;
const STEPS: usize = 5;

const BG: u32 = 0x111113;
const STAGE: u32 = 0x1e252c;
const LINE: u32 = 0x26262c;
const TEXT: u32 = 0xededf0;
const SUB: u32 = 0x9a9aa4;
const ACCENT: u32 = 0xff6a55;

// The real notch, rendered by `--snapshot` (2x scale, transparent).
const IMG_COLLAPSED: &[u8] = include_bytes!("../docs/notch-collapsed.png");
const IMG_EXPANDED: &[u8] = include_bytes!("../docs/notch-expanded.png");
const IMG_HOVER: &[u8] = include_bytes!("../docs/notch-drawer.png");

const COPY: [(&str, &str); STEPS] = [
    ("Welcome to Music Notch", "What's playing, right at the top of your screen."),
    (
        "Always know what's playing",
        "Play music or videos in any app, like Spotify or YouTube in your browser. The song shows up in the notch.",
    ),
    (
        "Hover for the full player",
        "Point at the notch to see the cover, the time and the controls. Drag the timeline to jump anywhere in the song.",
    ),
    ("Quick gestures", ""),
    ("Make it yours", "Settings are in the tray icon, or right-click the notch. You can replay this tour from there too."),
];

/// Glyph (Segoe Fluent / MDL2), gesture, what it does.
const GESTURES: [(&str, &str, &str); 4] = [
    ("\u{E767}", "Scroll", "Change the volume"),
    ("\u{E74F}", "Middle-click", "Mute or unmute"),
    ("\u{E8A7}", "Click the cover", "Open the player"),
    ("\u{E7C2}", "Drag", "Move the notch anywhere"),
];

pub enum TourAction {
    None,
    /// Finished, skipped or closed.
    Done,
    OpenSettings,
    ToggleStartup,
}

#[derive(Clone, Copy, PartialEq)]
enum Hit {
    Next,
    Back,
    Skip,
    Settings,
    Startup,
    Dot(usize),
}

struct Fonts {
    title: IDWriteTextFormat,
    body: IDWriteTextFormat,
    small: IDWriteTextFormat,
    button: IDWriteTextFormat,
    icons: IDWriteTextFormat,
    tray: IDWriteTextFormat,
}

struct Pics {
    key: usize,
    collapsed: Option<ID2D1Bitmap>,
    expanded: Option<ID2D1Bitmap>,
    hover: Option<ID2D1Bitmap>,
    icon: Option<ID2D1Bitmap>,
    icon_small: Option<ID2D1Bitmap>,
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
        }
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
            let t = Self::blank(hwnd, GetDpiForWindow(hwnd) as f32 / 96.0);
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = SetForegroundWindow(hwnd);
            Some(t)
        }
    }

    /// Offscreen instance used for screenshots.
    pub fn headless() -> Self {
        Self::blank(HWND::default(), 2.0)
    }

    pub fn show_step(&mut self, step: usize) {
        self.step = step.min(STEPS - 1);
        self.pos.reset(self.step as f32, self.step as f32);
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

    fn animating(&self) -> bool {
        !self.pos.settled() || !self.sw.settled()
    }

    pub fn paint(&mut self, gfx: &Gfx, cfg: &Config) {
        let _ = cfg;
        let now = Instant::now();
        let dt = (now - self.last).as_secs_f32().min(0.05);
        self.last = now;
        self.pos.step(dt);
        self.sw.step(dt);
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
                Ok(Fonts {
                    title: gfx.format(24.0, true, false)?,
                    body,
                    small: gfx.format(12.5, false, true)?,
                    button: gfx.format(14.0, true, false)?,
                    icons: gfx.icon_format(20.0)?,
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
            collapsed: gfx.png_bitmap(rt, IMG_COLLAPSED),
            expanded: gfx.png_bitmap(rt, IMG_EXPANDED),
            hover: gfx.png_bitmap(rt, IMG_HOVER),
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

    /// A notch render (2x bitmap) hanging from the top edge of `stage`.
    unsafe fn hang(&self, rt: &ID2D1RenderTarget, bmp: &Option<ID2D1Bitmap>, stage: D2D_RECT_F, dx: f32, a: f32) {
        let Some(bmp) = bmp else { return };
        let s = bmp.GetPixelSize();
        let (w, h) = (s.width as f32 / 2.0, s.height as f32 / 2.0);
        let x = (stage.left + stage.right - w) / 2.0 + dx;
        rt.DrawBitmap(bmp, Some(&rect(x, stage.top, w, h)), a, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, None);
    }

    unsafe fn draw(&mut self, rt: &ID2D1RenderTarget, b: &ID2D1SolidColorBrush, gfx: &Gfx) {
        self.ensure_fonts(gfx);
        self.ensure_pics(rt, gfx);
        let Some(f) = &self.fonts else { return };
        let (f_title, f_body, f_small, f_button, f_icons, f_tray) =
            (f.title.clone(), f.body.clone(), f.small.clone(), f.button.clone(), f.icons.clone(), f.tray.clone());
        self.hits.clear();
        rt.Clear(Some(&hex(BG, 1.0)));

        let stage = rect(32.0, 32.0, W - 64.0, 220.0);
        // the stage stays put; what's on it cross-fades and slides
        b.SetColor(&hex(STAGE, 1.0));
        rt.FillRoundedRectangle(&rr(stage, 12.0), b);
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
        rt.PopAxisAlignedClip();

        // title and text
        for (i, &(title, body)) in COPY.iter().enumerate() {
            let d = i as f32 - self.pos.value;
            let a = clamp01(1.0 - d.abs() * 1.8);
            if a <= 0.001 {
                continue;
            }
            let dx = d * 40.0;
            self.text(rt, gfx, b, &f_title, title, rect(40.0 + dx, 276.0, W - 80.0, 36.0), TEXT, a, CENTER);
            if !body.is_empty() {
                self.text(rt, gfx, b, &f_body, body, rect(84.0 + dx, 316.0, W - 168.0, 46.0), SUB, a, CENTER);
            }
            if i == 3 {
                self.draw_gestures(rt, gfx, b, &f_icons, &f_small, dx, a);
            }
            if i == 4 {
                self.draw_startup(rt, gfx, b, &f_small, dx, a);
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
            _ => "Next",
        };
        let nr = rect(W - 32.0 - 128.0, cy - 18.0, 128.0, 36.0);
        self.button(rt, gfx, b, &f_button, Hit::Next, nr, next, true);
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
            1 => self.hang(rt, &p.collapsed, stage, dx, a),
            2 => self.hang(rt, &p.expanded, stage, dx, a),
            3 => self.hang(rt, &p.hover, stage, dx, a),
            _ => {
                self.hang(rt, &p.collapsed, stage, dx, a);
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
        }
    }

    unsafe fn draw_gestures(
        &mut self,
        rt: &ID2D1RenderTarget,
        gfx: &Gfx,
        b: &ID2D1SolidColorBrush,
        f_icons: &IDWriteTextFormat,
        f_small: &IDWriteTextFormat,
        dx: f32,
        a: f32,
    ) {
        let Some(f_body) = self.fonts.as_ref().map(|f| f.button.clone()) else { return };
        let (cw, ch, gap) = (268.0, 44.0, 12.0);
        let x0 = (W - (cw * 2.0 + gap)) / 2.0 + dx;
        for (i, (glyph, what, does)) in GESTURES.iter().enumerate() {
            let r = rect(x0 + (i % 2) as f32 * (cw + gap), 312.0 + (i / 2) as f32 * (ch + 8.0), cw, ch);
            b.SetColor(&hex(0x1a1a1e, a));
            rt.FillRoundedRectangle(&rr(r, 8.0), b);
            self.text(rt, gfx, b, f_icons, glyph, rect(r.left + 12.0, r.top, 28.0, ch), ACCENT, a, CENTER);
            self.text(rt, gfx, b, &f_body, what, rect(r.left + 52.0, r.top + 5.0, cw - 60.0, 18.0), TEXT, a, LEAD);
            self.text(rt, gfx, b, f_small, does, rect(r.left + 52.0, r.top + 23.0, cw - 60.0, 18.0), SUB, a, LEAD);
        }
    }

    unsafe fn draw_startup(
        &mut self,
        rt: &ID2D1RenderTarget,
        gfx: &Gfx,
        b: &ID2D1SolidColorBrush,
        f_small: &IDWriteTextFormat,
        dx: f32,
        a: f32,
    ) {
        let Some(f_body) = self.fonts.as_ref().map(|f| f.button.clone()) else { return };
        let x0 = (W - (290.0 + 12.0 + 190.0)) / 2.0 + dx;
        let r = rect(x0, 370.0, 290.0, 40.0);
        let hot = self.hover == Some(Hit::Startup);
        b.SetColor(&hex(if hot { 0x202025 } else { 0x1a1a1e }, a));
        rt.FillRoundedRectangle(&rr(r, 8.0), b);
        self.text(rt, gfx, b, &f_body, "Start with Windows", rect(r.left + 16.0, r.top, 200.0, 40.0), TEXT, a, LEAD);
        let _ = f_small;
        self.sw.target = if self.startup { 1.0 } else { 0.0 };
        let t = clamp01(self.sw.value);
        let sw = rect(r.right - 16.0 - 40.0, r.top + 10.0, 40.0, 20.0);
        b.SetColor(&hex(mix(0x222227, ACCENT, t), a));
        rt.FillRoundedRectangle(&rr(sw, 10.0), b);
        if t < 0.999 {
            b.SetColor(&hex(0x8a8a94, a * (1.0 - t)));
            let i =
                D2D_RECT_F { left: sw.left + 0.5, top: sw.top + 0.5, right: sw.right - 0.5, bottom: sw.bottom - 0.5 };
            rt.DrawRoundedRectangle(&rr(i, 9.5), b, 1.0, None);
        }
        let kx = lerp(sw.left + 10.0, sw.right - 10.0, self.sw.value);
        b.SetColor(&hex(mix(0xc8c8d0, 0xffffff, t), a));
        rt.FillEllipse(&D2D1_ELLIPSE { point: v2(kx, sw.top + 10.0), radiusX: 6.0, radiusY: 6.0 }, b);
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
