//! Shared Direct2D / DirectWrite / WIC plumbing plus small drawing helpers.

use std::mem::size_of;

use windows::{
    core::*,
    Win32::Foundation::*,
    Win32::Graphics::{
        Direct2D::{Common::*, *},
        DirectWrite::*,
        Dxgi::Common::*,
        Gdi::*,
        Imaging::*,
    },
    Win32::System::Com::*,
    Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI},
};
use windows_numerics::{Matrix3x2, Vector2};

use crate::config::Config;

pub struct Gfx {
    pub d2d: ID2D1Factory,
    pub dw: IDWriteFactory,
    pub wic: IWICImagingFactory,
    /// Lines with round ends.
    pub round: ID2D1StrokeStyle,
    family: HSTRING,
    /// The bundled fonts (song titles and times), when Windows could load them.
    brand: Option<IDWriteFontCollection1>,
}

/// Bundled fonts: Bricolage Grotesque for song names, JetBrains Mono for times.
/// Static Latin-only cuts made by `tools/make_fonts.py`; other scripts fall
/// back to Windows' own fonts.
const BRAND_FONTS: [&[u8]; 3] = [
    include_bytes!("../assets/fonts/BricolageGrotesque-Bold.ttf"),
    include_bytes!("../assets/fonts/BricolageGrotesque-Regular.ttf"),
    include_bytes!("../assets/fonts/JetBrainsMono-Regular.ttf"),
];

impl Gfx {
    pub fn new() -> Result<Self> {
        unsafe {
            let d2d: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let dw: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let wic: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
            let family = first_family(&dw, &[w!("Segoe UI Variable Text"), w!("Segoe UI")], "Segoe UI");
            let brand = load_brand(&dw);
            let ends = D2D1_STROKE_STYLE_PROPERTIES {
                startCap: D2D1_CAP_STYLE_ROUND,
                endCap: D2D1_CAP_STYLE_ROUND,
                lineJoin: D2D1_LINE_JOIN_ROUND,
                ..Default::default()
            };
            let round = d2d.CreateStrokeStyle(&ends, None)?;
            Ok(Self { d2d, dw, wic, round, family, brand })
        }
    }

    /// The app's own icon (resource 1) at `px` pixels, as a bitmap for `rt`.
    pub fn icon_bitmap(&self, rt: &ID2D1RenderTarget, px: i32) -> Option<ID2D1Bitmap> {
        use windows::Win32::System::LibraryLoader::GetModuleHandleW;
        use windows::Win32::UI::WindowsAndMessaging::{DestroyIcon, LoadImageW, HICON, IMAGE_ICON, LR_DEFAULTCOLOR};
        unsafe {
            let module = GetModuleHandleW(None).ok()?;
            let id = PCWSTR(std::ptr::without_provenance(1));
            let h = LoadImageW(Some(HINSTANCE(module.0)), id, IMAGE_ICON, px, px, LR_DEFAULTCOLOR).ok()?;
            let icon = HICON(h.0);
            let wic = self.wic.CreateBitmapFromHICON(icon);
            let _ = DestroyIcon(icon);
            self.to_d2d(rt, &wic.ok()?.cast().ok()?)
        }
    }

    fn to_d2d(&self, rt: &ID2D1RenderTarget, src: &IWICBitmapSource) -> Option<ID2D1Bitmap> {
        unsafe { rt.CreateBitmapFromWicBitmap(&self.premultiplied(src)?, None).ok() }
    }

    /// The same picture as premultiplied BGRA.
    fn premultiplied(&self, src: &IWICBitmapSource) -> Option<IWICFormatConverter> {
        unsafe {
            let conv = self.wic.CreateFormatConverter().ok()?;
            let to = &GUID_WICPixelFormat32bppPBGRA;
            conv.Initialize(src, to, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeCustom).ok()?;
            Some(conv)
        }
    }

    /// The system icon font (Segoe Fluent Icons on Windows 11, MDL2 on 10).
    pub fn icon_format(&self, size: f32) -> Result<IDWriteTextFormat> {
        let names = [w!("Segoe Fluent Icons"), w!("Segoe MDL2 Assets")];
        let family = first_family(&self.dw, &names, "Segoe MDL2 Assets");
        self.make_format(&family, None, DWRITE_FONT_WEIGHT_NORMAL, size, false)
    }

