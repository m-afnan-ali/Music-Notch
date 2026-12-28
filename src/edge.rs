//! The edge glow: light in the cover's colors around the screen the notch is on.
//!
//! Four click-through strips along the screen's edges. To stay cheap, the
//! picture on a strip only changes slowly (the colors drift, one strip per
//! frame), and the music only moves the strips' overall opacity, which Windows
//! applies without a new picture. Like the visualizer, it knows nothing but how
//! loud the PC is right now. Nothing here exists until the glow has something
//! to show, and all of it goes away again when the music stops.

use std::{ptr::null_mut, sync::atomic::Ordering, thread::JoinHandle, time::Instant};

use windows::{
    core::*, Win32::Foundation::*, Win32::Graphics::Gdi::*, Win32::System::LibraryLoader::GetModuleHandleW,
    Win32::UI::WindowsAndMessaging::*,
};

use crate::{
    anim::{clamp01, ease, lerp, reduced},
    audio::Meter,
    notch::FrameClock,
};

/// Posted by the glow's own frame clock.
pub const WM_APP_EDGE: u32 = WM_APP + 6;

pub const OFF: i32 = 0;
pub const AROUND: i32 = 1;
pub const NOTCH: i32 = 2;
pub const SONGS: i32 = 3;

/// How long a sample shows when the setting changes and nothing is playing.
const SAMPLE_SECS: f32 = 3.0;
/// The light of a new song: running around, staying, fading out.
const RUN_SECS: f32 = 1.1;
const STAY_SECS: f32 = 0.5;
const FADE_SECS: f32 = 1.2;
/// The cover often arrives a moment after the song. Its colors are worth
/// waiting for, but not for long.
const COVER_WAIT: f32 = 1.5;
/// How bright the glow stays when the music is quiet, of its full light.
const QUIET: f32 = 0.42;
/// One trip of the colors around the screen.
const DRIFT_SECS: f32 = 36.0;
/// One strip gets a new picture every this many frames.
const REST: usize = 3;

/// What the glow should be showing, from the app's state.
#[derive(Clone, PartialEq)]
pub struct Scene {
    pub style: i32,
    /// 10 to 100.
    pub strength: i32,
    pub monitor: RECT,
    /// Pixels per logical pixel.
    pub k: f32,
    /// The notch, in screen pixels.
    pub bar: RECT,
    pub playing: bool,
    /// Something full screen is in front, or the notch is hidden.
    pub away: bool,
    pub song: u64,
    /// The song's own cover isn't here yet.
    pub cover_due: bool,
    pub colors: [[f32; 3]; 3],
}

pub struct Edge {
    notch: HWND,
    scene: Option<Scene>,
    clock: Option<std::sync::Arc<FrameClock>>,
    strips: Vec<Strip>,
    stale: bool,
    /// Works out the light on the strips, so the notch doesn't have to wait.
    maps: Option<JoinHandle<Vec<Map>>>,
    meter: Meter,
    last: Instant,
    /// How far the glow has faded in, how loud it is, and the colors' way.
    shown: f32,
    level: f32,
    drift: f32,
    colors: [[f32; 3]; 3],
    next: usize,
    /// The song that last had its light, one waiting for its turn, and the
    /// light that is running now.
    seen: Option<u64>,
    waiting: Option<Instant>,
    run: Option<Instant>,
    /// Shows a sample until then.
    sample: Option<Instant>,
}

impl Edge {
    pub fn new(notch: HWND) -> Self {
        Self {
            notch,
            scene: None,
            clock: None,
            strips: Vec::new(),
            stale: true,
            maps: None,
            meter: Meter::new(),
            last: Instant::now(),
            shown: 0.0,
            level: 0.0,
            drift: 0.0,
            colors: [[1.0; 3]; 3],
            next: 0,
            seen: None,
            waiting: None,
            run: None,
            sample: None,
        }
    }

