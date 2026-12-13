//! What the settings window and the tour have in common: a dark captioned
//! window drawn with Direct2D in logical pixels, with hover and press tracking
//! for the things drawn on it, plus a few drawing helpers both use.

// Drawing helpers take a render target, brush, fonts and geometry.
#![allow(clippy::too_many_arguments)]

use windows::{
    core::*,
    Win32::Foundation::*,
    Win32::Graphics::{Direct2D::Common::*, Direct2D::*, DirectWrite::*, Dwm::*, Gdi::InvalidateRect},
    Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow},
    Win32::UI::Input::KeyboardAndMouse::{TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT},
    Win32::UI::WindowsAndMessaging::*,
};

use crate::{anim::lerp, config::Config, gfx::*};

pub const LEAD: DWRITE_TEXT_ALIGNMENT = DWRITE_TEXT_ALIGNMENT_LEADING;
pub const TRAIL: DWRITE_TEXT_ALIGNMENT = DWRITE_TEXT_ALIGNMENT_TRAILING;
pub const CENTER: DWRITE_TEXT_ALIGNMENT = DWRITE_TEXT_ALIGNMENT_CENTER;

pub struct Panel<H> {
    pub hwnd: HWND,
    rt: Option<ID2D1HwndRenderTarget>,
    brush: Option<ID2D1SolidColorBrush>,
    /// Physical pixels per logical pixel.
    pub k: f32,
    /// What was drawn where on the last frame, for hit testing.
    pub hits: Vec<(H, D2D_RECT_F)>,
    pub hover: Option<H>,
    pub pressed: Option<H>,
    tracking: bool,
}

impl<H: Copy + PartialEq> Panel<H> {
    pub fn new(hwnd: HWND, k: f32) -> Self {
        Self { hwnd, rt: None, brush: None, k, hits: Vec::new(), hover: None, pressed: None, tracking: false }
    }

    /// Creates a hidden window of `w` × `h` logical pixels, centered on the
    /// notch's screen. `caption` is the title bar color (0xBBGGRR).
    pub fn create(
        cfg: &Config,
        hinst: HINSTANCE,
        class: PCWSTR,
        title: PCWSTR,
        style: WINDOW_STYLE,
        caption: u32,
        w: f32,
        h: f32,
    ) -> Option<Self> {
        unsafe {
            let mon = pick_monitor(cfg);
            let k = mon.dpi as f32 / 96.0;
            let mut rc = RECT { left: 0, top: 0, right: (w * k) as i32, bottom: (h * k) as i32 };
            let _ = AdjustWindowRectExForDpi(&mut rc, style, false, WINDOW_EX_STYLE(0), mon.dpi);
            let (ww, wh) = (rc.right - rc.left, rc.bottom - rc.top);
            let wa = mon.work;
            let x = wa.left + ((wa.right - wa.left) - ww) / 2;
            let y = wa.top + ((wa.bottom - wa.top) - wh) / 2;
            let hwnd = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                class,
                title,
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
            let caption = COLORREF(caption);
            let _ = DwmSetWindowAttribute(hwnd, DWMWA_CAPTION_COLOR, &caption as *const _ as *const _, 4);
            Some(Self::new(hwnd, GetDpiForWindow(hwnd) as f32 / 96.0))
        }
    }

    pub fn show(&self) {
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_SHOW);
            let _ = SetForegroundWindow(self.hwnd);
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

    pub fn invalidate(&self) {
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

    /// Moved to a screen with another scale: take the size Windows suggests.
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
        self.resize();
    }

    /// The window's render target and brush, made if needed, with drawing
    /// begun and scaled to logical pixels. `true` = a new target, so bitmaps
    /// made for the old one must be made again. Finish with [`Panel::end`].
    pub fn begin(&mut self, gfx: &Gfx) -> Option<(ID2D1RenderTarget, ID2D1SolidColorBrush, bool)> {
        unsafe {
            let fresh = self.rt.is_none();
            if fresh {
                let mut rc = RECT::default();
                let _ = GetClientRect(self.hwnd, &mut rc);
                let hp = D2D1_HWND_RENDER_TARGET_PROPERTIES {
                    hwnd: self.hwnd,
                    pixelSize: D2D_SIZE_U { width: rc.right as u32, height: rc.bottom as u32 },
                    presentOptions: D2D1_PRESENT_OPTIONS_NONE,
                };
                self.rt = gfx.d2d.CreateHwndRenderTarget(&rt_props(true), &hp).ok();
                self.brush = None;
            }
            let rt: ID2D1RenderTarget = self.rt.as_ref()?.cast().ok()?;
            if self.brush.is_none() {
                self.brush = rt.CreateSolidColorBrush(&hex(0, 1.0), None).ok();
            }
            let b = self.brush.clone()?;
            rt.BeginDraw();
            rt.SetTransform(&scale(self.k));
            Some((rt, b, fresh))
        }
    }