    pub fn format(&self, size: f32, bold: bool, trim: bool) -> Result<IDWriteTextFormat> {
        let weight = if bold { DWRITE_FONT_WEIGHT_SEMI_BOLD } else { DWRITE_FONT_WEIGHT_NORMAL };
        self.make_format(&self.family, None, weight, size, trim)
    }

    /// Song names: Bricolage Grotesque (bold or regular).
    pub fn title_format(&self, size: f32, bold: bool, trim: bool) -> Result<IDWriteTextFormat> {
        let weight = if bold { DWRITE_FONT_WEIGHT_BOLD } else { DWRITE_FONT_WEIGHT_NORMAL };
        match &self.brand {
            Some(c) => self.make_format(&HSTRING::from("Bricolage Grotesque"), Some(c), weight, size, trim),
            None => self.format(size, bold, trim),
        }
    }

    /// Times: JetBrains Mono.
    pub fn mono_format(&self, size: f32) -> Result<IDWriteTextFormat> {
        match &self.brand {
            Some(c) => {
                self.make_format(&HSTRING::from("JetBrains Mono"), Some(c), DWRITE_FONT_WEIGHT_NORMAL, size, false)
            }
            None => self.format(size, false, false),
        }
    }

    fn make_format(
        &self,
        family: &HSTRING,
        coll: Option<&IDWriteFontCollection1>,
        weight: DWRITE_FONT_WEIGHT,
        size: f32,
        trim: bool,
    ) -> Result<IDWriteTextFormat> {
        unsafe {
            let coll: Option<IDWriteFontCollection> = coll.and_then(|c| c.cast().ok());
            let f = self.dw.CreateTextFormat(
                family,
                coll.as_ref(),
                weight,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                size,
                w!("en-us"),
            )?;
            f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
            if trim {
                let sign = self.dw.CreateEllipsisTrimmingSign(&f)?;
                let t = DWRITE_TRIMMING {
                    granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                    delimiter: 0,
                    delimiterCount: 0,
                };
                f.SetTrimming(&t, &sign)?;
            }
            Ok(f)
        }
    }

    /// Builds a text layout and returns it with its (width, height).
    pub fn layout(&self, text: &str, fmt: &IDWriteTextFormat, max_w: f32, max_h: f32) -> Option<Text> {
        unsafe {
            let w: Vec<u16> = text.encode_utf16().collect();
            let l = self.dw.CreateTextLayout(&w, fmt, max_w, max_h).ok()?;
            let mut m = DWRITE_TEXT_METRICS::default();
            l.GetMetrics(&mut m).ok()?;
            Some(Text { l, w: m.widthIncludingTrailingWhitespace, h: m.height })
        }
    }

    /// Decodes an image, center-crops it to a square and scales it to `px`.
    /// Returns premultiplied BGRA pixels.
    pub fn decode_square(&self, bytes: &[u8], px: u32) -> Option<(Vec<u8>, u32)> {
        unsafe {
            // Cover art comes from other apps and web pages, so only Windows'
            // own decoders for common formats ever see it. Not codecs other
            // software installed, nor rarer formats (HEIF, RAW, TIFF...).
            let format = image_format(bytes)?;
            let stream = self.wic.CreateStream().ok()?;
            stream.InitializeFromMemory(bytes).ok()?;
            let dec = self.wic.CreateDecoder(&format, &GUID_VendorMicrosoftBuiltIn).ok()?;
            dec.Initialize(&stream, WICDecodeMetadataCacheOnDemand).ok()?;
            let frame = dec.GetFrame(0).ok()?;
            let (mut w, mut h) = (0u32, 0u32);
            frame.GetSize(&mut w, &mut h).ok()?;
            // Cover art is untrusted: refuse absurd dimensions (decompression bombs).
            if w > 10_000 || h > 10_000 || (w as u64) * (h as u64) > 40_000_000 {
                return None;
            }
            let side = w.min(h);
            if side == 0 {
                return None;
            }
            let clip = self.wic.CreateBitmapClipper().ok()?;
            let rc = WICRect {
                X: ((w - side) / 2) as i32,
                Y: ((h - side) / 2) as i32,
                Width: side as i32,
                Height: side as i32,
            };
            clip.Initialize(&frame, &rc).ok()?;
            let px = px.clamp(16, side.max(16));
            let sc = self.wic.CreateBitmapScaler().ok()?;
            sc.Initialize(&clip, px, px, WICBitmapInterpolationModeHighQualityCubic).ok()?;
            let mut buf = vec![0u8; (px * px * 4) as usize];
            self.premultiplied(&sc.cast().ok()?)?.CopyPixels(std::ptr::null(), px * 4, &mut buf).ok()?;
            Some((buf, px))
        }
    }

