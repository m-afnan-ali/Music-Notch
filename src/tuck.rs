//! Decides when the notch tucks into a thin strip, and when a resting pointer
//! wakes it again.
//!
//! The notch tucks while the first real window under its closed bar is
//! maximized or fills one side of a split screen. Nothing here polls windows: hooks say when to look again, and
//! only the thread that can change the answer is listened to closely. A tucked
//! strip lets the mouse through, so the pointer is read on a timer instead.

use std::{
    ffi::c_void,
    sync::{
        atomic::{AtomicBool, AtomicIsize, Ordering},
        OnceLock,
    },
    time::{Duration, Instant},
};

use windows::{
    core::{s, w, BOOL},
    Win32::{
        Foundation::{COLORREF, HWND, LPARAM, POINT, RECT, WPARAM},
        Graphics::{
            Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS},
            Gdi::{GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST},
        },
        System::{
            LibraryLoader::{GetModuleHandleW, GetProcAddress},
            Threading::GetCurrentProcessId,
        },
        UI::{
            Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK},
            Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON, VK_MBUTTON, VK_RBUTTON, VK_XBUTTON1, VK_XBUTTON2},
            WindowsAndMessaging::*,
        },
    },
};

use crate::config::Config;

/// Wait this long after a window event before looking, so a window drag causes
/// at most ten checks a second.
pub const SETTLE_MS: u32 = 100;
/// A docked window has to stay this long before the notch tucks.
const ARRIVE: Duration = Duration::from_millis(600);

// ------------------------------------------------------------- window check

/// What matters about one top-level window.
#[derive(Clone, Copy, Default)]
struct Facts {
    /// What you see of it, without the invisible resize borders.
    rect: RECT,
    /// Maximized, snapped, or as high as the screen: it stays where it is, with
    /// its tabs or title under the notch.
    docked: bool,
    minimized: bool,
    /// Hidden by Windows: another virtual desktop, a suspended app.
    cloaked: bool,
    ours: bool,
    shell: bool,
    tool: bool,
    /// Click-through or fully transparent overlay.
    ghostly: bool,
    /// Menu, tooltip or tab preview that belongs to another window.
    popup: bool,
}

impl Facts {
    fn counts(&self) -> bool {
        !(self.minimized || self.cloaked || self.ours || self.shell || self.tool || self.ghostly || self.popup)
    }
}

/// The part both rectangles share, if any.
fn intersect(a: &RECT, b: &RECT) -> Option<RECT> {
    let r = RECT {
        left: a.left.max(b.left),
        top: a.top.max(b.top),
        right: a.right.min(b.right),
        bottom: a.bottom.min(b.bottom),
    };
    (r.left < r.right && r.top < r.bottom).then_some(r)
}

/// First window (topmost first) that counts and lies under `bar` on `monitor`.
fn under<T>(bar: &RECT, monitor: &RECT, windows: impl IntoIterator<Item = (T, Facts)>) -> Option<(T, Facts)> {
    let bar = intersect(bar, monitor)?;
    windows.into_iter().find(|(_, f)| f.counts() && intersect(&f.rect, &bar).is_some())
}