    /// Takes in what changed, and starts moving if there is something to show.
    pub fn sync(&mut self, s: Scene) {
        if self.scene.as_ref().is_some_and(|old| *old == s) && self.waiting.is_none() {
            return;
        }
        let place = |s: &Scene| (s.style, s.strength, s.monitor, s.bar.left + s.bar.right, s.bar.top);
        if self.scene.as_ref().is_some_and(|old| place(old) != place(&s) || old.k != s.k) {
            // The old picture stays until the new one is ready.
            self.stale = true;
            self.maps = None;
        }
        let now = Instant::now();
        if s.playing && self.seen != Some(s.song) {
            self.seen = Some(s.song);
            // A song that starts behind a full-screen app has had its moment.
            self.waiting = (s.style == SONGS && !s.away).then_some(now);
        }
        if s.away || s.style != SONGS {
            self.waiting = None;
        }
        if self.waiting.is_some_and(|at| !s.cover_due || secs(now, at) > COVER_WAIT) && self.run.is_none() {
            self.waiting = None;
            self.run = Some(now);
        }
        self.scene = Some(s);
        if self.wanted(now) {
            self.start(now);
        }
    }

    /// The setting was just changed: show it even if nothing is playing.
    pub fn sample(&mut self) {
        let now = Instant::now();
        match self.scene.as_ref().map(|s| s.style) {
            Some(SONGS) => self.run = Some(now),
            Some(AROUND | NOTCH) => self.sample = Some(now),
            _ => return,
        }
        self.start(now);
    }

    fn start(&mut self, now: Instant) {
        let clock = self.clock.get_or_insert_with(|| FrameClock::start(self.notch, WM_APP_EDGE));
        if self.shown == 0.0 {
            self.last = now;
            self.colors = self.scene.as_ref().map_or([[1.0; 3]; 3], |s| s.colors);
        }
        clock.set(if self.run.is_some() { 1 } else { 2 });
    }

    /// Whether the glow should be on right now.
    fn wanted(&self, now: Instant) -> bool {
        self.scene.as_ref().is_some_and(|s| {
            !s.away
                && match s.style {
                    AROUND | NOTCH => s.playing || self.sample.is_some_and(|at| secs(now, at) < SAMPLE_SECS),
                    SONGS => self.run.is_some(),
                    _ => false,
                }
        })
    }

    /// One frame, from the clock.
    pub fn frame(&mut self) {
        let Some(clock) = self.clock.clone() else { return };
        clock.pending.store(false, Ordering::Release);
        let Some(s) = self.scene.clone() else { return self.stop() };
        if s.away {
            return self.stop(); // at once: never over a game
        }
        let now = Instant::now();
        let mut fresh = false;
        if self.stale && s.style != OFF {
            let maps = self.maps.get_or_insert_with(|| {
                let f = Field::new(&s);
                std::thread::spawn(move || f.maps())
            });
            if maps.is_finished() {
                let maps = self.maps.take().and_then(|m| m.join().ok()).unwrap_or_default();
                if self.strips.is_empty() {
                    self.last = now;
                }
                self.strips = maps.into_iter().filter_map(|m| Strip::new(m, &s, self.notch)).collect();
                (self.stale, fresh) = (false, true);
                if self.run.is_some() {
                    self.run = Some(now); // the light starts once it can be seen
                }
            } else if self.strips.is_empty() {
                return;
            }
        }
        let dt = secs(now, self.last).min(0.1);
        self.last = now;

        let mut run = None;
        if let Some(at) = self.run {
            let t = secs(now, at);
            if t >= RUN_SECS + STAY_SECS + FADE_SECS || s.style != SONGS {
                self.run = None;
            } else {
                run = Some(t);
            }
        }
        if s.style == SONGS && run.is_none() && !self.stale {
            return self.stop(); // it has faded out by itself
        }
        let on = self.wanted(now);
        // A newer song is waiting: the old light makes room.
        let hurry = self.waiting.is_some() && self.run.is_some();
        let step = dt / if hurry { 0.2 } else { 0.6 };
        self.shown = clamp01(self.shown + if on && !hurry { step } else { -step });
        if hurry && self.shown <= 0.0 {
            self.run = None;
            self.sync(s);
            return;
        }
        if self.shown <= 0.0 {
            if !on {
                self.stop();
            }
            return;
        }

        // Colors change over about a second.
        let ka = 1.0 - (-dt * 4.0).exp();
        for (c, to) in self.colors.iter_mut().flatten().zip(s.colors.iter().flatten()) {
            *c += (to - *c) * ka;
        }
        let still = reduced();
        if !still {
            self.drift = (self.drift + dt / DRIFT_SECS).fract();
        }
        let opacity = if let Some(t) = run {
            1.0 - ease(clamp01((t - RUN_SECS - STAY_SECS) / FADE_SECS))
        } else if still {
            0.6
        } else {
            let to = if s.playing { self.meter.level().unwrap_or(0.5) } else { 0.6 };
            let k = if to > self.level { 14.0 } else { 5.0 };
            self.level += (to - self.level) * (1.0 - (-dt * k).exp());
            lerp(QUIET, 1.0, self.level)
        };
        let alpha = (opacity * ease(self.shown) * strength(&s) * 255.0).round() as u8;

        let ink = ink(&self.colors);
        let turn = (self.drift * INK as f32) as usize;
        // Only while the light runs does a whole new picture show every frame.
        let running = run.filter(|t| *t < RUN_SECS + 0.05 && !still);
        let env = run.map(|t| envelope(if still { RUN_SECS } else { t }, s.k, &s.monitor));
        // The drift is so slow that a strip needs a new picture only now and then.
        self.next = (self.next + 1) % (self.strips.len() * REST).max(1);
        for (i, strip) in self.strips.iter_mut().enumerate() {
            if self.stale {
                // Made for another style: only its opacity still follows.
            } else if fresh || running.is_some() || i * REST == self.next {
                strip.paint(&ink, turn, env.as_deref());
            }
            strip.show(self.notch, alpha);
        }
        clock.set(if running.is_some() { 1 } else { 2 });
    }