    #[cfg(feature = "dev")]
    /// Writes premultiplied BGRA pixels to a PNG file (used for screenshots).
    pub fn save_png(&self, w: u32, h: u32, stride: u32, pixels: &[u8], path: &str) -> Result<()> {
        unsafe {
            let bmp = self.wic.CreateBitmapFromMemory(w, h, &GUID_WICPixelFormat32bppPBGRA, stride, pixels)?;
            self.save_source(&bmp.cast()?, w, h, path)
        }
    }

    #[cfg(feature = "dev")]
    pub fn save_source(&self, src: &IWICBitmapSource, w: u32, h: u32, path: &str) -> Result<()> {
        unsafe {
            let stream = self.wic.CreateStream()?;
            stream.InitializeFromFilename(&HSTRING::from(path), GENERIC_WRITE.0)?;
            let enc = self.wic.CreateEncoder(&GUID_ContainerFormatPng, std::ptr::null())?;
            enc.Initialize(&stream, WICBitmapEncoderNoCache)?;
            let mut frame = None;
            enc.CreateNewFrame(&mut frame, std::ptr::null_mut())?;
            let frame = frame.ok_or_else(|| Error::from(E_FAIL))?;
            frame.Initialize(None)?;
            frame.SetSize(w, h)?;
            let mut fmt = GUID_WICPixelFormat32bppBGRA;
            frame.SetPixelFormat(&mut fmt)?;
            frame.WriteSource(src, std::ptr::null())?;
            frame.Commit()?;
            enc.Commit()
        }
    }
}

/// The container format of an image, if it is one we decode.
fn image_format(b: &[u8]) -> Option<GUID> {
    Some(match b {
        [0xFF, 0xD8, 0xFF, ..] => GUID_ContainerFormatJpeg,
        [0x89, b'P', b'N', b'G', ..] => GUID_ContainerFormatPng,
        [b'G', b'I', b'F', b'8', ..] => GUID_ContainerFormatGif,
        [b'B', b'M', ..] => GUID_ContainerFormatBmp,
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => GUID_ContainerFormatWebp,
        _ => return None,
    })
}

/// Loads the bundled fonts into a private collection (nothing is installed).
fn load_brand(dw: &IDWriteFactory) -> Option<IDWriteFontCollection1> {
    unsafe {
        let f5: IDWriteFactory5 = dw.cast().ok()?;
        let loader = f5.CreateInMemoryFontFileLoader().ok()?;
        f5.RegisterFontFileLoader(&loader).ok()?;
        let builder = f5.CreateFontSetBuilder().ok()?;
        for data in BRAND_FONTS {
            let file =
                loader.CreateInMemoryFontFileReference(&f5, data.as_ptr() as *const _, data.len() as u32, None).ok()?;
            builder.AddFontFile(&file).ok()?;
        }
        let set = builder.CreateFontSet().ok()?;
        f5.CreateFontCollectionFromFontSet(&set).ok()
    }
}

/// The first installed font family from `names`, or `other`.
fn first_family(dw: &IDWriteFactory, names: &[PCWSTR], other: &str) -> HSTRING {
    let find = || unsafe {
        let mut coll = None;
        dw.GetSystemFontCollection(&mut coll, false).ok()?;
        let c = coll?;
        names.iter().find_map(|name| {
            let (mut idx, mut exists) = (0u32, BOOL(0));
            (c.FindFamilyName(*name, &mut idx, &mut exists).is_ok() && exists.as_bool())
                .then(|| HSTRING::from_wide(name.as_wide()))
        })
    };
    find().unwrap_or_else(|| HSTRING::from(other))
}

pub struct Text {
    pub l: IDWriteTextLayout,
    pub w: f32,
    pub h: f32,
}

/// What a window is drawn with: where to, the factories, the one brush and the
/// window's fonts.
pub struct Pen<'a, F> {
    pub rt: &'a ID2D1RenderTarget,
    pub gfx: &'a Gfx,
    pub b: &'a ID2D1SolidColorBrush,
    pub f: &'a F,
}