/// Reads the facts of a visible window. None of these calls send the window a
/// message, so a hung app can't block us, and all of them work on apps that
/// run as administrator.
fn facts(hwnd: HWND) -> Option<Facts> {
    unsafe {
        if !IsWindowVisible(hwnd).as_bool() {
            return None;
        }
        let ex = WINDOW_EX_STYLE(GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32);
        let style = WINDOW_STYLE(GetWindowLongPtrW(hwnd, GWL_STYLE) as u32);
        let mut pid = 0;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        let mut f = Facts {
            minimized: IsIconic(hwnd).as_bool(),
            ours: pid == GetCurrentProcessId(),
            tool: ex.contains(WS_EX_TOOLWINDOW),
            ghostly: ex.contains(WS_EX_LAYERED) && (ex.contains(WS_EX_TRANSPARENT) || invisible(hwnd)),
            popup: !style.contains(WS_CAPTION) && GetWindow(hwnd, GW_OWNER).is_ok_and(|o| !o.is_invalid()),
            ..Default::default()
        };
        if !f.counts() {
            return None; // skip the slower calls
        }
        let mut cloaked = 0u32;
        let _ = DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, &mut cloaked as *mut _ as *mut c_void, 4);
        f.cloaked = cloaked != 0;
        f.shell = is_shell(hwnd);
        let size = size_of::<RECT>() as u32;
        if DwmGetWindowAttribute(hwnd, DWMWA_EXTENDED_FRAME_BOUNDS, &mut f.rect as *mut _ as *mut c_void, size).is_err()
        {
            GetWindowRect(hwnd, &mut f.rect).ok()?;
        }
        let zoomed = IsZoomed(hwnd).as_bool();
        let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        let known = GetMonitorInfoW(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST), &mut mi).as_bool();
        f.docked = zoomed || snapped(hwnd) || (known && full_height(&f.rect, &mi.rcWork));
        if zoomed && known {
            // Maximized windows can stick out a few pixels onto the next screen.
            f.rect = intersect(&f.rect, &mi.rcMonitor)?;
        }
        Some(f)
    }
}

/// Whether a window is maximized or fills a side of a split screen.
pub fn is_docked(hwnd: HWND) -> bool {
    facts(hwnd).is_some_and(|f| f.counts() && f.docked)
}

/// Placed on a part of the screen by Windows (Win+arrows, snap layouts). Before
/// Windows 10 1903 it can't be asked, so the function is looked up.
fn snapped(hwnd: HWND) -> bool {
    type IsArranged = unsafe extern "system" fn(HWND) -> BOOL;
    static ASK: OnceLock<Option<IsArranged>> = OnceLock::new();
    let ask = ASK.get_or_init(|| unsafe {
        let user32 = GetModuleHandleW(w!("user32.dll")).ok()?;
        let f = GetProcAddress(user32, s!("IsWindowArranged"))?;
        Some(std::mem::transmute::<unsafe extern "system" fn() -> isize, IsArranged>(f))
    });
    ask.is_some_and(|f| unsafe { f(hwnd) }.as_bool())
}

/// From the top of the usable screen to its bottom, as other window managers
/// place windows side by side.
fn full_height(r: &RECT, work: &RECT) -> bool {
    work.bottom > work.top && r.top <= work.top + 2 && r.bottom >= work.bottom - 2
}

/// A layered window whose overall opacity is 0.
fn invisible(hwnd: HWND) -> bool {
    let (mut key, mut alpha, mut flags) = (COLORREF(0), 255u8, LAYERED_WINDOW_ATTRIBUTES_FLAGS(0));
    unsafe { GetLayeredWindowAttributes(hwnd, Some(&mut key), Some(&mut alpha), Some(&mut flags)) }.is_ok()
        && flags.contains(LWA_ALPHA)
        && alpha == 0
}

/// Desktop, taskbars, Start, search, notifications and the tray overflow.
fn is_shell(hwnd: HWND) -> bool {
    let mut buf = [0u16; 64];
    let n = unsafe { GetClassNameW(hwnd, &mut buf) } as usize;
    let class = String::from_utf16_lossy(&buf[..n.min(buf.len())]);
    matches!(
        class.as_str(),
        "Progman"
            | "WorkerW"
            | "Shell_TrayWnd"
            | "Shell_SecondaryTrayWnd"
            | "Windows.UI.Core.CoreWindow"
            | "XamlExplorerHostIslandWindow"
            | "TopLevelWindowForOverflowXamlIsland"
            | "NotifyIconOverflowWindow"
    )
}

/// All top-level windows, topmost first.
fn top_level() -> Vec<HWND> {
    unsafe extern "system" fn add(hwnd: HWND, list: LPARAM) -> BOOL {
        unsafe { (*(list.0 as *mut Vec<HWND>)).push(hwnd) };
        true.into()
    }
    let mut list: Vec<HWND> = Vec::with_capacity(512);
    let _ = unsafe { EnumWindows(Some(add), LPARAM(&mut list as *mut _ as isize)) };
    list
}

// ------------------------------------------------------------- change events