    fn stop(&mut self) {
        if let Some(c) = &self.clock {
            c.set(0);
        }
        self.strips.clear(); // windows and pictures
        self.maps = None;
        self.stale = true;
        self.shown = 0.0;
        self.level = 0.0;
        self.run = None;
        self.sample = None;
    }

    /// Back under the notch after the notch was raised to the top again.
    pub fn restack(&self) {
        for s in self.strips.iter().filter(|s| s.visible) {
            unsafe {
                let _ = SetWindowPos(s.hwnd, Some(self.notch), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
            }
        }
    }
}

impl Drop for Edge {
    fn drop(&mut self) {
        if let Some(c) = &self.clock {
            c.set(3);
        }
    }
}

fn secs(now: Instant, at: Instant) -> f32 {
    now.saturating_duration_since(at).as_secs_f32()
}

/// The opacity at full loudness.
fn strength(s: &Scene) -> f32 {
    lerp(0.3, 1.0, s.strength as f32 / 100.0)
}

// --------------------------------------------------------------- the picture

/// Colors along the way around the screen, blending into each other.
const INK: usize = 1024;

fn ink(c: &[[f32; 3]; 3]) -> Vec<[u32; 3]> {
    (0..INK)
        .map(|i| {
            let x = i as f32 / INK as f32 * 3.0;
            let (a, b, t) = (c[x as usize % 3], c[(x as usize + 1) % 3], ease(x.fract()));
            // Mixed by brightness, so the way between two colors isn't muddy.
            std::array::from_fn(|j| (lerp(a[j] * a[j], b[j] * b[j], t).sqrt() * 256.0).clamp(0.0, 256.0) as u32)
        })
        .collect()
}

/// How far the light of a new song has come at `t`, by the distance from the
/// notch (in steps of 4 pixels).
fn envelope(t: f32, k: f32, m: &RECT) -> Vec<u32> {
    let far = longest(m) as f32;
    let soft = 420.0 * k;
    let p = clamp01(t / RUN_SECS);
    let front = (1.0 - (1.0 - p).powf(2.4)) * (far + soft);
    let calm = clamp01((p - 0.7) / 0.3);
    (0..=longest(m) as usize / 4 + 1)
        .map(|i| {
            let d = front - i as f32 * 4.0;
            let lit = ease(clamp01(d / soft));
            let head = (-((d - soft * 0.7) / (soft * 0.6)).powi(2)).exp() * (1.0 - calm);
            (lit * (0.64 + 0.36 * head) * 256.0) as u32
        })
        .collect()
}

/// The longest way from the notch to the far side of the screen.
fn longest(m: &RECT) -> i32 {
    (m.right - m.left) * 2 + (m.bottom - m.top)
}

/// The light across an edge, `u` of the way in: 1 at the edge, 0 at the end.
fn falloff(u: f32) -> f32 {
    (1.0 - clamp01(u)).powi(3)
}

/// Where everything is on one screen, in pixels from its top left.
struct Field {
    w: i32,
    h: i32,
    /// How far the light reaches in.
    deep: i32,
    /// The middle of the notch, and whether it sits in the lower half.
    x: f32,
    flip: bool,
    style: i32,
    k: f32,
}

impl Field {
    fn new(s: &Scene) -> Self {
        let m = &s.monitor;
        let (w, h) = (m.right - m.left, m.bottom - m.top);
        let deep = lerp(56.0, 116.0, s.strength as f32 / 100.0) * if s.style == NOTCH { 1.6 } else { 1.0 };
        Field {
            w,
            h,
            deep: ((deep * s.k) as i32).clamp(1, (w.min(h) / 3).max(1)),
            x: ((s.bar.left + s.bar.right) / 2 - m.left).clamp(0, w) as f32,
            flip: (s.bar.top + s.bar.bottom) / 2 > (m.top + m.bottom) / 2,
            style: s.style,
            k: s.k,
        }
    }