impl<F> Clone for Pen<'_, F> {
    fn clone(&self) -> Self {
        *self
    }
}
impl<F> Copy for Pen<'_, F> {}

impl<F> Pen<'_, F> {
    /// The color for what is drawn next.
    pub fn color(&self, c: D2D1_COLOR_F) {
        unsafe { self.b.SetColor(&c) };
    }

    pub fn fill(&self, r: D2D_RECT_F, radius: f32, c: D2D1_COLOR_F) {
        self.color(c);
        self.bar(r, radius);
    }

    /// Like `fill`, in the color set last.
    pub fn bar(&self, r: D2D_RECT_F, radius: f32) {
        unsafe { self.rt.FillRoundedRectangle(&rr(r, radius), self.b) };
    }

    /// Square corners.
    pub fn block(&self, r: D2D_RECT_F, c: D2D1_COLOR_F) {
        self.color(c);
        unsafe { self.rt.FillRectangle(&r, self.b) };
    }

    pub fn outline(&self, r: D2D_RECT_F, radius: f32, width: f32, c: D2D1_COLOR_F) {
        self.color(c);
        unsafe { self.rt.DrawRoundedRectangle(&rr(r, radius), self.b, width, None) };
    }

    pub fn disc(&self, c: Vector2, radius: f32, color: D2D1_COLOR_F) {
        self.color(color);
        unsafe { self.rt.FillEllipse(&circle(c, radius), self.b) };
    }

    pub fn ring(&self, c: Vector2, radius: f32, width: f32, color: D2D1_COLOR_F) {
        self.color(color);
        unsafe { self.rt.DrawEllipse(&circle(c, radius), self.b, width, None) };
    }

    /// Fills a shape in the color set last.
    pub fn solid(&self, g: Option<ID2D1PathGeometry>) {
        if let Some(g) = g {
            unsafe { self.rt.FillGeometry(&g, self.b, None) };
        }
    }

    /// Draws along a shape, with round ends, in the color set last.
    pub fn stroke(&self, g: Option<ID2D1PathGeometry>, width: f32) {
        if let Some(g) = g {
            unsafe { self.rt.DrawGeometry(&g, self.b, width, &self.gfx.round) };
        }
    }

    pub fn write(&self, t: &Text, x: f32, y: f32, c: D2D1_COLOR_F) {
        self.color(c);
        unsafe { self.rt.DrawTextLayout(v2(x, y), &t.l, self.b, D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT) };
    }

    /// A line with round ends, in the color set last.
    pub fn line(&self, a: Vector2, b: Vector2, width: f32) {
        unsafe { self.rt.DrawLine(a, b, self.b, width, &self.gfx.round) };
    }

    pub fn transform(&self, m: &Matrix3x2) {
        unsafe { self.rt.SetTransform(m) };
    }

    pub fn image(&self, bmp: &ID2D1Bitmap, r: D2D_RECT_F, a: f32) {
        unsafe { self.rt.DrawBitmap(bmp, Some(&r), a, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, None) };
    }
}

fn circle(c: Vector2, r: f32) -> D2D1_ELLIPSE {
    D2D1_ELLIPSE { point: c, radiusX: r, radiusY: r }
}

// ------------------------------------------------------------------ geometry helpers

pub fn v2(x: f32, y: f32) -> Vector2 {
    Vector2 { X: x, Y: y }
}

pub fn rect(x: f32, y: f32, w: f32, h: f32) -> D2D_RECT_F {
    D2D_RECT_F { left: x, top: y, right: x + w, bottom: y + h }
}

pub fn rr(r: D2D_RECT_F, radius: f32) -> D2D1_ROUNDED_RECT {
    D2D1_ROUNDED_RECT { rect: r, radiusX: radius, radiusY: radius }
}

pub fn contains(r: &D2D_RECT_F, x: f32, y: f32) -> bool {
    x >= r.left && x <= r.right && y >= r.top && y <= r.bottom
}

/// `0xRRGGBB` + alpha → D2D color.
pub fn hex(c: u32, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: ((c >> 16) & 255) as f32 / 255.0,
        g: ((c >> 8) & 255) as f32 / 255.0,
        b: (c & 255) as f32 / 255.0,
        a,
    }
}

pub fn rgb(c: [f32; 3], a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F { r: c[0], g: c[1], b: c[2], a }
}