/// Window that gets `MSG` posted when windows changed.
static TARGET: AtomicIsize = AtomicIsize::new(0);
static MSG: AtomicIsize = AtomicIsize::new(0);
/// A message is on its way or the settle delay is running: don't post more.
static PENDING: AtomicBool = AtomicBool::new(false);

unsafe extern "system" fn on_change(
    _hook: HWINEVENTHOOK,
    _event: u32,
    hwnd: HWND,
    id_object: i32,
    id_child: i32,
    _thread: u32,
    _time: u32,
) {
    // Only whole windows: carets, scroll bars and controls also report moves.
    if id_object != OBJID_WINDOW.0 || id_child != 0 || PENDING.load(Ordering::Relaxed) {
        return;
    }
    let target = TARGET.load(Ordering::Relaxed);
    unsafe {
        if target != 0 && !hwnd.is_invalid() && GetAncestor(hwnd, GA_PARENT) == GetDesktopWindow() {
            let msg = MSG.load(Ordering::Relaxed) as u32;
            let sent = PostMessageW(Some(HWND(target as *mut _)), msg, WPARAM(0), LPARAM(0)).is_ok();
            PENDING.store(sent, Ordering::Relaxed);
        }
    }
}

fn hook(first: u32, last: u32, pid: u32, tid: u32) -> HWINEVENTHOOK {
    let flags = WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS;
    unsafe { SetWinEventHook(first, last, None, Some(on_change), pid, tid, flags) }
}

/// Hooks on the thread of one window.
#[derive(Default)]
struct ThreadHooks {
    tid: u32,
    hooks: [HWINEVENTHOOK; 2],
}

impl ThreadHooks {
    fn follow(&mut self, pid: u32, tid: u32) {
        if tid == self.tid {
            return;
        }
        unhook(&self.hooks);
        *self = Self::default();
        if tid != 0 {
            self.tid = tid;
            self.hooks = [
                hook(EVENT_OBJECT_SHOW, EVENT_OBJECT_HIDE, pid, tid),
                // Windows has no "maximized" or "snapped" event, only "moved". Asking for it
                // from every app would also wake us on every mouse move.
                hook(EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_LOCATIONCHANGE, pid, tid),
            ];
        }
    }
}

fn unhook(hooks: &[HWINEVENTHOOK]) {
    for h in hooks.iter().filter(|h| !h.is_invalid()) {
        let _ = unsafe { UnhookWinEvent(*h) };
    }
}

/// Tells the notch when to check the windows again, and does the check.
/// Keep one, on the thread with the message loop, and drop it when tucking is
/// off or the notch is hidden. `fullscreen::watch_foreground` reports changes
/// of the active window, so this doesn't.
pub struct Watch {
    everywhere: [HWINEVENTHOOK; 3],
    front: ThreadHooks,
    below: ThreadHooks,
}

impl Watch {
    /// Posts `msg` to `hwnd` when windows change. Answer it with a one-shot
    /// timer of `SETTLE_MS`, and call `check` when that fires.
    pub fn new(hwnd: HWND, msg: u32) -> Self {
        TARGET.store(hwnd.0 as isize, Ordering::Relaxed);
        MSG.store(msg as isize, Ordering::Relaxed);
        PENDING.store(false, Ordering::Relaxed);
        Self {
            // All rare, so these can listen to every app.
            everywhere: [
                hook(EVENT_SYSTEM_MOVESIZEEND, EVENT_SYSTEM_MOVESIZEEND, 0, 0),
                hook(EVENT_SYSTEM_MINIMIZESTART, EVENT_SYSTEM_MINIMIZEEND, 0, 0),
                hook(EVENT_OBJECT_CLOAKED, EVENT_OBJECT_UNCLOAKED, 0, 0),
            ],
            front: ThreadHooks::default(),
            below: ThreadHooks::default(),
        }
    }