    /// Distance from the notch along the edges.
    fn way(&self, x: f32, y: f32) -> f32 {
        let (w, h, deep) = (self.w as f32, self.h as f32, self.deep as f32);
        let near = (x - self.x).abs() + y;
        let into = clamp01((y - (h - deep)) / deep);
        if into == 0.0 {
            return near;
        }
        // Along the far edge the light comes from both corners.
        let far = (self.x + h + x).min((w - self.x) + h + (w - x));
        let side = clamp01(x.min(w - x) / deep);
        lerp(near, far, 1.0 - (1.0 - ease(into)) * (1.0 - side * side))
    }

    /// How bright a pixel is, 0 to 1, and its way from the notch.
    fn at(&self, px: i32, py: i32) -> (f32, f32) {
        let x = px as f32 + 0.5;
        let y = if self.flip { self.h - 1 - py } else { py } as f32 + 0.5;
        let deep = self.deep as f32;
        let way = self.way(x, y);
        let (f, deep) = if self.style == NOTCH {
            let f = (-(way / (1150.0 * self.k)).powi(2)).exp();
            (f, deep * lerp(0.3, 1.0, f))
        } else {
            (1.0, deep)
        };
        let sides = 1.0 - falloff(x.min(self.w as f32 - x) / deep);
        let ends = 1.0 - falloff(y.min(self.h as f32 - y) / deep);
        ((1.0 - sides * ends) * f, way)
    }

