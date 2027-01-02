//! The screen glow: light in the cover's colors around the screen the notch is on.
//!
//! Four click-through strips along the screen's edges show one seamless light.
//! Six parts of the music, from the lowest bass to the highs, each push it out
//! at their own place. Those places drift along the edges as their part plays,
//! so the light never moves the same way twice. It has one height per column (or
//! row, at the sides), so a frame costs little. Nothing here exists until the
//! glow has something to show, and all of it goes away when the music stops.

use std::{ptr::null_mut, sync::atomic::Ordering, time::Instant};

use windows::{
    core::*, Win32::Foundation::*, Win32::Graphics::Gdi::*, Win32::System::LibraryLoader::GetModuleHandleW,
    Win32::UI::WindowsAndMessaging::*,
};

use crate::{
    anim::{clamp01, ease, lerp, reduced},
    audio::{Ears, Follower, Meter, BANDS},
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
const RUN_SECS: f32 = 1.8;
const STAY_SECS: f32 = 0.8;
const FADE_SECS: f32 = 2.0;
/// Between two songs players say for a moment that nothing plays. The glow only
/// sinks with the sound then, and starts to leave after this long.
const HOLD_SECS: f32 = 1.5;
/// How far it reaches while a window fills the screen or a side of it, and how
/// long it takes to change to that.
const SMALL: f32 = 0.42;
const SHRINK_SECS: f32 = 0.9;
/// How long it takes to come and to go.
const COME_SECS: f32 = 1.0;
const LEAVE_SECS: f32 = 1.8;
/// The cover often arrives a moment after the song. Its colors are worth
/// waiting for, but not for long.
const COVER_WAIT: f32 = 0.8;
/// The music as the light sees it.
#[derive(Clone, Default)]
pub struct Flow {
    followers: [Follower; BANDS],
    all: Follower,
    /// How strong each part is, and all of it together.
    levels: [f32; BANDS],
    whole: f32,
    /// Where on the way round the screen each part is, and the colors' turn.
    places: [f32; BANDS],
    turn: f32,
}

impl Flow {
    /// Every song starts with its parts somewhere else.
    pub fn new(song: u64) -> Self {
        let any = |i: u64| {
            let x = (song ^ i.wrapping_mul(0x9E37_79B9_7F4A_7C15)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            ((x ^ (x >> 31)) & 0xffff) as f32 / 65_536.0
        };
        // Spread out, but not evenly. Neighbors in pitch don't sit side by side.
        let places = std::array::from_fn(|b| {
            let seat = [0, 3, 1, 4, 2, 5][b] as f32 + any(b as u64 + 1) * 0.6;
            (seat / BANDS as f32 + any(99)).fract()
        });
        Flow { places, turn: any(7), ..Default::default() }
    }

    pub fn step(&mut self, heard: [f32; BANDS], dt: f32) {
        for (b, peak) in heard.into_iter().enumerate() {
            let level = self.followers[b].step(peak, dt);
            self.levels[b] = level;
            // Some go one way round, some the other, and faster while they play.
            let speed = (0.001 + 0.022 * level) * (1.0 + 0.23 * b as f32) * [1.0, -0.8, -1.0, 0.7, 0.9, -0.6][b];
            self.places[b] = (self.places[b] + speed * dt).rem_euclid(1.0);
        }
        // The beat lives in the bass, and moves the whole light a little.
        self.whole = self.all.step(heard[0].max(heard[1]).max(heard[3] * 0.6), dt);
        self.turn = (self.turn + (0.002 + 0.03 * self.whole) * dt).fract();
    }

    /// Without music: a slow breath, every part in its own time.
    pub fn rest(&mut self, clock: f32, dt: f32) {
        for b in 0..BANDS {
            let breath = (clock * (0.35 + 0.06 * b as f32) + b as f32 * 1.9).sin();
            self.levels[b] = self.followers[b].rest(0.3 + 0.25 * breath, dt);
            self.places[b] = (self.places[b] + [0.006, -0.005, -0.007, 0.004, 0.005, -0.004][b] * dt).rem_euclid(1.0);
        }
        self.whole = self.all.rest(0.3, dt);
        self.turn = (self.turn + 0.012 * dt).fract();
    }

    /// How far the light is pushed out at a place, 0 to 1.
    fn push(&self, place: f32) -> f32 {
        let (mut sum, mut weights) = (0.0, 0.0);
        for (at, level) in self.places.iter().zip(self.levels) {
            let off = (place - at + 0.5).rem_euclid(1.0) - 0.5;
            // The closer, the more; a loud part reaches further.
            let w = (0.35 + level) / (off * off + 0.002).powi(2);
            sum += w * level;
            weights += w;
        }
        clamp01(sum / weights * 0.85 + self.whole * 0.4)
    }
}

/// What the glow should be showing, from the app's state.
#[derive(Clone, Default, PartialEq)]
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
    /// The user's music app fills the screen: glow for looks, music or not.
    pub showcase: bool,
    /// Keep close to the edges.
    pub small: bool,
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
    /// How far it reaches now, from `SMALL` to 1.
    reach: f32,
    field: Option<Field>,
    flow: Flow,
    /// Only while the glow follows music.
    ears: Option<Ears>,
    meter: Meter,
    last: Instant,
    /// How far the glow has faded in.
    shown: f32,
    /// When there last was a reason for it, and whether it follows music now.
    due: Option<Instant>,
    flowing: bool,
    /// The light last rose then: that is when it is drawn at 60 fps.
    rose: Option<Instant>,
    clock_secs: f32,
    colors: [[f32; 3]; 3],
    /// The song that last had its light, one waiting for its turn, and the
    /// light that is running now.
    seen: Option<u64>,
    waiting: Option<Instant>,
    run: Option<Instant>,
    /// Shows a sample until then.
    sample: Option<Instant>,
    /// The colors and reach of the last picture.
    drawn: Option<([[f32; 3]; 3], f32)>,
}

impl Edge {
    pub fn new(notch: HWND) -> Self {
        Self {
            notch,
            scene: None,
            clock: None,
            strips: Vec::new(),
            stale: true,
            reach: 1.0,
            field: None,
            flow: Flow::default(),
            ears: None,
            meter: Meter::new(),
            last: Instant::now(),
            shown: 0.0,
            due: None,
            flowing: false,
            rose: None,
            clock_secs: 0.0,
            colors: [[1.0; 3]; 3],
            seen: None,
            waiting: None,
            run: None,
            sample: None,
            drawn: None,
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
        self.scene = Some(s);
        if self.wanted(now) || self.waiting.is_some() {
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
            self.flow = Flow::new(self.seen.unwrap_or(0));
            self.reach = self.scene.as_ref().map_or(1.0, reach);
            self.stale = true;
        }
        clock.set(if self.run.is_some() { 1 } else { 2 });
    }

    /// Whether it is on, or could be.
    pub fn is_used(&self) -> bool {
        self.scene.as_ref().is_some_and(|s| s.style != OFF)
    }

    /// Whether the glow should be on right now.
    fn wanted(&self, now: Instant) -> bool {
        self.scene.as_ref().is_some_and(|s| {
            !s.away
                && match s.style {
                    AROUND | NOTCH => {
                        s.playing || s.showcase || self.sample.is_some_and(|at| secs(now, at) < SAMPLE_SECS)
                    }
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
        // The style that followed music isn't wanted any more: let it fade.
        let leaving = self.flowing && self.shown > 0.0 && !matches!(s.style, AROUND | NOTCH);
        if !leaving && self.run.is_none() {
            // A new song's light, once its cover is here.
            if self.waiting.is_some_and(|at| !s.cover_due || secs(now, at) > COVER_WAIT) {
                self.waiting = None;
                self.run = Some(now);
                self.colors = s.colors;
            } else if self.waiting.is_some() {
                return;
            }
        }
        let dt = secs(now, self.last).min(0.1);
        self.last = now;
        // The strips are only as deep as they need to be.
        let to = reach(&s);
        let step = dt * (1.0 - SMALL) / SHRINK_SECS;
        self.reach = if to > self.reach { (self.reach + step).min(to) } else { (self.reach - step).max(to) };
        let need = if self.reach > SMALL || to > SMALL { 1.0 } else { SMALL };
        if self.field.as_ref().is_some_and(|f| f.room != need) {
            self.stale = true;
        }
        // Dropped at the end, once the new strips show.
        let mut old = Vec::new();
        if self.stale && s.style != OFF && !leaving {
            let field = Field::new(&s, need);
            old = std::mem::replace(&mut self.strips, strips(&field, &s, self.notch));
            (self.field, self.stale) = (Some(field), false);
        }

        let mut run = None;
        if let Some(at) = self.run {
            let t = secs(now, at);
            if t >= RUN_SECS + STAY_SECS + FADE_SECS || s.style != SONGS {
                self.run = None;
            } else {
                run = Some(t);
            }
        }
        if s.style == SONGS && run.is_none() && !leaving {
            return self.stop(); // it has faded out by itself
        }
        let on = self.wanted(now);
        if on {
            self.due = Some(now);
        }
        // A newer song is waiting: the old light makes room.
        let hurry = self.waiting.is_some() && self.run.is_some();
        let hold = !leaving && self.due.is_some_and(|at| secs(now, at) < HOLD_SECS);
        self.shown = clamp01(if hurry {
            self.shown - dt / 0.5
        } else if run.is_some() {
            1.0 // it comes and goes by itself
        } else if on {
            self.shown + dt / COME_SECS
        } else if hold {
            self.shown
        } else {
            self.shown - dt / LEAVE_SECS
        });
        if self.shown <= 0.0 {
            if hurry {
                self.run = None; // the next frame starts the new one
            } else if !on {
                let waiting = self.waiting;
                self.stop();
                if waiting.is_some() {
                    clock.set(2);
                }
            }
            return;
        }

        // Colors melt into the next song's.
        let ka = 1.0 - (-dt * 1.8).exp();
        for (c, to) in self.colors.iter_mut().flatten().zip(s.colors.iter().flatten()) {
            *c = if (to - *c).abs() < 0.002 { *to } else { lerp(*c, *to, ka) };
        }
        let still = reduced();
        if self.sample.is_some_and(|at| secs(now, at) > SAMPLE_SECS + HOLD_SECS + LEAVE_SECS) {
            self.sample = None;
        }
        let (look, opacity) = if let Some(t) = run {
            let front = if still { RUN_SECS } else { t };
            (Look::Run(front), fade_of_run(t))
        } else if still {
            (Look::Still, 0.7)
        } else if s.showcase && !s.playing {
            self.ears = None;
            self.clock_secs += dt;
            self.flow.rest(self.clock_secs, dt);
            (Look::Music(&self.flow), 1.0)
        } else {
            let heard = if let Some(at) = self.sample.filter(|_| !s.playing) {
                made_up(secs(now, at))
            } else {
                // Without ears, every part follows how loud it is.
                let ears = self.ears.get_or_insert_with(Ears::open);
                ears.bands().unwrap_or_else(|| [self.meter.peak().unwrap_or(0.0); BANDS])
            };
            let before = self.flow.levels;
            self.flow.step(heard, dt);
            if self.flow.levels.iter().zip(before).any(|(now, was)| now - was > 0.015) {
                self.rose = Some(now);
            }
            (Look::Music(&self.flow), 1.0)
        };
        self.flowing = run.is_none();
        if run.is_some() || still {
            self.ears = None; // nobody needs them
        }
        let alpha = (opacity * ease(self.shown) * strength(&s) * 255.0).round() as u8;
        if let Some(field) = &mut self.field {
            let ink = ink(&self.colors);
            field.reach = ease_between(self.reach);
            field.light(&look, &ink);
            // Without animation the same picture mostly still fits.
            let looks = (self.colors, self.reach);
            let before = std::mem::replace(&mut self.drawn, (still && run.is_none()).then_some(looks));
            let same = before.is_some() && before == self.drawn;
            for strip in &mut self.strips {
                if !same || strip.alpha.is_none() {
                    strip.paint(field);
                }
                strip.show(self.notch, alpha);
            }
        }
        drop(old);
        let quick =
            run.is_some_and(|t| t < RUN_SECS + 0.05 && !still) || self.rose.is_some_and(|at| secs(now, at) < 0.08);
        clock.set(if quick { 1 } else { 2 });
    }

    fn stop(&mut self) {
        if let Some(c) = &self.clock {
            c.set(0);
        }
        self.strips.clear(); // windows and pictures
        self.field = None;
        self.stale = true;
        self.shown = 0.0;
        self.flowing = false;
        self.due = None;
        self.ears = None;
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

/// A song that isn't playing, for showing the glow without music.
pub fn made_up(t: f32) -> [f32; BANDS] {
    std::array::from_fn(|b| (-((t + b as f32 * 0.37) % (0.5 + 0.17 * b as f32)) * 5.0).exp())
}

fn secs(now: Instant, at: Instant) -> f32 {
    now.saturating_duration_since(at).as_secs_f32()
}

fn reach(s: &Scene) -> f32 {
    if s.small {
        SMALL
    } else {
        1.0
    }
}

/// Starts and ends the way between the two sizes softly.
fn ease_between(reach: f32) -> f32 {
    lerp(SMALL, 1.0, ease(clamp01((reach - SMALL) / (1.0 - SMALL))))
}

/// How visible a new song's light still is, this many seconds into it.
fn fade_of_run(t: f32) -> f32 {
    1.0 - ease(clamp01((t - RUN_SECS - STAY_SECS) / FADE_SECS))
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
    Music(&'a Flow),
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
    /// Where it is on the way round the screen (0 to 1), and how close to a
    /// corner (1 right in it).
    place: f32,
    corner: f32,
    /// This frame: 256 over the height (as a fraction), how bright, and its
    /// color.
    slope: u32,
    gain: u32,
    color: [u32; 3],
}

/// The light on one screen. Worked out in cells of two logical pixels, which is
/// as coarse as it can be without the soft light showing it.
struct Field {
    cell: i32,
    w: i32,
    h: i32,
    /// How far the light can reach in, how far it could with all its room, how
    /// much of that there is, and how much it uses now.
    deep: i32,
    full: f32,
    room: f32,
    reach: f32,
    style: i32,
    /// Cells per logical pixel.
    k: f32,
    /// Top, bottom, left, right, and how far in each is lit this frame.
    edges: [Vec<Line>; 4],
    lit: [i32; 4],
    profile: [u32; 257],
    grain: Vec<u8>,
}

impl Field {
    fn new(s: &Scene, room: f32) -> Self {
        let m = &s.monitor;
        let cell = ((s.k * 2.0) as i32).clamp(1, 4);
        let (w, h) = ((m.right - m.left + cell - 1) / cell, (m.bottom - m.top + cell - 1) / cell);
        let k = s.k / cell as f32;
        let full = (lerp(80.0, 230.0, s.strength as f32 / 100.0) * k).clamp(1.0, (w.min(h) as f32 / 3.0).max(1.0));
        let deep = (full * room).ceil() as i32;
        // The middle of the notch, and whether it sits in the lower half.
        let x0 = (((s.bar.left + s.bar.right) / 2 - m.left) / cell).clamp(0, w) as f32;
        let flip = (s.bar.top + s.bar.bottom) / 2 > (m.top + m.bottom) / 2;
        let (fw, fh) = (w as f32, h as f32);
        // `at`: along its edge, `len` long. `before`: the way round up to there.
        let line = |way: f32, before: f32, at: f32, len: f32| Line {
            way,
            place: before / (2.0 * (fw + fh)),
            corner: (-(at.min(len - at) / (170.0 * k)).powi(2)).exp(),
            ..Default::default()
        };
        let near = |x: f32| (x - x0).abs();
        let far = |x: f32| (x0 + x).min(fw - x0 + fw - x) + fh;
        let across = |way: &dyn Fn(f32) -> f32, before: &dyn Fn(f32) -> f32| -> Vec<Line> {
            (0..w).map(|x| x as f32 + 0.5).map(|x| line(way(x), before(x), x, fw)).collect()
        };
        let down = |start: f32, before: &dyn Fn(f32) -> f32| -> Vec<Line> {
            let way = |y: f32| start + if flip { fh - y } else { y };
            (0..h).map(|y| y as f32 + 0.5).map(|y| line(way(y), before(y), y, fh)).collect()
        };
        let (up, low): (&dyn Fn(f32) -> f32, &dyn Fn(f32) -> f32) = if flip { (&far, &near) } else { (&near, &far) };
        let edges = [
            across(up, &|x| x),
            across(low, &|x| fw + fh + fw - x),
            down(x0, &|y| 2.0 * fw + fh + fh - y),
            down(fw - x0, &|y| fw + y),
        ];
        Field {
            cell,
            w,
            h,
            deep,
            full,
            room,
            reach: room,
            style: s.style,
            k,
            edges,
            lit: [deep; 4],
            profile: profile(),
            grain: grain(),
        }
    }

    /// Sets the light of every line for this frame.
    fn light(&mut self, look: &Look, ink: &[[u32; 3]]) {
        let (most, k, longest) = (self.deep as f32, self.k, (self.w * 2 + self.h) as f32);
        let full = self.full * self.reach;
        let run = |t: f32, way: f32| {
            let soft = 420.0 * k;
            let p = clamp01(t / RUN_SECS);
            let d = ease(p) * (longest + soft) - way;
            let head = (-((d - soft * 0.7) / (soft * 0.6)).powi(2)).exp() * (1.0 - clamp01((p - 0.7) / 0.3));
            ease(clamp01(d / soft)) * (0.64 + 0.36 * head)
        };
        let notch = self.style == NOTCH;
        let share = |way: f32| if notch { reach_of_notch(way / k) } else { 1.0 };
        for (lines, lit) in self.edges.iter_mut().zip(&mut self.lit) {
            let mut tallest = 0.0f32;
            for l in lines {
                let (height, gain, lean) = match look {
                    Look::Music(flow) => {
                        let v = clamp01(flow.push(l.place) + l.corner * 0.12);
                        (lerp(0.24, 1.0, v), lerp(0.36, 1.0, v), flow.turn + v * 0.16)
                    }
                    Look::Still => (0.8, 1.0, 0.0),
                    Look::Run(t) => (0.8, run(*t, l.way), 0.0),
                };
                let share = share(l.way);
                let height = (full * height * lerp(0.3, 1.0, share)).clamp(1.0, most);
                l.slope = (65_536.0 / height) as u32;
                l.gain = (gain * share * 256.0) as u32;
                // The colors go once round the screen. They turn with the music
                // and lean on where it is strong.
                let hue = ((l.place + lean) * INK as f32) as usize;
                l.color = ink[hue & (INK - 1)];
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
    fn paint(&self, out: &mut [u32], at: (i32, i32), w: usize) {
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
            let grain = &self.grain[(cy as usize & 63) * 64..][..64];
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
                            let light = la + ((ls as u64 * (65_280 - la) as u64) / 65_280) as u32;
                            let color = std::array::from_fn(|i| {
                                let sum = l.color[i] as u64 * la as u64 + side.color[i] as u64 * ls as u64;
                                (sum / (la + ls) as u64) as u32
                            });
                            pixel(light, &color, grain(x))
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

    fn paint(&mut self, field: &Field) {
        let w = self.size.cx as usize;
        let out = unsafe {
            let _ = GdiFlush();
            std::slice::from_raw_parts_mut(self.bits, w * self.size.cy as usize)
        };
        field.paint(out, self.from, w);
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
/// song's light, or the music at this moment. For the tour's small screen.
pub fn picture(s: &Scene, t: Option<f32>, flow: &Flow) -> Vec<u8> {
    let (w, h) = (s.monitor.right - s.monitor.left, s.monitor.bottom - s.monitor.top);
    let mut f = Field::new(s, reach(s));
    f.light(&t.map_or(Look::Music(flow), Look::Run), &ink(&s.colors));
    let mut out = vec![0u32; (w * h) as usize];
    f.paint(&mut out, (0, 0), w as usize);
    let fade = t.map_or(1.0, fade_of_run);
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
            song: 1,
            colors: [[1.0, 0.2, 0.1], [0.1, 0.9, 0.3], [0.2, 0.3, 1.0]],
            ..Default::default()
        }
    }

    /// The flow after `frames` of these loudnesses.
    fn heard(peaks: &[f32; BANDS], frames: usize) -> Flow {
        let mut f = Flow::new(5);
        // One loud moment first, for the rest to be measured against.
        f.step([1.0; BANDS], 1.0 / 30.0);
        (0..frames).for_each(|_| f.step(*peaks, 1.0 / 30.0));
        f
    }

    fn painted(s: &Scene, look: &Look) -> Vec<u32> {
        let mut f = Field::new(s, reach(s));
        f.light(look, &ink(&s.colors));
        let mut out = vec![0; 961 * 601];
        f.paint(&mut out, (0, 0), 961);
        out
    }

    #[test]
    fn strips_show_exactly_the_whole_picture() {
        // So nothing is cut off at a strip's end, and the corners fit.
        for k in [1.0, 1.5, 2.0, 3.0] {
            for style in [AROUND, NOTCH, SONGS] {
                let s = scene(style, 300, 0, k);
                let flow = heard(&[1.0, 0.4, 0.8, 0.2, 0.9, 0.5], 60);
                let look = Look::Music(&flow);
                let whole = painted(&s, &look);
                let mut f = Field::new(&s, reach(&s));
                f.light(&look, &ink(&s.colors));
                let mut seen = vec![0; whole.len()];
                for (x, y, w, h) in f.rects() {
                    let (x, y) = (x * f.cell, y * f.cell);
                    let (w, h) = ((w * f.cell).min(961 - x) as usize, (h * f.cell).min(601 - y) as usize);
                    let mut out = vec![0; w * h];
                    f.paint(&mut out, (x, y), w);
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
        // Neighbors look alike everywhere, also in the corners.
        for frames in [20, 400] {
            let flow = heard(&[1.0, 0.1, 0.8, 0.2, 0.9, 0.0], frames);
            for style in [AROUND, NOTCH] {
                for x in [480, 0] {
                    let out = painted(&scene(style, x, 0, 1.0), &Look::Music(&flow));
                    let part = |p: u32, i: u32| (p >> (8 * i) & 255) as i32;
                    for y in 0..600 {
                        for x in 0..960 {
                            let p = out[y * 961 + x];
                            for q in [out[y * 961 + x + 1], out[(y + 1) * 961 + x]] {
                                assert!((0..4).all(|i| (part(p, i) - part(q, i)).abs() < 20), "{style} at {x},{y}");
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn no_corner_is_ever_empty() {
        // Whatever plays, and wherever the parts have drifted.
        let s = scene(AROUND, 480, 0, 1.0);
        for only in 0..BANDS {
            let peaks = std::array::from_fn(|b| if b == only { 0.8 } else { 0.0 });
            for frames in [30, 300, 900] {
                let out = painted(&s, &Look::Music(&heard(&peaks, frames)));
                let light = |x: usize, y: usize| out[y * 961 + x] >> 24;
                let middle = light(480, 6).min(light(6, 300));
                for (x, y) in [(6, 6), (954, 6), (6, 594), (954, 594)] {
                    assert!(light(x, y) > 110 && light(x, y) + 20 > middle, "{only} at {x},{y}");
                }
            }
        }
    }

    #[test]
    fn the_same_beat_never_looks_the_same() {
        // A machine playing one bar over and over: compare where the light stands.
        let mut f = Flow::new(5);
        let mut bars = Vec::new();
        for i in 0..1800 {
            let beat = (-(i % 60) as f32 / 30.0 * 5.0).exp();
            f.step([beat, beat * 0.8, 0.5, beat, 0.4, beat * 0.6], 1.0 / 30.0);
            if i % 60 == 8 && i > 300 {
                bars.push((0..100).map(|p| f.push(p as f32 / 100.0)).collect::<Vec<_>>());
            }
        }
        for (i, a) in bars.iter().enumerate() {
            for b in &bars[i + 3..] {
                let most = a.iter().zip(b).map(|(x, y)| (x - y).abs()).fold(0.0, f32::max);
                assert!(most > 0.05, "{most}");
            }
            if i + 4 >= bars.len() {
                break;
            }
        }
    }

    #[test]
    fn swells_with_the_music() {
        let s = scene(AROUND, 480, 0, 1.0);
        let sum = |hit: f32| -> u64 {
            painted(&s, &Look::Music(&heard(&[hit; BANDS], 90))).iter().map(|p| (p >> 24) as u64).sum()
        };
        assert!(sum(1.0) > sum(0.0) * 3, "{} {}", sum(1.0), sum(0.0));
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

    /// Runs the glow for a while, beside the screen, and returns the least and the
    /// most it showed.
    fn live(e: &mut Edge, ms: u64) -> (f32, f32) {
        let (until, mut seen) = (Instant::now() + std::time::Duration::from_millis(ms), (1.0f32, 0.0f32));
        while Instant::now() < until {
            std::thread::sleep(std::time::Duration::from_millis(15));
            e.frame();
            seen = (seen.0.min(e.shown), seen.1.max(e.shown));
        }
        seen
    }

    fn beside(style: i32, song: u64, playing: bool) -> Scene {
        let mut s = scene(style, 480, 0, 1.0);
        (s.song, s.playing) = (song, playing);
        for r in [&mut s.monitor, &mut s.bar] {
            (r.left, r.right) = (r.left - 20_000, r.right - 20_000);
        }
        s
    }

    #[test]
    fn stays_through_a_song_change_and_leaves_slowly_after_the_music() {
        let mut e = Edge::new(HWND::default());
        e.sync(beside(AROUND, 1, true));
        live(&mut e, 1200);
        assert_eq!(e.shown, 1.0);
        // Between two songs the player says nothing plays.
        e.sync(beside(AROUND, 1, false));
        assert_eq!(live(&mut e, 700).0, 1.0);
        e.sync(beside(AROUND, 2, true));
        assert_eq!(live(&mut e, 200).0, 1.0);
        // Really over: it holds, fades, and is gone.
        e.sync(beside(AROUND, 2, false));
        live(&mut e, 2400);
        assert!(e.shown > 0.2 && e.shown < 0.9, "{}", e.shown);
        live(&mut e, 1500);
        assert!(e.shown == 0.0 && e.strips.is_empty() && e.ears.is_none());
    }

    #[test]
    fn a_music_app_that_fills_the_screen_glows_without_music() {
        let mut e = Edge::new(HWND::default());
        let mut s = beside(AROUND, 1, false);
        s.showcase = true;
        e.sync(s);
        live(&mut e, 1200);
        assert!(e.shown == 1.0 && e.ears.is_none(), "nothing to listen to");
        assert!(e.flow.levels.iter().any(|l| *l > 0.1));
        // Back to another window, with the glow off in Settings.
        e.sync(beside(OFF, 1, false));
        live(&mut e, 900);
        assert!(e.shown > 0.2 && e.shown < 0.9, "{}", e.shown);
        live(&mut e, 1300);
        assert!(e.shown == 0.0 && e.strips.is_empty());
    }

    #[test]
    fn makes_room_for_a_window_that_fills_the_screen() {
        let mut e = Edge::new(HWND::default());
        e.sync(beside(AROUND, 1, true));
        live(&mut e, 1100);
        let deep = |e: &Edge| e.field.as_ref().unwrap().deep;
        let wide = deep(&e);
        let mut s = beside(AROUND, 1, true);
        s.small = true;
        e.sync(s);
        // On the way there it never leaves, and ends in smaller strips.
        assert_eq!(live(&mut e, 400).0, 1.0);
        assert!(e.reach > SMALL && e.reach < 1.0 && deep(&e) == wide);
        assert_eq!(live(&mut e, 800).0, 1.0);
        assert!(e.reach == SMALL && deep(&e) < wide / 2);
        // And back.
        e.sync(beside(AROUND, 1, true));
        assert_eq!(live(&mut e, 1200).0, 1.0);
        assert!(e.reach == 1.0 && deep(&e) == wide);
    }

    #[test]
    fn a_new_song_waits_for_its_cover_but_not_long() {
        let mut e = Edge::new(HWND::default());
        let mut s = beside(SONGS, 1, true);
        s.cover_due = true;
        e.sync(s);
        live(&mut e, 400);
        assert!(e.run.is_none());
        live(&mut e, 700);
        assert!(e.run.is_some() && !e.strips.is_empty());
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