    /// Whether the window under the closed bar is docked. Screen pixels.
    pub fn check(&mut self, bar: &RECT, monitor: &RECT) -> bool {
        // Before looking, so a change during the check causes another one.
        PENDING.store(false, Ordering::Relaxed);
        let thread = |hwnd: HWND| {
            let mut pid = 0;
            let tid = unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
            // Never 0 for the process: that would mean every app.
            if pid == 0 || pid == unsafe { GetCurrentProcessId() } {
                (0, 0)
            } else {
                (pid, tid)
            }
        };
        let (pid, front) = thread(unsafe { GetForegroundWindow() });
        self.front.follow(pid, front);
        let found = under(bar, monitor, top_level().into_iter().filter_map(|h| facts(h).map(|f| (h, f))));
        let (pid, tid) = found.map_or((0, 0), |(h, _)| thread(h));
        if tid == front {
            self.below.follow(0, 0);
        } else {
            self.below.follow(pid, tid);
        }
        found.is_some_and(|(_, f)| f.docked)
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        unhook(&self.everywhere);
        unhook(&self.front.hooks);
        unhook(&self.below.hooks);
    }
}

/// Tucks 600 ms after a docked window arrives, and untucks at once.
#[derive(Default)]
pub struct Cover {
    since: Option<Instant>,
}

impl Cover {
    /// The first check after not looking: that window was there already.
    pub fn start(&mut self, covered: bool, now: Instant) {
        self.since = covered.then(|| now.checked_sub(ARRIVE).unwrap_or(now));
    }

    /// Feed it every other result of `Watch::check`.
    pub fn set(&mut self, covered: bool, now: Instant) {
        self.since = covered.then(|| self.since.unwrap_or(now));
    }

    pub fn tucked(&self, now: Instant) -> bool {
        self.since.is_some_and(|t| now.duration_since(t) >= ARRIVE)
    }

    /// Time left until it tucks, if it's waiting to.
    pub fn wait(&self, now: Instant) -> Option<Duration> {
        let left = ARRIVE.saturating_sub(now.duration_since(self.since?));
        (!left.is_zero()).then_some(left)
    }
}

// ------------------------------------------------------------- resting pointer

/// Rest this long on the strip to get the bar back.
const REST: Duration = Duration::from_millis(250);
/// Stay this much longer to open the player.
const OPEN: Duration = Duration::from_millis(350);
/// Logical pixels a resting pointer may wander from where the rest began.
const SLOP: f32 = 4.0;
/// Pointer reads: while it moves or is on the strip, and while it lies still elsewhere.
const FAST_MS: u32 = 50;
const SLOW_MS: u32 = 200;
/// Still for this long before reading slowly.
const STILL: Duration = Duration::from_millis(500);

/// Whether the windows have to be watched: only while the notch can be seen or
/// is about to be.
pub fn wanted(cfg: &Config, hidden: bool, active: bool, shown: bool) -> bool {
    cfg.tuck && !hidden && (active || shown || !cfg.hide_when_idle)
}

#[derive(Clone, Copy)]
pub struct Pointer {
    pub x: i32,
    pub y: i32,
    /// A button is down, or was pressed since the last read.
    pub pressed: bool,
}

/// Reads the mouse without needing mouse messages. `None` on the lock screen.
pub fn pointer() -> Option<Pointer> {
    let mut p = POINT::default();
    let mut pressed = false;
    unsafe {
        // Read every button each time, so an old press is never reported later.
        for b in [VK_LBUTTON, VK_RBUTTON, VK_MBUTTON, VK_XBUTTON1, VK_XBUTTON2] {
            pressed |= GetAsyncKeyState(b.0 as i32) != 0;
        }
        GetCursorPos(&mut p).ok()?;
    }
    Some(Pointer { x: p.x, y: p.y, pressed })
}

/// Where the pointer is on the screen, without touching what `pointer` knows.
pub fn position() -> Option<(i32, i32)> {
    let mut p = POINT::default();
    unsafe { GetCursorPos(&mut p) }.ok().map(|_| (p.x, p.y))
}

/// Lets clicks and scrolling through the (layered) notch window, or stops that.
pub fn click_through(hwnd: HWND, on: bool) {
    unsafe {
        let old = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let bit = WS_EX_TRANSPARENT.0 as isize;
        let new = if on { old | bit } else { old & !bit };
        if new != old {
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, new);
        }
    }
    if on {
        let _ = pointer(); // forget presses from before
    }
}