    /// The strips: along the top, the bottom, and the sides between them.
    fn rects(&self) -> [(i32, i32, i32, i32); 4] {
        let (w, h, d) = (self.w, self.h, self.deep);
        [(0, 0, w, d), (0, d, d, h - 2 * d), (w - d, d, d, h - 2 * d), (0, h - d, w, d)]
    }
}

/// The light on one strip.
struct Map {
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    /// Brightness of every pixel, and for a new song its way from the notch.
    light: Vec<u16>,
    way: Vec<u16>,
    /// Where each column and row starts in the colors.
    cols: Vec<usize>,
    rows: Vec<usize>,
}

impl Field {
    fn maps(&self) -> Vec<Map> {
        // Half the colors across, half down: no seam anywhere on the way round.
        let share = |i: i32, of: i32| (i as f32 / of as f32 * INK as f32 / 2.0) as usize;
        let mut out = Vec::new();
        for (x, y, w, h) in self.rects() {
            if w <= 0 || h <= 0 {
                continue;
            }
            let n = w as usize * h as usize;
            let songs = self.style == SONGS;
            let (mut light, mut way) = (Vec::with_capacity(n), Vec::with_capacity(if songs { n } else { 0 }));
            for py in y..y + h {
                for px in x..x + w {
                    let (l, d) = self.at(px, py);
                    light.push((l * 65_280.0) as u16);
                    if songs {
                        way.push((d / 4.0) as u16);
                    }
                }
            }
            // Too far from the notch: nothing to see there.
            if light.iter().any(|l| *l > 256) {
                let cols = (x..x + w).map(|i| share(i, self.w)).collect();
                let rows = (y..y + h).map(|i| share(i, self.h)).collect();
                out.push(Map { x, y, w, h, light, way, cols, rows });
            }
        }
        out
    }
}

impl Map {
    fn paint(&self, out: &mut [u32], ink: &[[u32; 3]], turn: usize, env: Option<&[u32]>, grain: &[u8]) {
        let w = self.w as usize;
        for (y, (row, light)) in out.chunks_exact_mut(w).zip(self.light.chunks_exact(w)).enumerate() {
            let at = self.rows[y] + turn;
            let grain = &grain[(y & 63) * 64..][..64];
            let way = env.filter(|_| !self.way.is_empty()).map(|e| (e, &self.way[y * w..][..w]));
            for x in 0..w {
                let mut l = light[x] as u32;
                if let Some((env, way)) = way {
                    l = (l * env[(way[x] as usize).min(env.len() - 1)]) >> 8;
                }
                row[x] = pixel(l, &ink[(self.cols[x] + at) & (INK - 1)], grain[x & 63] as u32);
            }
        }
    }
}

/// Fixed noise that keeps the soft light from showing as bands.
fn grain() -> Vec<u8> {
    (0..64 * 64)
        .map(|i| {
            let (x, y) = ((i % 64) as f32, (i / 64) as f32);
            ((52.982_918 * (0.067_110_56 * x + 0.005_837_15 * y).fract()).fract() * 255.0) as u8
        })
        .collect()
}

struct Strip {
    hwnd: HWND,
    dc: HDC,
    dib: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u32,
    at: POINT,
    size: SIZE,
    map: Map,
    grain: Vec<u8>,
    alpha: Option<u8>,
    fresh: bool,
    visible: bool,
}

unsafe extern "system" fn proc_(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    DefWindowProcW(h, m, w, l)
}

impl Strip {
    fn new(map: Map, s: &Scene, notch: HWND) -> Option<Self> {
        let (w, h) = (map.w, map.h);
        unsafe {
            let hinst = GetModuleHandleW(None).map(|h| HINSTANCE(h.0)).unwrap_or_default();
            let wc = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(proc_),
                hInstance: hinst,
                lpszClassName: w!("MusicNotchEdge"),
                ..Default::default()
            };
            RegisterClassExW(&wc); // does nothing the second time
            let hwnd = CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                w!("MusicNotchEdge"),
                w!(""),
                WS_POPUP,
                0,
                0,
                1,
                1,
                GetWindow(notch, GW_OWNER).ok(),
                None,
                Some(hinst),
                None,
            )
            .ok()?;
            let mut strip = Strip {
                hwnd,
                dc: CreateCompatibleDC(None),
                dib: HBITMAP::default(),
                old: HGDIOBJ::default(),
                bits: null_mut(),
                at: POINT { x: s.monitor.left + map.x, y: s.monitor.top + map.y },
                size: SIZE { cx: w, cy: h },
                map,
                grain: grain(),
                alpha: None,
                fresh: false,
                visible: false,
            };
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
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
            strip.dib = CreateDIBSection(Some(strip.dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
            strip.old = SelectObject(strip.dc, strip.dib.into());
            strip.bits = bits as *mut u32;
            Some(strip)
        }
    }

    fn paint(&mut self, ink: &[[u32; 3]], turn: usize, env: Option<&[u32]>) {
        let out = unsafe {
            let _ = GdiFlush();
            std::slice::from_raw_parts_mut(self.bits, self.map.light.len())
        };
        self.map.paint(out, ink, turn, env, &self.grain);
        self.fresh = true;
    }

    /// Puts the picture on screen; without a new one only its opacity changes.
    fn show(&mut self, notch: HWND, alpha: u8) {
        if !self.fresh && self.alpha == Some(alpha) {
            return;
        }
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: alpha,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        unsafe {
            let done = if self.fresh {
                let (at, size, from) = (self.at, self.size, POINT::default());
                UpdateLayeredWindow(
                    self.hwnd,
                    None,
                    Some(&at),
                    Some(&size),
                    Some(self.dc),
                    Some(&from),
                    COLORREF(0),
                    Some(&blend),
                    ULW_ALPHA,
                )
            } else {
                UpdateLayeredWindow(self.hwnd, None, None, None, None, None, COLORREF(0), Some(&blend), ULW_ALPHA)
            };
            if done.is_err() {
                return;
            }
            (self.fresh, self.alpha) = (false, Some(alpha));
            if !self.visible {
                let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW;
                let _ = SetWindowPos(self.hwnd, Some(notch), 0, 0, 0, 0, flags);
                self.visible = true;
            }
        }
    }
}

/// A premultiplied pixel: `light` is 0 to 65280, the color's parts 0 to 256.
fn pixel(light: u32, c: &[u32; 3], grain: u32) -> u32 {
    let part = |v: u32| (((light * v) >> 8) + grain) >> 8;
    if light == 0 {
        return 0;
    }
    part(256) << 24 | part(c[0]) << 16 | part(c[1]) << 8 | part(c[2])
}

impl Drop for Strip {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.hwnd);
            if !self.old.is_invalid() {
                SelectObject(self.dc, self.old);
            }
            if !self.dib.is_invalid() {
                let _ = DeleteObject(self.dib.into());
            }
            let _ = DeleteDC(self.dc);
        }
    }
}