pub fn scale(k: f32) -> Matrix3x2 {
    Matrix3x2 { M11: k, M12: 0.0, M21: 0.0, M22: k, M31: 0.0, M32: 0.0 }
}

pub fn identity() -> Matrix3x2 {
    scale(1.0)
}

/// Premultiplied BGRA.
const PIXELS: D2D1_PIXEL_FORMAT =
    D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED };

pub fn rt_props(software: bool) -> D2D1_RENDER_TARGET_PROPERTIES {
    D2D1_RENDER_TARGET_PROPERTIES {
        r#type: if software { D2D1_RENDER_TARGET_TYPE_SOFTWARE } else { D2D1_RENDER_TARGET_TYPE_DEFAULT },
        pixelFormat: PIXELS,
        dpiX: 96.0,
        dpiY: 96.0,
        usage: D2D1_RENDER_TARGET_USAGE_NONE,
        minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
    }
}

/// Premultiplied BGRA pixels as a bitmap.
pub fn bitmap_of(rt: &ID2D1RenderTarget, px: &[u8], w: u32, h: u32) -> Option<ID2D1Bitmap> {
    if px.len() < w as usize * h as usize * 4 {
        return None;
    }
    unsafe {
        let props = D2D1_BITMAP_PROPERTIES { pixelFormat: PIXELS, dpiX: 96.0, dpiY: 96.0 };
        rt.CreateBitmap(D2D_SIZE_U { width: w, height: h }, Some(px.as_ptr() as *const _), w * 4, &props).ok()
    }
}

/// Draws a bitmap clipped to a rounded rectangle (via a bitmap brush - no layers).
pub fn draw_bitmap_rounded(rt: &ID2D1RenderTarget, bmp: &ID2D1Bitmap, r: D2D_RECT_F, radius: f32, opacity: f32) {
    if opacity <= 0.002 {
        return;
    }
    unsafe {
        let size = bmp.GetPixelSize();
        let Ok(brush) = rt.CreateBitmapBrush(bmp, None, None) else { return };
        let sx = (r.right - r.left) / size.width.max(1) as f32;
        let sy = (r.bottom - r.top) / size.height.max(1) as f32;
        brush.SetTransform(&Matrix3x2 { M11: sx, M12: 0.0, M21: 0.0, M22: sy, M31: r.left, M32: r.top });
        brush.SetOpacity(opacity);
        brush.SetInterpolationMode(D2D1_BITMAP_INTERPOLATION_MODE_LINEAR);
        rt.FillRoundedRectangle(&rr(r, radius), &brush);
    }
}

/// A closed shape of straight lines, moved by `at`.
pub fn polygon(f: &ID2D1Factory, at: Vector2, points: &[(f32, f32)]) -> Option<ID2D1PathGeometry> {
    let p = |i: usize| v2(at.X + points[i].0, at.Y + points[i].1);
    unsafe {
        let g = f.CreatePathGeometry().ok()?;
        let s = g.Open().ok()?;
        s.BeginFigure(p(0), D2D1_FIGURE_BEGIN_FILLED);
        (1..points.len()).for_each(|i| s.AddLine(p(i)));
        s.EndFigure(D2D1_FIGURE_END_CLOSED);
        s.Close().ok()?;
        Some(g)
    }
}