    pub fn end(&mut self, rt: &ID2D1RenderTarget) {
        if unsafe { rt.EndDraw(None, None) }.is_err() {
            self.rt = None; // device lost: start over next paint
        }
    }

    pub fn logical(&self, x: i32, y: i32) -> (f32, f32) {
        (x as f32 / self.k, y as f32 / self.k)
    }

    /// The topmost thing drawn at a logical point.
    pub fn hit(&self, x: f32, y: f32) -> Option<H> {
        self.hits.iter().rev().find(|(_, r)| contains(r, x, y)).map(|(h, _)| *h)
    }

    /// Mouse moved: asks for a leave message and updates the hover.
    pub fn mouse_move(&mut self, x: f32, y: f32) {
        self.track();
        let h = self.hit(x, y);
        if h != self.hover {
            self.hover = h;
            self.invalidate();
        }
    }

    /// Asks Windows to say when the mouse leaves.
    pub fn track(&mut self) {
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
    }

    pub fn mouse_leave(&mut self, clear_hover: bool) {
        self.tracking = false;
        if clear_hover {
            self.hover = None;
            self.invalidate();
        }
    }

    /// Button released: what was clicked, if it was also what was pressed.
    pub fn click(&mut self, x: f32, y: f32) -> Option<H> {
        let h = self.hit(x, y);
        let p = self.pressed.take();
        self.invalidate();
        h.filter(|_| h == p)
    }
}

/// Draws text in `r`, vertically centered.
pub unsafe fn text(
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

/// An on/off switch, `v` of the way to on: an outlined track with a grey
/// knob when off, filled with the accent and a white knob when on.
pub unsafe fn switch(
    rt: &ID2D1RenderTarget,
    b: &ID2D1SolidColorBrush,
    sw: D2D_RECT_F,
    v: f32,
    alpha: f32,
    track: u32,
    accent: u32,
    knob: f32,
) {
    let t = v.clamp(0.0, 1.0);
    b.SetColor(&hex(mix(track, accent, t), alpha));
    rt.FillRoundedRectangle(&rr(sw, 10.0), b);
    if t < 0.999 {
        b.SetColor(&hex(0x9a8e7e, alpha * (1.0 - t)));
        rt.DrawRoundedRectangle(&rr(inset(sw, 0.5), 9.5), b, 1.0, None);
    }
    let kx = lerp(sw.left + 10.0, sw.right - 10.0, v);
    b.SetColor(&hex(mix(0xd4cab8, 0xffffff, t), alpha));
    let cy = (sw.top + sw.bottom) / 2.0;
    rt.FillEllipse(&D2D1_ELLIPSE { point: v2(kx, cy), radiusX: knob, radiusY: knob }, b);
}

/// `r` shrunk by `d` on every side.
pub fn inset(r: D2D_RECT_F, d: f32) -> D2D_RECT_F {
    D2D_RECT_F { left: r.left + d, top: r.top + d, right: r.right - d, bottom: r.bottom - d }
}

/// Blends two 0xRRGGBB colors.
pub fn mix(a: u32, b: u32, t: f32) -> u32 {
    let ch = |s: u32| {
        let x = ((a >> s) & 255) as f32;
        let y = ((b >> s) & 255) as f32;
        (lerp(x, y, t).round() as u32) << s
    };
    ch(16) | ch(8) | ch(0)
}

/// Draws `w` × `h` logical pixels at scale `k` into a PNG (screenshots).
#[cfg(feature = "dev")]
pub fn render_png(
    gfx: &Gfx,
    k: f32,
    w: f32,
    h: f32,
    path: &str,
    draw: impl FnOnce(&ID2D1RenderTarget, &ID2D1SolidColorBrush),
) -> Result<()> {
    use windows::Win32::Graphics::Imaging::*;
    unsafe {
        let (w, h) = ((w * k) as u32, (h * k) as u32);
        let bmp = gfx.wic.CreateBitmap(w, h, &GUID_WICPixelFormat32bppPBGRA, WICBitmapCacheOnLoad)?;
        let rt = gfx.d2d.CreateWicBitmapRenderTarget(&bmp, &rt_props(true))?;
        let b = rt.CreateSolidColorBrush(&hex(0, 1.0), None)?;
        rt.BeginDraw();
        rt.SetTransform(&scale(k));
        draw(&rt, &b);
        rt.EndDraw(None, None)?;
        gfx.save_source(&bmp.cast()?, w, h, path)
    }
}