/// The whole glow as one premultiplied BGRA picture, `t` seconds into a new
/// song's light or at this loudness. For checking it without a screen.
#[cfg(feature = "dev")]
pub fn picture(s: &Scene, t: Option<f32>, level: f32) -> Vec<u8> {
    let w = (s.monitor.right - s.monitor.left) as usize;
    let mut all = vec![0u8; w * (s.monitor.bottom - s.monitor.top) as usize * 4];
    let env = t.map(|t| envelope(t, s.k, &s.monitor));
    let fade = t.map_or(lerp(QUIET, 1.0, level), |t| 1.0 - ease(clamp01((t - RUN_SECS - STAY_SECS) / FADE_SECS)));
    let alpha = (fade * strength(s) * 255.0).round() as u32;
    let grain = grain();
    for m in Field::new(s).maps() {
        let mut out = vec![0u32; m.light.len()];
        m.paint(&mut out, &ink(&s.colors), 0, env.as_deref(), &grain);
        for (y, row) in out.chunks_exact(m.w as usize).enumerate() {
            for (x, p) in row.iter().enumerate() {
                let at = ((y + m.y as usize) * w + x + m.x as usize) * 4;
                for (o, v) in all[at..at + 4].iter_mut().zip(p.to_le_bytes()) {
                    *o = (v as u32 * alpha / 255) as u8;
                }
            }
        }
    }
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scene(style: i32, x: i32, y: i32) -> Scene {
        Scene {
            style,
            strength: 60,
            monitor: RECT { left: 0, top: 0, right: 960, bottom: 600 },
            k: 1.0,
            bar: RECT { left: x - 100, top: y, right: x + 100, bottom: y + 38 },
            playing: true,
            away: false,
            song: 1,
            cover_due: false,
            colors: [[1.0, 0.2, 0.1], [0.1, 0.9, 0.3], [0.2, 0.3, 1.0]],
        }
    }

    #[test]
    fn light_ends_inside_its_strip() {
        for style in [AROUND, NOTCH, SONGS] {
            for (x, y) in [(480, 0), (100, 0), (480, 560)] {
                let f = Field::new(&scene(style, x, y));
                let d = f.deep;
                for px in d..f.w - d {
                    assert!(f.at(px, d).0 < 0.001 && f.at(px, f.h - 1 - d).0 < 0.001);
                }
                for py in d..f.h - d {
                    assert!(f.at(d, py).0 < 0.001 && f.at(f.w - 1 - d, py).0 < 0.001);
                }
            }
        }
    }

    #[test]
    fn a_running_light_has_no_seams() {
        // Next to each other and visible: about the same way from the notch.
        for x in [480, 100, 900] {
            let f = Field::new(&scene(SONGS, x, 0));
            for y in 0..f.h - 1 {
                for x in (0..f.deep).chain(f.w - f.deep..f.w - 1) {
                    let ((a, p), (b, q)) = (f.at(x, y), f.at(x, y + 1));
                    assert!((a - b).abs() < 0.06, "{x},{y}");
                    assert!((p - q).abs() * a.min(b) < 24.0, "{x},{y}: {p} {q} at {a}");
                }
            }
        }
    }

    #[test]
    fn the_light_reaches_everything() {
        let s = scene(SONGS, 100, 0);
        let (f, m) = (Field::new(&s), s.monitor);
        let (start, end) = (envelope(0.0, 1.0, &m), envelope(RUN_SECS, 1.0, &m));
        assert!(start.iter().all(|v| *v == 0));
        for (x, y) in [(0, 0), (959, 0), (0, 599), (959, 599), (480, 599)] {
            let i = (f.at(x, y).1 / 4.0) as usize;
            assert!(i < end.len() && end[i] > 150);
        }
    }

    #[test]
    fn pixels_stay_premultiplied() {
        for light in [0, 1, 127, 128, 9000, 65_280] {
            for grain in [0, 128, 254] {
                let p = pixel(light, &[256, 0, 131], grain);
                let a = p >> 24;
                assert!(p >> 16 & 255 <= a && p >> 8 & 255 <= a && p & 255 <= a);
            }
        }
    }
}