#[derive(Debug, PartialEq, Clone, Copy)]
pub enum Step {
    /// Show the bar again and take the mouse back.
    Wake,
    /// Open as a normal hover does.
    Open,
    /// The pointer left the bar before it opened: start the usual leave delay.
    Left,
}

enum Stage {
    Away,
    Resting {
        from: (i32, i32),
        since: Instant,
    },
    /// Clicked: ignore the pointer until it has left.
    Cancelled,
    Awake {
        since: Instant,
    },
    Done,
}

/// Follows the pointer over a tucked strip. Make a new one each time the notch tucks.
pub struct Rest {
    stage: Stage,
    slop: f32,
    last: Option<(i32, i32)>,
    moved: Instant,
}

impl Rest {
    /// `k` is physical pixels per logical pixel.
    pub fn new(k: f32, now: Instant) -> Self {
        Self { stage: Stage::Away, slop: SLOP * k, last: None, moved: now }
    }

    /// Feed it a fresh `pointer()`. `wake` is the area around the strip and
    /// `bar` the closed bar, both in screen pixels.
    pub fn sample(&mut self, p: Option<Pointer>, wake: &RECT, bar: &RECT, now: Instant) -> Option<Step> {
        let at = p.map(|p| (p.x, p.y));
        if at != self.last {
            self.last = at;
            self.moved = now;
        }
        let on = |r: &RECT| at.is_some_and(|(x, y)| x >= r.left && x < r.right && y >= r.top && y < r.bottom);
        match self.stage {
            Stage::Done => None,
            Stage::Awake { .. } if !on(bar) => {
                self.stage = Stage::Done;
                Some(Step::Left)
            }
            Stage::Awake { since } if now.duration_since(since) >= OPEN => {
                self.stage = Stage::Done;
                Some(Step::Open)
            }
            Stage::Awake { .. } => None,
            _ => {
                let Some(p) = p.filter(|_| on(wake)) else {
                    self.stage = Stage::Away;
                    return None;
                };
                if p.pressed {
                    // Also when dragging something in: that isn't asking for the notch.
                    self.stage = Stage::Cancelled;
                }
                match self.stage {
                    Stage::Cancelled => {}
                    Stage::Resting { from, since } if self.near(from, &p) => {
                        if now.duration_since(since) >= REST {
                            self.stage = Stage::Awake { since: now };
                            return Some(Step::Wake);
                        }
                    }
                    _ => self.stage = Stage::Resting { from: (p.x, p.y), since: now },
                }
                None
            }
        }
    }

    fn near(&self, from: (i32, i32), p: &Pointer) -> bool {
        ((p.x - from.0) as f32).hypot((p.y - from.1) as f32) <= self.slop
    }

