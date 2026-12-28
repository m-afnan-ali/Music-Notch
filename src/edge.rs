//! The screen glow: light in the cover's colors around the screen the notch is on.
//!
//! Four click-through strips along the screen's edges show one seamless light.
//! Along the way round it, sections for the bass, the voice and the highs of the
//! music blend into each other. A hit swells its section from the middle outward
//! and moves its color. The light has one height per column (or row, at the
//! sides), so a frame costs little. Nothing here exists until the glow has
//! something to show, and all of it goes away again when the music stops.

use std::{f32::consts::TAU, ptr::null_mut, sync::atomic::Ordering, time::Instant};

use windows::{
    core::*, Win32::Foundation::*, Win32::Graphics::Gdi::*, Win32::System::LibraryLoader::GetModuleHandleW,
    Win32::UI::WindowsAndMessaging::*,
};

use crate::{
    anim::{clamp01, ease, lerp, reduced},
    audio::{Ears, Meter, Pulse, BANDS},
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
/// A hit swells outward from the middle of its section, this far per frame (in
/// logical pixels).
const SWELL: f32 = 45.0;
/// How many frames of hits are remembered, newest first.
pub const HITS: usize = 16;
pub type Hits = [[f32; HITS]; BANDS];
/// How fast bass, voice and highs go down again.
const FALL: [f32; BANDS] = [5.5, 5.0, 8.0];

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
    field: Option<Field>,
    hits: Hits,
    sway: f32,
    /// Only while the glow follows music.
    ears: Option<Ears>,
    meter: Meter,
    pulses: [Pulse; BANDS],
    last: Instant,
    /// How far the glow has faded in.
    shown: f32,
    colors: [[f32; 3]; 3],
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
            field: None,
            hits: [[0.0; HITS]; BANDS],
            sway: 0.0,
            ears: None,
            meter: Meter::new(),
            pulses: Default::default(),
            last: Instant::now(),
            shown: 0.0,
            colors: [[1.0; 3]; 3],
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
            self.stale = true;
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
        // Dropped at the end, once the new strips show.
        let mut old = Vec::new();
        if self.stale && s.style != OFF {
            let field = Field::new(&s);
            old = std::mem::replace(&mut self.strips, strips(&field, &s, self.notch));
            (self.field, self.stale) = (Some(field), false);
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
        if !on || s.style == SONGS || reduced() {
            self.ears = None; // nobody needs them
        }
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
        let (look, opacity) = if let Some(t) = run {
            let front = if still { RUN_SECS } else { t };
            (Look::Run(front), 1.0 - ease(clamp01((t - RUN_SECS - STAY_SECS) / FADE_SECS)))
        } else if still {
            (Look::Still, 0.7)
        } else {
            let hits: [f32; BANDS] = if let Some(at) = self.sample.filter(|_| !s.playing) {
                // A made-up song: bass and voice in turn, highs twice as often.
                let t = secs(now, at);
                [(t, 0.6), (t + 0.3, 0.6), (t, 0.3)].map(|(t, beat)| (-(t % beat) * 6.0).exp())
            } else {
                // Without ears, every section follows how loud it is.
                let ears = self.ears.get_or_insert_with(Ears::open);
                let heard = ears.bands().unwrap_or_else(|| [self.meter.peak().unwrap_or(0.0); BANDS]);
                std::array::from_fn(|i| self.pulses[i].step(heard[i], dt, FALL[i]))
            };
            for (all, hit) in self.hits.iter_mut().zip(hits) {
                all.copy_within(..HITS - 1, 1);
                all[0] = hit;
            }
            self.sway += dt;
            (Look::Music(&self.hits, self.sway), 1.0)
        };
        let alpha = (opacity * ease(self.shown) * strength(&s) * 255.0).round() as u8;
        if let Some(field) = &mut self.field {
            let ink = ink(&self.colors);
            field.light(&look, &ink);
            for strip in &mut self.strips {
                strip.paint(field, &ink);
                strip.show(self.notch, alpha);
            }
        }
        drop(old);
        clock.set(if run.is_some_and(|t| t < RUN_SECS + 0.05 && !still) { 1 } else { 2 });
    }

    fn stop(&mut self) {
        if let Some(c) = &self.clock {
            c.set(0);
        }
        self.strips.clear(); // windows and pictures
        self.field = None;
        self.stale = true;
        self.hits = [[0.0; HITS]; BANDS];
        self.shown = 0.0;
        self.ears = None;
        self.pulses = Default::default();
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

/// What moves the light.
enum Look<'a> {
    /// The music: recent hits, and a clock for the slow wave under them.
    Music(&'a Hits, f32),
    /// An even light, for when Windows is set to show no animation.
    Still,
    /// A new song's light, this many seconds into its run.
    Run(f32),
}

/// The light across an edge, by how far in it is. The last one is dark.
fn profile() -> [u32; 257] {
    std::array::from_fn(|i| {
        let u = i as f32 / 256.0;
        // Bright at the edge, but wide enough that its height shows.
        let v = (1.0 - u).powi(3) * 0.5 + (1.0 - ease(u)) * 0.5;
        (v * 65_280.0) as u32
    })
}

/// One column at the top or bottom, or one row at a side.
#[derive(Clone, Copy, Default)]
struct Line {
    /// Way from the notch along the edges, in cells.
    way: f32,
    /// How much it follows each band, and how many frames later than the middle
    /// of that band's section.
    follow: [f32; BANDS],
    late: [f32; BANDS],
    /// This frame: 256 over the height (as a fraction), how bright, and where in
    /// the colors.
    slope: u32,
    gain: u32,
    hue: u32,
    color: [u32; 3],
}

/// The light on one screen. Worked out in cells, which are as big as a logical
/// pixel can be without the soft light showing it.
struct Field {
    cell: i32,
    w: i32,
    h: i32,
    /// How far the light can reach in.
    deep: i32,
    style: i32,
    /// Cells per logical pixel.
    k: f32,
    /// Top, bottom, left, right, and how far in each is lit this frame.
    edges: [Vec<Line>; 4],
    lit: [i32; 4],
    /// The way after which the sections repeat, in cells.
    period: f32,
    profile: [u32; 257],
}

impl Field {
    fn new(s: &Scene) -> Self {
        let m = &s.monitor;
        let cell = (s.k as i32).clamp(1, 3);
        let (w, h) = ((m.right - m.left + cell - 1) / cell, (m.bottom - m.top + cell - 1) / cell);
        let k = s.k / cell as f32;
        let deep = lerp(64.0, 180.0, s.strength as f32 / 100.0);
        let deep = ((deep * k) as i32).clamp(1, (w.min(h) / 3).max(1));
        // The middle of the notch, and whether it sits in the lower half.
        let x0 = (((s.bar.left + s.bar.right) / 2 - m.left) / cell).clamp(0, w) as f32;
        let flip = (s.bar.top + s.bar.bottom) / 2 > (m.top + m.bottom) / 2;
        let (fw, fh) = (w as f32, h as f32);
        // Bass sits at the notch, half way down the sides and across from it;
        // voice and highs lie between. At any size, so the far side fits too.
        let period = (fw + fh) / 2.0;
        let line = |way: f32| {
            let off = |b: usize| (way / period - b as f32 / BANDS as f32 + 0.5).rem_euclid(1.0) - 0.5;
            Line {
                way,
                follow: std::array::from_fn(|b| (0.5 + 0.5 * (off(b) * TAU).cos()).powi(2)),
                late: std::array::from_fn(|b| off(b).abs() * period / (SWELL * k)),
                ..Default::default()
            }
        };
        // Rounded where the two ways meet, so the light has no corner there.
        let round = |d: f32| (d * d + (60.0 * k).powi(2)).sqrt() - 60.0 * k;
        let near = |x: f32| round(x - x0);
        let far = |x: f32| fw + fh - round(x - (fw - x0));
        let across =
            |f: &dyn Fn(f32) -> f32| -> Vec<Line> { (0..w).map(|x| x as f32 + 0.5).map(|x| line(f(x))).collect() };
        let down = |start: f32| -> Vec<Line> {
            let way = |y: f32| start + if flip { fh - y } else { y };
            (0..h).map(|y| y as f32 + 0.5).map(|y| line(way(y))).collect()
        };
        let (top, bottom) = if flip { (across(&far), across(&near)) } else { (across(&near), across(&far)) };
        Field {
            cell,
            w,
            h,
            deep,
            style: s.style,
            k,
            edges: [top, bottom, down(x0), down(fw - x0)],
            lit: [deep; 4],
            period,
            profile: profile(),
        }
    }

    /// Sets the light of every line for this frame.
    fn light(&mut self, look: &Look, ink: &[[u32; 3]]) {
        let (deep, k, longest) = (self.deep as f32, self.k, (self.w * 2 + self.h) as f32);
        let period = self.period;
        let run = |t: f32, way: f32| {
            let soft = 420.0 * k;
            let p = clamp01(t / RUN_SECS);
            let d = (1.0 - (1.0 - p).powf(2.4)) * (longest + soft) - way;
            let head = (-((d - soft * 0.7) / (soft * 0.6)).powi(2)).exp() * (1.0 - clamp01((p - 0.7) / 0.3));
            ease(clamp01(d / soft)) * (0.64 + 0.36 * head)
        };
        let notch = self.style == NOTCH;
        let share = |way: f32| if notch { reach_of_notch(way / k) } else { 1.0 };
        for (lines, lit) in self.edges.iter_mut().zip(&mut self.lit) {
            let mut tallest = 0.0f32;
            for l in lines {
                let (height, gain, lean) = match look {
                    Look::Music(hits, sway) => {
                        let v: f32 = (0..BANDS).map(|b| l.follow[b] * past(&hits[b], l.late[b])).sum();
                        // A slow wave keeps the light from ever standing still.
                        let wave = 0.5 + 0.5 * (l.way / k / 150.0 - sway * 1.6).sin();
                        let v = clamp01(v * (0.85 + 0.15 * wave));
                        (lerp(0.2 + 0.1 * wave, 1.0, v), lerp(0.3, 1.0, v), v)
                    }
                    Look::Still => (0.8, 1.0, 0.0),
                    Look::Run(t) => (0.8, run(*t, l.way), 0.0),
                };
                let share = share(l.way);
                let height = (deep * height * lerp(0.3, 1.0, share)).max(1.0);
                l.slope = (65_536.0 / height) as u32;
                l.gain = (gain * share * 256.0) as u32;
                // Every section has its color; a hit moves it toward the next one.
                l.hue = ((l.way / period + lean * 0.22) * INK as f32) as u32;
                l.color = ink[l.hue as usize & (INK - 1)];
                if l.gain > 0 {
                    tallest = tallest.max(height);
                }
            }
            *lit = (tallest.ceil() as i32 + 1).min(self.deep);
        }
    }

    /// The light one line gives `d` cells in, 0 to 65280.
    fn give(&self, l: &Line, d: i32) -> u32 {
        let u = ((d as u32 * 2 + 1) * l.slope) >> 9;
        (self.profile[u.min(256) as usize] * l.gain) >> 8
    }

    /// Which of two facing edges can light a cell this far along, and how far in
    /// from that edge it is.
    fn reach(&self, at: i32, len: i32, first: usize) -> Option<(usize, i32)> {
        [(first, at), (first + 1, len - 1 - at)].into_iter().find(|(e, d)| *d < self.lit[*e])
    }

    /// The strips in cells: along the top, the sides between, the bottom.
    fn rects(&self) -> [(i32, i32, i32, i32); 4] {
        let (w, h, d) = (self.w, self.h, self.deep);
        [(0, 0, w, d), (0, d, d, h - 2 * d), (w - d, d, d, h - 2 * d), (0, h - d, w, d)]
    }

    /// Whether any light gets to a strip at all.
    fn lit(&self, (_, y, w, h): (i32, i32, i32, i32)) -> bool {
        let lines = match w == self.w {
            true => &self.edges[if y == 0 { 0 } else { 1 }][..],
            false => &self.edges[2][y as usize..(y + h) as usize],
        };
        self.style != NOTCH || lines.iter().any(|l| reach_of_notch(l.way / self.k) > 0.01)
    }

    /// Paints the part of the screen from `at` on, `w` pixels wide.
    fn paint(&self, out: &mut [u32], at: (i32, i32), w: usize, ink: &[[u32; 3]], grain: &[u8]) {
        // `at` always lies on a cell.
        let first = at.0 / self.cell;
        let mut cells = vec![0u32; w.div_ceil(self.cell as usize)];
        // Where the light of the left edge ends and that of the right one starts.
        let (left, right) = (self.lit[2] - first, self.w - self.lit[3] - first);
        let inside = |x: i32| x.clamp(0, cells.len() as i32) as usize;
        let (left, right) = (inside(left), inside(right.max(left)));
        let mut last = -1;
        for y in 0..out.len() / w {
            let cy = (at.1 + y as i32) / self.cell;
            let (done, rest) = out.split_at_mut(y * w);
            let row = &mut rest[..w];
            if cy == last {
                row.copy_from_slice(&done[(y - 1) * w..]);
                continue;
            }
            last = cy;
            let along = self.reach(cy, self.h, 0).map(|(e, d)| (&self.edges[e][first as usize..], d));
            let grain = &grain[(cy as usize & 63) * 64..][..64];
            let grain = |x: usize| grain[(first as usize + x) & 63] as u32;
            // Between the sides only one edge can light a cell.
            match along {
                Some((lines, d)) => {
                    for (x, (c, l)) in cells[left..right].iter_mut().zip(&lines[left..right]).enumerate() {
                        *c = pixel(self.give(l, d), &l.color, grain(left + x));
                    }
                }
                None => cells[left..right].fill(0),
            }
            for (from, to, e) in [(0, left, 2), (right, cells.len(), 3)] {
                let side = &self.edges[e][cy as usize];
                for x in from..to {
                    let cx = first + x as i32;
                    let ls = self.give(side, if e == 2 { cx } else { self.w - 1 - cx });
                    cells[x] = match along.map(|(lines, d)| (&lines[x], d)).map(|(l, d)| (l, self.give(l, d))) {
                        // In a corner two edges light the same place, and mix by how much.
                        Some((l, la)) if la > 0 => {
                            let hue = (l.hue as u64 * la as u64 + side.hue as u64 * ls as u64) / (la + ls) as u64;
                            let light = la + ((ls as u64 * (65_280 - la) as u64) / 65_280) as u32;
                            pixel(light, &ink[hue as usize & (INK - 1)], grain(x))
                        }
                        _ => pixel(ls, &side.color, grain(x)),
                    };
                }
            }
            match self.cell {
                1 => row.copy_from_slice(&cells),
                2 => row.chunks_mut(2).zip(&cells).for_each(|(px, c)| px.fill(*c)),
                n => row.chunks_mut(n as usize).zip(&cells).for_each(|(px, c)| px.fill(*c)),
            }
        }
    }
}

/// How much light a place gets when it comes from the notch, by the way there.
fn reach_of_notch(way: f32) -> f32 {
    (-(way / 1150.0).powi(2)).exp()
}

/// A band's hit `late` frames ago, without steps between the frames.
fn past(hits: &[f32; HITS], late: f32) -> f32 {
    let at = |i: usize| hits[i.min(HITS - 1)];
    let i = late as usize;
    // Averaged a little: a hit starts at once, its edge on the way should not.
    let soft = |i: usize| (at(i.saturating_sub(1)) + at(i) * 2.0 + at(i + 1)) / 4.0;
    lerp(soft(i), soft(i + 1), late.fract())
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
    /// Where it is on its screen, and on all of them.
    from: (i32, i32),
    at: POINT,
    size: SIZE,
    grain: Vec<u8>,
    alpha: Option<u8>,
    fresh: bool,
    visible: bool,
}

fn strips(f: &Field, s: &Scene, notch: HWND) -> Vec<Strip> {
    f.rects()
        .into_iter()
        .filter(|r| r.2 > 0 && r.3 > 0 && f.lit(*r))
        .filter_map(|r| Strip::new(f.cell, r, s, notch))
        .collect()
}

unsafe extern "system" fn proc_(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    DefWindowProcW(h, m, w, l)
}

impl Strip {
    fn new(cell: i32, (x, y, w, h): (i32, i32, i32, i32), s: &Scene, notch: HWND) -> Option<Self> {
        let m = &s.monitor;
        let (x, y) = (x * cell, y * cell);
        // The last cells may stick out of the screen.
        let (w, h) = ((w * cell).min(m.right - m.left - x), (h * cell).min(m.bottom - m.top - y));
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
                from: (x, y),
                at: POINT { x: m.left + x, y: m.top + y },
                size: SIZE { cx: w, cy: h },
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

    fn paint(&mut self, field: &Field, ink: &[[u32; 3]]) {
        let w = self.size.cx as usize;
        let out = unsafe {
            let _ = GdiFlush();
            std::slice::from_raw_parts_mut(self.bits, w * self.size.cy as usize)
        };
        field.paint(out, self.from, w, ink, &self.grain);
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

/// The whole glow as one premultiplied BGRA picture: `t` seconds into a new
/// song's light, or the music after these hits. For checking it without a screen.
#[cfg(feature = "dev")]
pub fn picture(s: &Scene, t: Option<f32>, hits: &Hits, sway: f32) -> Vec<u8> {
    let (w, h) = (s.monitor.right - s.monitor.left, s.monitor.bottom - s.monitor.top);
    let mut f = Field::new(s);
    f.light(&t.map_or(Look::Music(hits, sway), Look::Run), &ink(&s.colors));
    let mut out = vec![0u32; (w * h) as usize];
    f.paint(&mut out, (0, 0), w as usize, &ink(&s.colors), &grain());
    let fade = t.map_or(1.0, |t| 1.0 - ease(clamp01((t - RUN_SECS - STAY_SECS) / FADE_SECS)));
    let alpha = (fade * strength(s) * 255.0).round() as u32;
    out.iter().flat_map(|p| p.to_le_bytes()).map(|v| (v as u32 * alpha / 255) as u8).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scene(style: i32, x: i32, y: i32, k: f32) -> Scene {
        Scene {
            style,
            strength: 60,
            monitor: RECT { left: 0, top: 0, right: 961, bottom: 601 },
            k,
            bar: RECT { left: x - 100, top: y, right: x + 100, bottom: y + 38 },
            playing: true,
            away: false,
            song: 1,
            cover_due: false,
            colors: [[1.0, 0.2, 0.1], [0.1, 0.9, 0.3], [0.2, 0.3, 1.0]],
        }
    }

    fn painted(s: &Scene, look: &Look) -> Vec<u32> {
        let mut f = Field::new(s);
        f.light(look, &ink(&s.colors));
        let mut out = vec![0; 961 * 601];
        f.paint(&mut out, (0, 0), 961, &ink(&s.colors), &grain());
        out
    }

    #[test]
    fn strips_show_exactly_the_whole_picture() {
        // So nothing is cut off at a strip's end, and the corners fit.
        for k in [1.0, 1.5, 2.0, 3.0] {
            for style in [AROUND, NOTCH, SONGS] {
                let s = scene(style, 300, 0, k);
                let look = Look::Music(&[[1.0; HITS]; BANDS], 2.0);
                let whole = painted(&s, &look);
                let mut f = Field::new(&s);
                f.light(&look, &ink(&s.colors));
                let mut seen = vec![0; whole.len()];
                for (x, y, w, h) in f.rects() {
                    let (x, y) = (x * f.cell, y * f.cell);
                    let (w, h) = ((w * f.cell).min(961 - x) as usize, (h * f.cell).min(601 - y) as usize);
                    let mut out = vec![0; w * h];
                    f.paint(&mut out, (x, y), w, &ink(&s.colors), &grain());
                    for (i, row) in out.chunks_exact(w).enumerate() {
                        let at = (y as usize + i) * 961 + x as usize;
                        seen[at..at + w].copy_from_slice(row);
                    }
                }
                assert!(seen == whole, "style {style} at {k}");
            }
        }
    }

    #[test]
    fn the_light_has_no_seams() {
        // Neighbors look alike everywhere, also in the corners and mid-swell.
        let mut hits = [[0.0; HITS]; BANDS];
        for (b, band) in hits.iter_mut().enumerate() {
            band.iter_mut().enumerate().for_each(|(i, h)| *h = (-(i as f32) * 0.18 * (b + 1) as f32).exp());
        }
        for style in [AROUND, NOTCH] {
            for x in [480, 200] {
                let out = painted(&scene(style, x, 0, 1.0), &Look::Music(&hits, 1.0));
                let part = |p: u32, i: u32| (p >> (8 * i) & 255) as i32;
                for y in 0..600 {
                    for x in 0..960 {
                        let p = out[y * 961 + x];
                        for q in [out[y * 961 + x + 1], out[(y + 1) * 961 + x]] {
                            assert!((0..4).all(|i| (part(p, i) - part(q, i)).abs() < 26), "{style} at {x},{y}");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn each_section_has_its_band() {
        let s = scene(AROUND, 480, 0, 1.0);
        let none = painted(&s, &Look::Music(&[[0.0; HITS]; BANDS], 2.0));
        let gain = |band: usize, at: usize| {
            let mut hits = [[0.0; HITS]; BANDS];
            hits[band] = [1.0; HITS];
            (painted(&s, &Look::Music(&hits, 2.0))[at] >> 24) as i32 - (none[at] >> 24) as i32
        };
        // Under the notch, and across from it: bass.
        for at in [480, 600 * 961 + 480] {
            assert!(gain(0, at) > 100 && gain(1, at) < 40 && gain(2, at) < 40);
        }
        // A third and two thirds of the way to the next bass.
        assert!(gain(1, 480 + 260) > 100 && gain(1, 480 + 260) > gain(0, 480 + 260) * 2);
        assert!(gain(2, 961 * 60 + 960) > 60);
    }

    #[test]
    fn swells_with_the_music() {
        let s = scene(AROUND, 480, 0, 1.0);
        let sum = |hit: f32| -> u64 {
            painted(&s, &Look::Music(&[[hit; HITS]; BANDS], 2.0)).iter().map(|p| (p >> 24) as u64).sum()
        };
        assert!(sum(1.0) > sum(0.0) * 4, "{} {}", sum(1.0), sum(0.0));
    }

    #[test]
    fn a_new_song_lights_everything() {
        for (x, y) in [(100, 0), (480, 0), (480, 560)] {
            let s = scene(SONGS, x, y, 1.0);
            assert!(painted(&s, &Look::Run(0.0)).iter().all(|p| *p == 0));
            let end = painted(&s, &Look::Run(RUN_SECS));
            for (x, y) in [(0, 0), (960, 0), (0, 600), (960, 600), (480, 600), (480, 0)] {
                assert!(end[y * 961 + x] >> 24 > 140);
            }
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