/// Three vivid colors from the cover, for the multicolor waveform.
pub fn palette(px: &[u8], n: u32) -> [[f32; 3]; 3] {
    let mut buckets = [[0f32; 5]; 12];
    let step = (n / 24).max(1) as usize;
    let n = n as usize;
    for y in (0..n).step_by(step) {
        for x in (0..n).step_by(step) {
            let i = (y * n + x) * 4;
            let (b, g, r) = (px[i] as f32 / 255.0, px[i + 1] as f32 / 255.0, px[i + 2] as f32 / 255.0);
            let (h, s, v) = rgb_hsv(r, g, b);
            if v < 0.2 {
                continue;
            }
            let bk = &mut buckets[((h * 12.0) as usize).min(11)];
            bk[0] += s * v;
            bk[1] += r;
            bk[2] += g;
            bk[3] += b;
            bk[4] += 1.0;
        }
    }
    let mut order: Vec<&[f32; 5]> = buckets.iter().filter(|b| b[4] > 0.0 && b[0] > 0.3).collect();
    order.sort_by(|a, b| b[0].total_cmp(&a[0]));
    let vivid = |b: &[f32; 5]| {
        let (h, s, v) = rgb_hsv(b[1] / b[4], b[2] / b[4], b[3] / b[4]);
        (h, (s * 1.15 + 0.12).min(1.0), v.max(0.88))
    };
    let Some(first) = order.first() else { return [DEFAULT_ACCENT; 3] };
    let (h0, s0, v0) = vivid(first);
    let mut out = [hsv_rgb(h0, s0, v0); 3];
    for (i, slot) in out.iter_mut().enumerate().skip(1) {
        *slot = match order.get(i) {
            Some(b) => {
                let (h, s, v) = vivid(b);
                hsv_rgb(h, s, v)
            }
            // Not enough distinct colors: derive neighbours of the main hue.
            None => {
                let shift = if i == 1 { 0.07 } else { -0.07 };
                hsv_rgb((h0 + shift).rem_euclid(1.0), s0, v0)
            }
        };
    }
    out
}

pub const DEFAULT_ACCENT: [f32; 3] = [0.92, 0.92, 0.94];

fn rgb_hsv(r: f32, g: f32, b: f32) -> (f32, f32, f32) {
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let d = max - min;
    let h = if d == 0.0 {
        0.0
    } else if max == r {
        ((g - b) / d).rem_euclid(6.0) / 6.0
    } else if max == g {
        ((b - r) / d + 2.0) / 6.0
    } else {
        ((r - g) / d + 4.0) / 6.0
    };
    (h, if max == 0.0 { 0.0 } else { d / max }, max)
}

fn hsv_rgb(h: f32, s: f32, v: f32) -> [f32; 3] {
    let i = (h * 6.0).floor();
    let f = h * 6.0 - i;
    let (p, q, t) = (v * (1.0 - s), v * (1.0 - f * s), v * (1.0 - (1.0 - f) * s));
    match i as i32 % 6 {
        0 => [v, t, p],
        1 => [q, v, p],
        2 => [p, v, t],
        3 => [p, q, v],
        4 => [t, p, v],
        _ => [v, p, q],
    }
}

// ------------------------------------------------------------------ monitors

#[derive(Clone, Default)]
pub struct Mon {
    pub name: String,
    pub rect: RECT,
    pub work: RECT,
    pub primary: bool,
    pub dpi: u32,
}

impl Mon {
    pub fn width(&self) -> i32 {
        self.rect.right - self.rect.left
    }
    pub fn height(&self) -> i32 {
        self.rect.bottom - self.rect.top
    }
}

pub fn mon_info(h: HMONITOR) -> Option<Mon> {
    unsafe {
        let mut mi = MONITORINFOEXW::default();
        mi.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        if !GetMonitorInfoW(h, &mut mi as *mut _ as *mut MONITORINFO).as_bool() {
            return None;
        }
        let (mut dx, mut dy) = (96u32, 96u32);
        let _ = GetDpiForMonitor(h, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
        let end = mi.szDevice.iter().position(|&c| c == 0).unwrap_or(mi.szDevice.len());
        Some(Mon {
            name: String::from_utf16_lossy(&mi.szDevice[..end]),
            rect: mi.monitorInfo.rcMonitor,
            work: mi.monitorInfo.rcWork,
            primary: mi.monitorInfo.dwFlags & 1 != 0,
            dpi: dx,
        })
    }
}

pub fn monitors() -> Vec<Mon> {
    unsafe extern "system" fn cb(h: HMONITOR, _: HDC, _: *mut RECT, lp: LPARAM) -> BOOL {
        let v = unsafe { &mut *(lp.0 as *mut Vec<Mon>) };
        if let Some(m) = mon_info(h) {
            v.push(m);
        }
        BOOL(1)
    }
    let mut v: Vec<Mon> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(cb), LPARAM(&mut v as *mut _ as isize));
    }
    // Stable order: left to right.
    v.sort_by_key(|m| (m.rect.left, m.rect.top));
    v
}