    /// Milliseconds until the next `sample`, or `None` once it's finished.
    pub fn next_ms(&self, now: Instant) -> Option<u32> {
        match self.stage {
            Stage::Done => None,
            Stage::Away | Stage::Cancelled if now.duration_since(self.moved) >= STILL => Some(SLOW_MS),
            _ => Some(FAST_MS),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MON: RECT = RECT { left: 0, top: 0, right: 1920, bottom: 1080 };
    const BAR: RECT = RECT { left: 805, top: 0, right: 1115, bottom: 38 };
    const STRIP: RECT = RECT { left: 860, top: 0, right: 1060, bottom: 6 };

    fn maxed() -> Facts {
        Facts { rect: RECT { bottom: 1032, ..MON }, docked: true, ..Default::default() }
    }

    fn normal(left: i32, top: i32, right: i32, bottom: i32) -> Facts {
        Facts { rect: RECT { left, top, right, bottom }, ..Default::default() }
    }

    fn covered(list: &[Facts]) -> bool {
        under(&BAR, &MON, list.iter().map(|f| ((), *f))).is_some_and(|(_, f)| f.docked)
    }

    #[test]
    fn tucks_over_docked_windows_only() {
        assert!(covered(&[maxed()]));
        assert!(!covered(&[]));
        assert!(!covered(&[normal(0, 0, 960, 700)])); // a loose window at the top
                                                      // Split screen: the notch lies over both halves, or just one.
        let half = |l, r| Facts { docked: true, ..normal(l, 0, r, 1032) };
        assert!(covered(&[half(0, 960), half(960, 1920)]));
        assert!(covered(&[half(960, 1920)]));
        assert!(!covered(&[normal(700, 10, 1300, 600), half(0, 960), half(960, 1920)]));
    }

    #[test]
    fn full_height_windows_count_as_docked() {
        let work = RECT { bottom: 1032, ..MON };
        assert!(full_height(&RECT { right: 960, bottom: 1032, ..MON }, &work));
        assert!(full_height(&RECT { top: -8, right: 960, bottom: 1040, ..MON }, &work));
        assert!(!full_height(&RECT { top: 10, right: 960, bottom: 1032, ..MON }, &work));
        assert!(!full_height(&RECT { right: 960, bottom: 900, ..MON }, &work));
    }

    #[test]
    fn first_window_under_the_bar_decides() {
        assert!(!covered(&[normal(700, 10, 1300, 600), maxed()]));
        assert!(covered(&[maxed(), normal(700, 10, 1300, 600)]));
        // Beside or just below the bar: not under it.
        assert!(covered(&[normal(0, 0, 805, 600), normal(700, 38, 1300, 600), maxed()]));
    }

    #[test]
    fn windows_that_do_not_count_are_skipped() {
        let over = normal(700, 0, 1300, 600);
        let skipped = [
            Facts { minimized: true, ..over },
            Facts { cloaked: true, ..over },
            Facts { ours: true, ..over },
            Facts { shell: true, ..over },
            Facts { tool: true, ..over },
            Facts { ghostly: true, ..over },
            Facts { popup: true, ..over },
        ];
        for f in skipped {
            assert!(covered(&[f, maxed()]));
            assert!(!covered(&[Facts { docked: true, ..f }]));
        }
    }

    #[test]
    fn other_screens_do_not_count() {
        let right = RECT { left: 1920, right: 3840, ..MON };
        assert!(!covered(&[Facts { rect: right, ..maxed() }]));
        // A bar hanging over the screen's edge only counts on its own screen.
        let bar = RECT { left: 1800, right: 2110, ..BAR };
        assert!(under(&bar, &MON, [((), Facts { rect: right, ..maxed() })]).is_none());
        assert!(under(&bar, &right, [((), Facts { rect: right, ..maxed() })]).is_some());
    }

    #[test]
    fn cover_waits_to_tuck_but_not_to_untuck() {
        let t = Instant::now();
        let ms = |n| t + Duration::from_millis(n);
        let mut c = Cover::default();
        assert_eq!(c.wait(t), None);
        c.set(true, t);
        c.set(true, ms(300)); // checked again: the wait goes on
        assert!(!c.tucked(ms(599)));
        assert_eq!(c.wait(ms(400)), Some(Duration::from_millis(200)));
        assert!(c.tucked(ms(600)));
        assert_eq!(c.wait(ms(600)), None);
        c.set(false, ms(700));
        assert!(!c.tucked(ms(700)));
        c.set(true, ms(800)); // starts over
        assert!(!c.tucked(ms(1300)));
        c.start(true, ms(1300)); // it was there before we looked
        assert!(c.tucked(ms(1300)));
    }

    #[test]
    fn windows_are_watched_only_when_it_matters() {
        let mut c = Config::default();
        assert!(wanted(&c, false, false, false)); // gone over a docked window: has to come back
        assert!(!wanted(&c, true, true, true));
        c.hide_when_idle = true;
        assert!(wanted(&c, false, true, false) && wanted(&c, false, false, true));
        assert!(!wanted(&c, false, false, false));
        c.tuck = false;
        assert!(!wanted(&c, false, true, true));
    }

    /// Runs (ms, x, y, pressed) samples and returns each step with its time.
    fn run(k: f32, samples: &[(u64, i32, i32, bool)]) -> Vec<(u64, Step)> {
        let t = Instant::now();
        let mut r = Rest::new(k, t);
        let step = |&(ms, x, y, pressed): &(u64, i32, i32, bool)| {
            let now = t + Duration::from_millis(ms);
            r.sample(Some(Pointer { x, y, pressed }), &STRIP, &BAR, now).map(|s| (ms, s))
        };
        samples.iter().filter_map(step).collect()
    }

    #[test]
    fn resting_wakes_then_opens() {
        let steps = run(
            1.0,
            &[
                (0, 900, 3, false),
                (249, 900, 3, false),
                (250, 900, 3, false),
                (599, 900, 3, false),
                (600, 950, 30, false),
                (2000, 900, 3, false),
            ],
        );
        assert_eq!(steps, [(250, Step::Wake), (600, Step::Open)]);
    }

    #[test]
    fn small_moves_are_still_a_rest() {
        assert_eq!(run(1.0, &[(0, 900, 1, false), (100, 904, 1, false), (250, 896, 1, false)]), [(250, Step::Wake)]);
        // The limit follows the screen's scaling.
        assert_eq!(run(2.0, &[(0, 900, 1, false), (250, 908, 1, false)]), [(250, Step::Wake)]);
    }

    #[test]
    fn moving_further_starts_the_wait_again() {
        let steps = run(1.0, &[(0, 900, 3, false), (200, 905, 3, false), (250, 905, 3, false), (450, 905, 3, false)]);
        assert_eq!(steps, [(450, Step::Wake)]);
        // Slow drift counts from where the rest began, not from the last read.
        let drift: Vec<_> = (0..20).map(|i| (i * 50, 900 + i as i32 * 2, 3, false)).collect();
        assert_eq!(run(1.0, &drift), []);
    }

    #[test]
    fn a_quick_pass_is_ignored() {
        let pass: Vec<_> = (0..8).map(|i| (i * 50, 840 + i as i32 * 30, 3, false)).collect();
        assert_eq!(run(1.0, &pass), []);
        // Two short visits don't add up.
        let twice = [
            (0, 900, 3, false),
            (200, 900, 3, false),
            (220, 900, 50, false),
            (240, 900, 3, false),
            (480, 900, 3, false),
        ];
        assert_eq!(run(1.0, &twice), []);
    }

    #[test]
    fn a_click_cancels_until_the_pointer_has_left() {
        let mut s = vec![(0, 900, 3, false), (100, 900, 3, true), (150, 900, 3, false), (5000, 950, 3, false)];
        assert_eq!(run(1.0, &s), []);
        s.extend([(5050, 900, 60, false), (5100, 900, 3, false), (5350, 900, 3, false)]);
        assert_eq!(run(1.0, &s), [(5350, Step::Wake)]);
        // A click elsewhere changes nothing.
        assert_eq!(run(1.0, &[(0, 900, 60, true), (50, 900, 3, false), (300, 900, 3, false)]), [(300, Step::Wake)]);
    }

    #[test]
    fn leaving_the_bar_before_it_opens() {
        let steps = run(1.0, &[(0, 900, 3, false), (250, 900, 3, false), (400, 900, 60, false), (700, 900, 3, false)]);
        assert_eq!(steps, [(250, Step::Wake), (400, Step::Left)]);
    }

    #[test]
    fn reads_slowly_only_while_the_pointer_lies_still_elsewhere() {
        let t = Instant::now();
        let ms = |n| t + Duration::from_millis(n);
        let mut r = Rest::new(1.0, t);
        let at = |x, y| Some(Pointer { x, y, pressed: false });
        r.sample(at(10, 500), &STRIP, &BAR, t);
        assert_eq!(r.next_ms(ms(499)), Some(FAST_MS));
        assert_eq!(r.next_ms(ms(500)), Some(SLOW_MS));
        r.sample(at(11, 500), &STRIP, &BAR, ms(700));
        assert_eq!(r.next_ms(ms(700)), Some(FAST_MS));
        r.sample(at(900, 3), &STRIP, &BAR, ms(800));
        assert_eq!(r.next_ms(ms(1400)), Some(FAST_MS)); // resting
        r.sample(at(900, 3), &STRIP, &BAR, ms(1400));
        r.sample(at(900, 3), &STRIP, &BAR, ms(1800));
        assert_eq!(r.next_ms(ms(1800)), None);
        // No pointer (lock screen) is the same as away.
        assert_eq!(Rest::new(1.0, t).sample(None, &STRIP, &BAR, t), None);
    }
}