pub fn pick_monitor(cfg: &Config) -> Mon {
    let all = monitors();
    all.iter()
        .find(|m| m.name == cfg.monitor)
        .or_else(|| all.iter().find(|m| m.primary))
        .or(all.first())
        .cloned()
        .unwrap_or(Mon {
            name: String::new(),
            rect: RECT { left: 0, top: 0, right: 1920, bottom: 1080 },
            work: RECT { left: 0, top: 0, right: 1920, bottom: 1040 },
            primary: true,
            dpi: 96,
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_only_common_formats() {
        assert_eq!(image_format(b"\xFF\xD8\xFF\xE0rest"), Some(GUID_ContainerFormatJpeg));
        assert_eq!(image_format(b"\x89PNG\r\n"), Some(GUID_ContainerFormatPng));
        assert_eq!(image_format(b"RIFF1234WEBPVP8 "), Some(GUID_ContainerFormatWebp));
        assert_eq!(image_format(b"\0\0\0\x18ftypheic"), None); // HEIF
        assert_eq!(image_format(b"II*\0"), None); // TIFF and most RAW
        assert_eq!(image_format(b""), None);
    }

    /// Windows must know the bundled fonts by the names the app asks for;
    /// otherwise it quietly draws with another font.
    #[test]
    fn finds_the_bundled_fonts() {
        unsafe {
            let dw: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED).unwrap();
            let fonts = load_brand(&dw).expect("the bundled fonts load");
            for name in ["Bricolage Grotesque", "JetBrains Mono"] {
                let (mut idx, mut exists) = (0u32, BOOL(0));
                fonts.FindFamilyName(&HSTRING::from(name), &mut idx, &mut exists).unwrap();
                assert!(exists.as_bool(), "{name} is missing");
            }
        }
    }

    /// 8 × 8 test images (small art is scaled to 16, not to the size asked for).
    const PNG: &str = "89504e470d0a1a0a0000000d49484452000000080000000808020000004b6d29dc00000009704859730000000100000001004f25c4d60000004549444154789c9d8e410a80400c0367c087edd3d69fe9cbb2b48808e2c539a429211081806935b7df686284c4d2761598d4f340bd1a6f7e04014e679d2161b0d7cee3b3b10035c0181b3c582ec40000000049454e44ae426082";
    const JPG: &str = "ffd8ffe000104a46494600010200000100010000fffe000f4c61766336332e312e31303200ffdb0043000814141714171b1b1b1b1b1b201e20212121202020202121212424242a2a2a2424242121242428282a2a2e2f2e2b2b2a2b2f2f3232323c3c3939464648565667ffc4006a0001000000000000000000000000000000050101010000000000000000000000000000020310000202020105010000000000000000000201110400210312b28334132211000102030607010000000000000000000111120203000413142122328151429105353134ffc00011080008000803011200021200031200ffda000c03010002110311003f0034572d5aa887f2682bfc1e8a0d89338994a5a5d53a285895af5abf8bb4b0fe8bac2745e629ba176b5ee6bd35b77229e74bc17db671aa088c56997679897a93047020cda26894a40692124a152418612731538bdff7afffd9";

    fn unhex(s: &str) -> Vec<u8> {
        (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
    }

    fn crc32(b: &[u8]) -> u32 {
        let mut c = !0u32;
        for &x in b {
            c ^= x as u32;
            for _ in 0..8 {
                c = (c >> 1) ^ (0xEDB8_8320 & (c & 1).wrapping_neg());
            }
        }
        !c
    }

    /// Broken and hostile cover art: never a crash, never a giant decode.
    #[test]
    fn survives_bad_cover_art() {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        let g = Gfx::new().unwrap();
        for img in [unhex(PNG), unhex(JPG)] {
            assert_eq!(g.decode_square(&img, 64).map(|(p, n)| (p.len(), n)), Some((16 * 16 * 4, 16)));
            for n in 0..img.len() {
                let _ = g.decode_square(&img[..n], 64);
            }
            for i in 0..img.len() {
                for flip in [0x01, 0x80, 0xff] {
                    let mut bad = img.clone();
                    bad[i] ^= flip;
                    let _ = g.decode_square(&bad, 64);
                }
            }
        }
        // A valid header claiming 60000 × 60000 pixels (a decompression bomb).
        let mut bomb = unhex(PNG);
        bomb[16..24].copy_from_slice(&[0, 0, 0xEA, 0x60, 0, 0, 0xEA, 0x60]);
        let crc = crc32(&bomb[12..29]);
        bomb[29..33].copy_from_slice(&crc.to_be_bytes());
        assert!(g.decode_square(&bomb, 64).is_none());
    }
}
