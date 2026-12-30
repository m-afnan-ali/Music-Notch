//! Music Notch - a tiny, notch-style "now playing" widget for Windows.

#![windows_subsystem = "windows"]

mod anim;
mod apps;
mod audio;
mod change;
mod clock;
mod config;
mod cover;
mod edge;
mod fullscreen;
mod gfx;
mod hints;
mod hotkey;
mod media;
mod notch;
mod panel;
#[cfg(feature = "dev")]
mod record;
mod settings;
mod strip;
mod tour;
mod tuck;
mod volume;
mod wave;

use std::cell::RefCell;

use windows::{
    core::*,
    Win32::Foundation::*,
    Win32::Graphics::Gdi::{
        BeginPaint, EndPaint, MonitorFromWindow, ScreenToClient, MONITOR_DEFAULTTONEAREST, PAINTSTRUCT,
    },
    Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED},
    Win32::System::LibraryLoader::{
        GetModuleHandleW, GetProcAddress, LoadLibraryExW, SetDefaultDllDirectories, SetDllDirectoryW,
        LOAD_LIBRARY_SEARCH_SYSTEM32,
    },
    Win32::System::ProcessStatus::K32EmptyWorkingSet,
    Win32::System::Threading::{CreateMutexW, GetCurrentProcess},
    Win32::UI::HiDpi::{SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2},
    Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture},
    Win32::UI::Shell::*,
    Win32::UI::WindowsAndMessaging::*,
};

use config::{autostart, Config};
use gfx::Gfx;
use media::Media;
use notch::{Hud, Notch};
use settings::{Action, SettingsWin, Sl};
use tour::{Tour, TourAction};
use volume::Volume;

const WM_MOUSELEAVE: u32 = 0x02A3;
const WM_APP_MEDIA: u32 = WM_APP + 1;
const WM_APP_TRAY: u32 = WM_APP + 2;
const WM_APP_FOREGROUND: u32 = WM_APP + 3;
/// A window moved, appeared or went away (see `tuck::Watch`).
const WM_APP_WINDOWS: u32 = WM_APP + 5;
const T_TOPMOST: usize = 2;
const T_SNAPSHOT: usize = 4;
/// Quick re-checks after the active window changes (games go fullscreen a moment later).
const T_FSCHECK: usize = 5;
/// One-shot: windows changed a moment ago, look at what's under the notch now.
const T_WINDOWS: usize = 7;

struct App {
    cfg: Config,
    gfx: Gfx,
    notch: Notch,
    edge: edge::Edge,
    /// Something full screen is in front on the notch's screen.
    covered: bool,
    /// One of the chosen music apps fills that screen.
    showcase: bool,
    /// The window in front there is maximized or in a split screen.
    docked: bool,
    /// Names the chosen apps run under, and the choice they were looked up for.
    music_names: (Vec<String>, Vec<String>),
    settings: Option<SettingsWin>,
    tour: Option<Tour>,
    media: Media,
    host: HWND,
    hinst: HINSTANCE,
    icon: HICON,
    taskbar_created: u32,
    snapshot: Option<String>,
    volume: Volume,
    fs_checks: u32,
    /// Watches the windows under the notch while it could tuck.
    watch: Option<tuck::Watch>,
    /// Games Windows has recognized (exe paths), refreshed every few minutes.
    games: std::collections::HashSet<String>,
    games_at: Option<std::time::Instant>,
    /// The last app in front that wasn't us (for "Always hide over ...").
    last_app: Option<String>,
    /// The player the user picked, or None to follow Windows.
    preferred: Option<String>,
    /// Sideways-scroll accumulator for switching players.
    hwheel: i32,
}

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
}

/// Runs `f` with the app state. Returns `None` if the state is already borrowed
/// (i.e. Windows re-entered our window procedure from inside another handler).
fn with_app<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    APP.with(|c| match c.try_borrow_mut() {
        Ok(mut g) => g.as_mut().map(f),
        Err(_) => None,
    })
}

fn xy(lp: LPARAM) -> (i32, i32) {
    ((lp.0 & 0xffff) as i16 as i32, ((lp.0 >> 16) & 0xffff) as i16 as i32)
}

fn main() {
    #[cfg(feature = "dev")]
    let snapshot = {
        let args: Vec<String> = std::env::args().collect();
        args.iter().position(|a| a == "--snapshot").and_then(|i| args.get(i + 1).cloned())
    };
    #[cfg(not(feature = "dev"))]
    let snapshot: Option<String> = None;

    unsafe {
        // Security first: any DLL loaded from now on comes from System32 only,
        // never from the exe's folder or the current directory.
        let _ = SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32);
        let _ = SetDllDirectoryW(w!(""));
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        // Single instance.
        let _mutex = CreateMutexW(None, true, w!("Local\\MusicNotch.SingleInstance"));
        if GetLastError() == ERROR_ALREADY_EXISTS && snapshot.is_none() {
            return;
        }
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        enable_dark_menus();
        anim::read_reduced();

        let hinst: HINSTANCE = GetModuleHandleW(None).map(|h| h.into()).unwrap_or_default();
        let icon = load_icon(hinst, 32);
        let cursor = LoadCursorW(None, IDC_ARROW).unwrap_or_default();

        let register = |name: PCWSTR, proc_: WNDPROC| {
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: proc_,
                hInstance: hinst,
                hIcon: icon,
                hIconSm: load_icon(hinst, 16),
                hCursor: cursor,
                lpszClassName: name,
                ..Default::default()
            };
            RegisterClassExW(&wc);
        };
        register(w!("MusicNotchHost"), Some(host_proc));
        register(w!("MusicNotchWindow"), Some(notch_proc));
        register(settings::CLASS, Some(settings_proc));
        register(tour::CLASS, Some(tour_proc));
        register(tour::PRACTICE_CLASS, Some(practice_proc));

        let Ok(host) = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            w!("MusicNotchHost"),
            w!("Music Notch"),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(hinst),
            None,
        ) else {
            return;
        };
        let Ok(hwnd) = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            w!("MusicNotchWindow"),
            w!("Music Notch"),
            WS_POPUP,
            0,
            0,
            1,
            1,
            None,
            None,
            Some(hinst),
            None,
        ) else {
            return;
        };

        let Ok(gfx) = Gfx::new() else { return };
        let cfg = Config::load();
        if snapshot.is_none() {
            autostart::repair();
        }
        let media = media::start(hwnd, WM_APP_MEDIA, cfg.followed());
        let mut notch = Notch::new(hwnd);
        notch.reposition(&cfg);
        notch.update_targets(&cfg);
        notch.render(&gfx, &cfg);
        notch.sync_shown();
        SetTimer(Some(hwnd), T_TOPMOST, 1000, None);
        fullscreen::watch_foreground(hwnd, WM_APP_FOREGROUND);
        hotkey::register(host);

        let taskbar_created = RegisterWindowMessageW(w!("TaskbarCreated"));
        if snapshot.is_some() {
            SetTimer(Some(hwnd), T_SNAPSHOT, 2500, None);
        }

        APP.with(|c| {
            *c.borrow_mut() = Some(App {
                cfg,
                gfx,
                notch,
                edge: edge::Edge::new(hwnd),
                covered: false,
                showcase: false,
                docked: false,
                music_names: Default::default(),
                settings: None,
                tour: None,
                media,
                host,
                hinst,
                icon,
                taskbar_created,
                snapshot,
                volume: Volume::new(),
                fs_checks: 0,
                watch: None,
                games: Default::default(),
                games_at: None,
                last_app: None,
                preferred: None,
                hwheel: 0,
            })
        });
        with_app(|a| {
            if a.snapshot.is_none() {
                tray(a, NIM_ADD);
                watch_windows(a, a.notch.is_suppressed(), false);
            }
        });
        if std::env::args().any(|a| a == "--settings") {
            with_app(open_settings);
        }
        // First launch after install (or --tour): show the welcome tour.
        let want_tour = std::env::args().any(|a| a == "--tour");
        with_app(|a| {
            if a.snapshot.is_none() && (want_tour || !a.cfg.tour_done) {
                open_tour(a);
            }
        });

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        with_app(|a| {
            if a.snapshot.is_none() {
                tray(a, NIM_DELETE)
            }
        });
        APP.with(|c| c.borrow_mut().take());
    }
}

unsafe fn load_icon(hinst: HINSTANCE, size: i32) -> HICON {
    // Resource id 1 (MAKEINTRESOURCE). LR_SHARED: Windows owns the handle, so
    // reloading the icon (e.g. after Explorer restarts) never leaks.
    let id = PCWSTR(std::ptr::without_provenance(1));
    LoadImageW(Some(hinst), id, IMAGE_ICON, size, size, LR_DEFAULTCOLOR | LR_SHARED)
        .map(|h| HICON(h.0))
        .unwrap_or_default()
}

/// Opt in to dark context menus (undocumented uxtheme ordinals, safe no-op if missing).
unsafe fn enable_dark_menus() {
    // System32 only - never a uxtheme.dll planted next to the exe.
    let Ok(ux) = LoadLibraryExW(w!("uxtheme.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32) else { return };
    if let Some(f) = GetProcAddress(ux, PCSTR(135 as *const u8)) {
        let set_mode: extern "system" fn(i32) -> i32 = std::mem::transmute(f);
        set_mode(1); // AllowDark
    }
    if let Some(f) = GetProcAddress(ux, PCSTR(136 as *const u8)) {
        let flush: extern "system" fn() = std::mem::transmute(f);
        flush();
    }
}

unsafe fn tray(a: &App, op: NOTIFY_ICON_MESSAGE) {
    let mut nid = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: a.host,
        uID: 1,
        uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
        uCallbackMessage: WM_APP_TRAY,
        hIcon: load_icon(a.hinst, GetSystemMetrics(SM_CXSMICON)),
        ..Default::default()
    };
    if nid.hIcon.is_invalid() {
        nid.hIcon = a.icon;
    }
    for (d, s) in nid.szTip.iter_mut().zip("Music Notch".encode_utf16()) {
        *d = s;
    }
    let _ = Shell_NotifyIconW(op, &nid);
}

fn open_settings(a: &mut App) {
    if let Some(s) = &a.settings {
        s.ui.focus();
        return;
    }
    a.settings = SettingsWin::open(&a.cfg, a.hinst);
}

fn open_tour(a: &mut App) {
    if let Some(t) = &a.tour {
        t.ui.focus();
        return;
    }
    a.tour = Tour::open(&a.cfg, a.hinst);
}

/// Applies a choice made in the welcome tour.
fn apply_tour(a: &mut App, act: TourAction) {
    let close = match act {
        TourAction::None => false,
        TourAction::Done => true,
        TourAction::OpenSettings => {
            open_settings(a);
            true
        }
        TourAction::ChooseApps => {
            open_settings(a);
            if let Some(s) = a.settings.as_mut() {
                s.show_page(settings::APPS_PAGE);
                s.ui.invalidate();
            }
            false // the tour waits behind it
        }
        TourAction::Set(act) => {
            apply(a, act);
            if let Some(t) = &a.tour {
                t.ui.invalidate();
            }
            false
        }
        TourAction::ToggleStartup => {
            autostart::set(!autostart::enabled());
            let on = autostart::enabled();
            if let Some(t) = a.tour.as_mut() {
                t.set_startup(on);
            }
            if let Some(s) = a.settings.as_mut() {
                s.set_startup(on);
            }
            false
        }
        TourAction::Swipe => {
            if let Some(t) = a.tour.as_mut() {
                t.toggle_swipe(&mut a.cfg);
                save(a);
                refresh_notch(a);
            }
            false
        }
        TourAction::Style(row, act) => {
            apply(a, act);
            if a.tour.as_mut().is_some_and(|t| t.release_lock(&mut a.cfg)) {
                save(a);
                refresh_notch(a);
            }
            if let Some(t) = a.tour.as_mut() {
                t.restyle(&a.gfx, &a.cfg, row);
            }
            false
        }
    };
    if close {
        if let Some(t) = &a.tour {
            unsafe {
                // Posted, not destroyed here: WM_DESTROY needs the app state,
                // which is still borrowed at this point.
                let _ = PostMessageW(Some(t.ui.hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
        }
    }
}

/// Applies a change coming from the settings window.
fn apply(a: &mut App, act: Action) {
    match act {
        Action::None => return,
        Action::Slider(sl, v, done) => {
            match sl {
                Sl::X => a.cfg.x_off = v,
                Sl::Y => a.cfg.y_off = v,
                Sl::Scale => a.cfg.scale = v,
                Sl::Opacity => a.cfg.opacity = v,
                Sl::Edge => a.cfg.edge_strength = v,
            }
            if done {
                save(a);
            }
            if sl == Sl::Edge {
                sync_edge(a);
                if done || a.cfg.edge_glow != edge::SONGS {
                    a.edge.sample();
                }
                if let Some(s) = &a.settings {
                    s.ui.invalidate();
                }
                return;
            }
        }
        Action::Anchor(i) => {
            if a.cfg.anchor != i {
                a.cfg.anchor = i;
                a.cfg.x_off = 0; // Left/Right sit flush in the corner
                save(a);
            }
        }
        Action::View(i) => {
            a.cfg.idle_view = i;
            save(a);
        }
        Action::Timeline(i) => {
            a.cfg.timeline = i.clamp(0, 2);
            save(a);
        }
        Action::Edge(i) => {
            a.cfg.edge_glow = i.clamp(0, 3);
            save(a);
            sync_edge(a);
            a.edge.sample();
        }
        Action::Accent(i) => {
            a.cfg.accent_cover = i == 1;
            save(a);
            a.notch.retint(&a.cfg);
        }
        Action::App(id) => {
            if let Some(app) = a.cfg.apps.iter_mut().find(|x| x.id == id) {
                app.on ^= true;
            }
            save(a);
            follow(a);
        }
        Action::Toggle(i) => {
            match i {
                0 => a.cfg.expand_on_hover ^= true,
                1 => a.cfg.hide_when_idle ^= true,
                2 => a.cfg.tuck ^= true,
                10 => a.cfg.app_glow ^= true,
                3 => a.cfg.animate_bars ^= true,
                4 => a.cfg.locked ^= true,
                5 => a.cfg.scroll_volume ^= true,
                6 => a.cfg.hide_fullscreen ^= true,
                7 => a.cfg.peek_on_change ^= true,
                9 => {
                    a.cfg.toggle_only_my_apps();
                    follow(a);
                }
                _ => {
                    autostart::set(!autostart::enabled());
                    if let Some(s) = a.settings.as_mut() {
                        s.startup = autostart::enabled();
                    }
                }
            }
            save(a);
            a.notch.retint(&a.cfg);
        }
        Action::Snap => {
            a.cfg.anchor = 1;
            a.cfg.x_off = 0;
            a.cfg.y_off = 0;
            save(a);
        }
        Action::Monitor(d) => {
            let mons = gfx::monitors();
            if !mons.is_empty() {
                let cur = gfx::pick_monitor(&a.cfg);
                let i = mons.iter().position(|m| m.name == cur.name).unwrap_or(0) as i32;
                let n = (i + d).rem_euclid(mons.len() as i32) as usize;
                a.cfg.monitor = mons[n].name.clone();
                a.cfg.x_off = 0;
                a.cfg.y_off = a.cfg.y_off.min(mons[n].height() - 60);
                save(a);
            }
            if let Some(s) = a.settings.as_mut() {
                s.mons = mons;
            }
        }
        Action::Quit => {
            unsafe { PostQuitMessage(0) };
            return;
        }
        Action::Tour => {
            open_tour(a);
            return;
        }
        Action::Open(url) => {
            unsafe {
                let url = HSTRING::from(url);
                ShellExecuteW(None, w!("open"), &url, None, None, SW_SHOWNORMAL);
            }
            return;
        }
    }
    refresh_notch(a);
}

/// Hides the notch while a fullscreen app covers its monitor.
/// Also steps aside for games (even windowed) and for apps on the user's
/// "always hide over" list, when they're in front on the notch's screen.
fn check_fullscreen(a: &mut App) {
    let mon = gfx::pick_monitor(&a.cfg);
    a.covered = (a.cfg.hide_fullscreen || a.cfg.edge_glow != edge::OFF) && fullscreen::active_on(&mon.rect);
    a.showcase = music_app_fills(a, &mon.rect);
    a.docked = a.edge.is_used()
        && apps::foreground_app().is_some_and(|(_, hwnd)| {
            gfx::mon_info(unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) })
                .is_some_and(|m| m.rect == mon.rect)
                && tuck::is_docked(hwnd)
        });
    let mut on = a.cfg.hide_fullscreen && a.covered;
    if !on {
        if let Some((path, hwnd)) = apps::foreground_app() {
            let same_screen = gfx::mon_info(unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) })
                .is_some_and(|m| m.rect == mon.rect);
            let lower = path.to_lowercase();
            let exe = lower.rsplit(['\\', '/']).next().unwrap_or_default().to_string();
            if same_screen && a.cfg.hide_apps.contains(&exe) {
                on = true;
            } else if same_screen && a.cfg.hide_fullscreen {
                let stale = a.games_at.is_none_or(|t| t.elapsed().as_secs() > 300);
                if stale {
                    a.games = fullscreen::known_games();
                    a.games_at = Some(std::time::Instant::now());
                }
                on = a.games.contains(&lower);
            }
        }
    }
    // First, so it comes back as a strip if that's what it will be.
    watch_windows(a, on, a.notch.track.active);
    a.notch.set_suppressed(on, &a.gfx, &a.cfg);
    sync_edge(a);
}

/// Whether one of the apps chosen in Settings is in front and fills the screen.
fn music_app_fills(a: &mut App, screen: &RECT) -> bool {
    let chosen = a.cfg.followed().filter(|l| a.cfg.app_glow && !l.is_empty());
    let (Some(chosen), Some((path, hwnd))) = (chosen, apps::foreground_app()) else { return false };
    let monitor = gfx::mon_info(unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) });
    if monitor.is_none_or(|m| m.rect != *screen) || !fullscreen::fills(hwnd, screen) {
        return false;
    }
    let Some(exe) = apps::stem_of(&path) else { return false };
    if apps::is_browser(&exe) || a.cfg.hide_apps.contains(&format!("{exe}.exe")) {
        return false;
    }
    if a.music_names.0 != chosen {
        // Asks Windows about every app, so only when the choice changed.
        let names = chosen.iter().flat_map(|id| apps::app_names(id)).collect();
        a.music_names = (chosen, names);
    }
    apps::matches(&a.music_names.1, &exe)
}

/// Tells the glow around the screen what's going on.
fn sync_edge(a: &mut App) {
    let scene = edge_scene(a);
    a.edge.sync(scene);
}

fn edge_scene(a: &App) -> edge::Scene {
    let (bar, monitor) = a.notch.bar_on_screen(&a.cfg);
    let (colors, cover_due) = a.notch.cover_colors();
    let t = &a.notch.track;
    edge::Scene {
        style: match a.cfg.edge_glow {
            edge::OFF | edge::SONGS if a.showcase => edge::AROUND,
            style => style,
        },
        strength: a.cfg.edge_strength,
        monitor,
        k: gfx::pick_monitor(&a.cfg).dpi as f32 / 96.0,
        bar,
        playing: t.active && t.playing,
        showcase: a.showcase,
        // Someone works in that window: leave it more room.
        small: !a.showcase && (a.docked || a.notch.is_covered()),
        // Never over anything else that is full screen, also when the notch may
        // stay there.
        away: a.notch.hidden || (!a.showcase && (a.covered || a.notch.is_suppressed())),
        song: t.key,
        cover_due,
        colors,
    }
}

/// Starts or stops watching the windows under the notch. Stopping always
/// brings back the bar, which also takes the mouse again.
fn watch_windows(a: &mut App, suppressed: bool, active: bool) {
    let away = a.notch.hidden || suppressed || a.snapshot.is_some();
    let want = tuck::wanted(&a.cfg, away, active, a.notch.is_shown());
    if want == a.watch.is_some() {
        return;
    }
    a.watch = None; // unhooks
    if want {
        a.watch = Some(tuck::Watch::new(a.notch.hwnd, WM_APP_WINDOWS));
        let covered = look_under(a);
        a.notch.start_tuck(covered, &a.cfg);
    } else {
        unsafe {
            let _ = KillTimer(Some(a.notch.hwnd), T_WINDOWS);
        }
        a.notch.untuck(&a.cfg);
    }
}

/// Whether the window under the notch is maximized or snapped.
fn look_under(a: &mut App) -> bool {
    let (bar, monitor) = a.notch.bar_on_screen(&a.cfg);
    a.watch.as_mut().is_some_and(|w| w.check(&bar, &monitor))
}

/// Windows or the notch moved: look again once they have settled.
fn look_soon(hwnd: HWND) {
    unsafe {
        SetTimer(Some(hwnd), T_WINDOWS, tuck::SETTLE_MS, None);
    }
}

fn toggle_hidden(a: &mut App) {
    a.notch.hidden ^= true;
    refresh_notch(a);
    a.notch.sync_shown();
}

/// Saves the settings. The settings window says so if that stops working.
fn save(a: &mut App) {
    let failed = a.cfg.save_failed;
    a.cfg.save();
    if let Some(s) = a.settings.as_ref().filter(|_| a.cfg.save_failed != failed) {
        s.ui.invalidate();
    }
}

/// The followed apps changed: tell the media thread.
fn follow(a: &mut App) {
    let apps = a.cfg.followed();
    if apps.as_ref().is_some_and(|l| a.preferred.as_ref().is_some_and(|p| !l.contains(p))) {
        pick_player(a, None);
    }
    a.media.follow(apps);
}

fn pick_player(a: &mut App, app: Option<String>) {
    a.preferred = app.clone();
    a.media.prefer(app);
}

fn refresh_notch(a: &mut App) {
    a.notch.reposition(&a.cfg);
    watch_windows(a, a.notch.is_suppressed(), a.notch.track.active);
    if a.watch.is_some() {
        look_soon(a.notch.hwnd);
    }
    a.notch.update_targets(&a.cfg);
    a.notch.render(&a.gfx, &a.cfg);
    sync_edge(a);
    if let Some(s) = &a.settings {
        s.ui.invalidate();
    }
}

/// Does what the notch's hints asked for: look up the mute state, or remember
/// that the line about scrolling was seen.
fn serve_hints(a: &mut App) {
    if std::mem::take(&mut a.notch.want_mute) {
        if let Some(muted) = a.volume.muted(&a.notch.track.app) {
            a.notch.muted = muted;
            a.notch.kick();
        }
    }
    if std::mem::take(&mut a.notch.hint_shown) {
        count_hint(a, |c| &mut c.volume_hint);
    }
}

/// Counts one more use of something a hint is about, up to its limit.
fn count_hint(a: &mut App, of: fn(&mut Config) -> &mut i32) {
    let n = of(&mut a.cfg);
    if *n < config::HINT_CLICKS {
        *n += 1;
        save(a);
    }
}

struct MenuInfo {
    locked: bool,
    hidden: bool,
    players: Vec<(String, String)>,
    current: String,
    following: bool,
    last_exe: Option<String>,
    last_listed: bool,
}

unsafe fn show_menu(host: HWND) {
    let Some(info) = with_app(|a| {
        a.notch.hold(true, &a.cfg);
        let last_exe = a
            .last_app
            .as_ref()
            .and_then(|p| p.rsplit(['\\', '/']).next())
            .map(|e| e.to_lowercase())
            .filter(|e| e.ends_with(".exe") && e != "music-notch.exe");
        MenuInfo {
            locked: a.cfg.locked,
            hidden: a.notch.hidden,
            players: a.notch.track.players.iter().map(|p| (p.clone(), apps::display_name(p))).collect(),
            current: a.notch.track.app.clone(),
            following: a.preferred.is_none(),
            last_listed: last_exe.as_ref().is_some_and(|e| a.cfg.hide_apps.contains(e)),
            last_exe,
        }
    }) else {
        return;
    };
    let check = |on: bool| if on { MF_CHECKED } else { MF_UNCHECKED };
    let Ok(m) = CreatePopupMenu() else {
        with_app(|a| a.notch.hold(false, &a.cfg));
        return;
    };
    let _ = AppendMenuW(m, MF_STRING, 1, w!("Settings…"));
    let _ = AppendMenuW(m, MF_STRING, 7, w!("Welcome tour"));
    let _ = AppendMenuW(m, MF_STRING, 2, w!("Snap to top center"));
    let _ = AppendMenuW(m, MF_STRING | check(info.locked), 3, w!("Lock position"));
    let _ = AppendMenuW(m, MF_STRING, 4, hotkey::menu(info.hidden));

    // Strings must outlive the menu.
    let mut labels: Vec<HSTRING> = Vec::new();
    if info.players.len() > 1 {
        if let Ok(pm) = CreatePopupMenu() {
            let _ = AppendMenuW(pm, MF_STRING | check(info.following), 20, w!("Automatic"));
            let _ = AppendMenuW(pm, MF_SEPARATOR, 0, None);
            for (i, (app, name)) in info.players.iter().enumerate() {
                labels.push(HSTRING::from(name.as_str()));
                let on = !info.following && *app == info.current;
                let _ = AppendMenuW(pm, MF_STRING | check(on), 100 + i, &labels[labels.len() - 1]);
            }
            let _ = AppendMenuW(m, MF_POPUP, pm.0 as usize, w!("Show player"));
        }
    }
    if let Some(exe) = &info.last_exe {
        labels.push(HSTRING::from(format!("Always hide over {exe}")));
        let _ = AppendMenuW(m, MF_STRING | check(info.last_listed), 5, &labels[labels.len() - 1]);
    }
    let _ = AppendMenuW(m, MF_SEPARATOR, 0, None);
    let _ = AppendMenuW(m, MF_STRING, 9, w!("Quit"));
    let mut p = POINT::default();
    let _ = GetCursorPos(&mut p);
    let _ = SetForegroundWindow(host);
    // Run the menu outside of any app borrow so animations keep ticking.
    let cmd = TrackPopupMenu(m, TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON, p.x, p.y, None, host, None).0;
    let _ = PostMessageW(Some(host), WM_NULL, WPARAM(0), LPARAM(0));
    let _ = DestroyMenu(m); // also destroys the submenu
    drop(labels);
    with_app(|a| a.notch.hold(false, &a.cfg));
    with_app(|a| match cmd {
        1 => open_settings(a),
        7 => open_tour(a),
        2 => apply(a, Action::Snap),
        3 => {
            a.cfg.locked ^= true;
            save(a);
            if let Some(s) = &a.settings {
                s.ui.invalidate();
            }
        }
        4 => toggle_hidden(a),
        5 => {
            if let Some(exe) = info.last_exe.clone() {
                if let Some(i) = a.cfg.hide_apps.iter().position(|e| *e == exe) {
                    a.cfg.hide_apps.remove(i);
                } else if a.cfg.hide_apps.len() < config::MAX_HIDE_APPS {
                    a.cfg.hide_apps.push(exe);
                }
                save(a);
                check_fullscreen(a);
            }
        }
        20 => pick_player(a, None),
        n @ 100..=199 => {
            if let Some((app, _)) = info.players.get((n - 100) as usize) {
                pick_player(a, Some(app.clone()));
            }
        }
        9 => PostQuitMessage(0),
        _ => {}
    });
}

unsafe extern "system" fn host_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_HOTKEY && wp.0 as i32 == hotkey::TOGGLE {
        with_app(toggle_hidden);
        return LRESULT(0);
    }
    if msg == WM_APP_TRAY {
        match (lp.0 & 0xffff) as u32 {
            WM_LBUTTONUP => {
                with_app(open_settings);
            }
            WM_RBUTTONUP | WM_CONTEXTMENU => show_menu(hwnd),
            _ => {}
        }
        return LRESULT(0);
    }
    // Explorer restarted - put the tray icon back.
    if msg != 0 && with_app(|a| a.taskbar_created == msg) == Some(true) {
        with_app(|a| tray(a, NIM_ADD));
        return LRESULT(0);
    }
    DefWindowProcW(hwnd, msg, wp, lp)
}

unsafe extern "system" fn notch_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_SETCURSOR => {
            let over = with_app(|a| a.notch.over_button()).unwrap_or(false);
            let c = LoadCursorW(None, if over { IDC_HAND } else { IDC_ARROW }).ok();
            SetCursor(c);
            return LRESULT(1);
        }
        WM_TIMER => {
            with_app(|a| match wp.0 {
                notch::T_ANIM => {
                    a.notch.tick(&a.gfx, &a.cfg);
                    serve_hints(a);
                }
                notch::T_TRIM => {
                    let _ = KillTimer(Some(hwnd), notch::T_TRIM);
                    if a.notch.is_idle() && a.settings.is_none() {
                        // Hand unused pages back to Windows while we sit still.
                        let _ = K32EmptyWorkingSet(GetCurrentProcess());
                    }
                }
                T_TOPMOST => {
                    // Never push above a fullscreen game: check first.
                    check_fullscreen(a);
                    if a.notch.is_shown() {
                        let _ = SetWindowPos(
                            hwnd,
                            Some(HWND_TOPMOST),
                            0,
                            0,
                            0,
                            0,
                            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                        );
                        a.edge.restack();
                    }
                }
                notch::T_TUCK => a.notch.tuck_timer(tuck::pointer(), &a.cfg),
                T_WINDOWS => {
                    let _ = KillTimer(Some(hwnd), T_WINDOWS);
                    if a.watch.is_some() {
                        let covered = look_under(a);
                        a.notch.windows_changed(covered, &a.cfg);
                    }
                }
                #[cfg(feature = "dev")]
                T_SNAPSHOT => snapshot(a),
                T_FSCHECK => {
                    check_fullscreen(a);
                    a.fs_checks = a.fs_checks.saturating_sub(1);
                    if a.fs_checks == 0 {
                        let _ = KillTimer(Some(hwnd), T_FSCHECK);
                    }
                }
                _ => {}
            });
            return LRESULT(0);
        }
        notch::WM_APP_FRAME => {
            with_app(|a| {
                a.notch.on_frame(&a.gfx, &a.cfg);
                serve_hints(a);
            });
            return LRESULT(0);
        }
        edge::WM_APP_EDGE => {
            with_app(|a| a.edge.frame());
            return LRESULT(0);
        }
        WM_MBUTTONUP => {
            // Middle-click anywhere on the notch: mute / unmute the playing app.
            with_app(|a| {
                if a.notch.track.active {
                    let app = a.notch.track.app.clone();
                    if let Some(muted) = a.volume.toggle_mute(&app) {
                        a.notch.show_hud(Hud::Mute(muted));
                    }
                }
            });
            return LRESULT(0);
        }
        WM_APP_FOREGROUND => {
            with_app(|a| {
                if let Some((path, _)) = apps::foreground_app() {
                    a.last_app = Some(path);
                }
                check_fullscreen(a);
                if a.watch.is_some() {
                    look_soon(hwnd);
                }
                // Re-check every 250 ms for 3 s while the new window settles.
                a.fs_checks = 12;
                SetTimer(Some(hwnd), T_FSCHECK, 250, None);
            });
            return LRESULT(0);
        }
        WM_APP_WINDOWS => {
            look_soon(hwnd);
            return LRESULT(0);
        }
        WM_APP_MEDIA => {
            let done = with_app(|a| {
                let t = a.media.shared.lock().map(|t| t.clone()).unwrap_or_default();
                // Remember new apps for the list in Settings.
                if t.apps.iter().fold(false, |new, id| a.cfg.see_app(id, &t.apps) || new) && a.snapshot.is_none() {
                    save(a);
                    if let Some(s) = &a.settings {
                        s.ui.invalidate();
                    }
                }
                watch_windows(a, a.notch.is_suppressed(), t.active);
                a.notch.on_media(&a.gfx, &a.cfg, t);
                sync_edge(a);
            });
            if done.is_none() {
                let _ = PostMessageW(Some(hwnd), msg, wp, lp); // busy - try again shortly
            }
            return LRESULT(0);
        }
        WM_MOUSEMOVE => {
            let (x, y) = xy(lp);
            with_app(|a| {
                if a.notch.drag_move(&mut a.cfg) {
                    refresh_notch(a);
                } else {
                    a.notch.mouse_move(x, y, &a.cfg);
                    serve_hints(a);
                }
            });
            return LRESULT(0);
        }
        WM_MOUSELEAVE => {
            with_app(|a| a.notch.mouse_leave(&a.cfg, tuck::position()));
            return LRESULT(0);
        }
        WM_LBUTTONDOWN => {
            let (x, y) = xy(lp);
            SetCapture(hwnd);
            with_app(|a| a.notch.lbutton_down(x, y, &a.cfg));
            return LRESULT(0);
        }
        WM_LBUTTONUP => {
            let (x, y) = xy(lp);
            let _ = ReleaseCapture();
            with_app(|a| {
                let click = a.notch.lbutton_up(x, y, &a.cfg);
                if let Some(c) = click.cmd {
                    a.media.command(c);
                }
                if let Some(secs) = click.seek {
                    a.media.seek(secs);
                }
                if click.mute {
                    count_hint(a, |c| &mut c.mute_clicks);
                    let app = a.notch.track.app.clone();
                    if let Some(muted) = a.volume.toggle_mute(&app) {
                        a.notch.show_hud(Hud::Mute(muted));
                    }
                }
                if click.focus {
                    count_hint(a, |c| &mut c.cover_clicks);
                    let app = a.notch.track.app.clone();
                    apps::focus(&app);
                }
                if click.dragged {
                    save(a);
                }
                a.notch.kick();
            });
            return LRESULT(0);
        }
        WM_MOUSEHWHEEL => {
            // Sideways scroll (touchpads) over the notch: switch between players.
            let delta = ((wp.0 >> 16) & 0xffff) as i16 as i32;
            let (sx, sy) = xy(lp);
            with_app(|a| {
                let players = a.notch.track.players.clone();
                if players.len() < 2 || !a.notch.hit_screen(&a.cfg, sx, sy) {
                    return;
                }
                a.hwheel += delta;
                if a.hwheel.abs() < WHEEL_DELTA as i32 {
                    return;
                }
                let step: i32 = if a.hwheel > 0 { 1 } else { -1 };
                a.hwheel = 0;
                let cur = players.iter().position(|p| *p == a.notch.track.app).unwrap_or(0) as i32;
                let next = (cur + step).rem_euclid(players.len() as i32) as usize;
                pick_player(a, Some(players[next].clone()));
            });
            return LRESULT(0);
        }
        WM_MOUSEWHEEL => {
            // Scroll over the notch: change the playing app's volume.
            let delta = ((wp.0 >> 16) & 0xffff) as i16 as i32;
            let (sx, sy) = xy(lp); // screen coordinates for wheel messages
            let handled = with_app(|a| {
                if !a.cfg.scroll_volume || !a.notch.track.active || !a.notch.hit_screen(&a.cfg, sx, sy) {
                    return false;
                }
                let step = delta as f32 / WHEEL_DELTA as f32 * 0.04; // 4% per notch
                if let Some((level, _)) = a.volume.nudge(&a.notch.track.app, step) {
                    a.notch.show_hud(Hud::Volume(level));
                }
                a.notch.scrolled();
                if a.cfg.volume_hint == 0 {
                    count_hint(a, |c| &mut c.volume_hint);
                }
                true
            });
            if handled == Some(true) {
                return LRESULT(0);
            }
        }
        WM_RBUTTONUP => {
            if let Some(host) = with_app(|a| a.host) {
                let _ = PostMessageW(Some(host), WM_APP_TRAY, WPARAM(0), LPARAM(WM_RBUTTONUP as isize));
            }
            return LRESULT(0);
        }
        WM_DPICHANGED | WM_DISPLAYCHANGE | WM_SETTINGCHANGE => {
            if msg == WM_SETTINGCHANGE {
                anim::read_reduced();
            }
            if with_app(refresh_notch).is_none() {
                let _ = PostMessageW(Some(hwnd), WM_DISPLAYCHANGE, WPARAM(0), LPARAM(0));
            }
            return LRESULT(0);
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wp, lp)
}

/// Paints a window that draws itself with Direct2D.
unsafe fn paint(hwnd: HWND, f: impl FnOnce(&mut App)) -> LRESULT {
    let mut ps = PAINTSTRUCT::default();
    BeginPaint(hwnd, &mut ps);
    with_app(f);
    let _ = EndPaint(hwnd, &ps);
    LRESULT(0)
}

/// Keeps getting the mouse while its button is held, even outside the window.
unsafe fn capture(hwnd: HWND, msg: u32) {
    if msg == WM_LBUTTONDOWN {
        SetCapture(hwnd);
    } else if msg == WM_LBUTTONUP {
        let _ = ReleaseCapture();
    }
}

unsafe extern "system" fn settings_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_PAINT => {
            return paint(hwnd, |a| {
                if let Some(s) = a.settings.as_mut() {
                    s.paint(&a.gfx, &a.cfg);
                }
            })
        }
        WM_ERASEBKGND => return LRESULT(1),
        WM_SIZE => {
            with_app(|a| a.settings.as_mut().map(|s| s.ui.resize()));
            return LRESULT(0);
        }
        WM_TIMER => {
            with_app(|a| a.settings.as_mut().map(|s| s.tick()));
            return LRESULT(0);
        }
        WM_MOUSEMOVE | WM_LBUTTONDOWN | WM_LBUTTONUP => {
            let (x, y) = xy(lp);
            capture(hwnd, msg);
            with_app(|a| {
                let Some(s) = a.settings.as_mut() else { return };
                let act = match msg {
                    WM_MOUSEMOVE => s.on_move(x, y, &a.cfg),
                    WM_LBUTTONDOWN => s.on_down(x, y, &a.cfg),
                    _ => s.on_up(x, y, &a.cfg),
                };
                apply(a, act);
            });
            return LRESULT(0);
        }
        WM_MOUSEWHEEL => {
            let delta = ((wp.0 >> 16) & 0xffff) as i16 as i32;
            let (x, y) = xy(lp);
            let mut p = POINT { x, y };
            let _ = ScreenToClient(hwnd, &mut p);
            with_app(|a| {
                let Some(s) = a.settings.as_mut() else { return };
                let _ = s.on_move(p.x, p.y, &a.cfg);
                let act = s.on_wheel(delta, &a.cfg);
                apply(a, act);
            });
            return LRESULT(0);
        }
        WM_MOUSELEAVE => {
            with_app(|a| a.settings.as_mut().map(|s| s.on_leave()));
            return LRESULT(0);
        }
        WM_DPICHANGED => {
            let r = *(lp.0 as *const RECT);
            with_app(|a| a.settings.as_mut().map(|s| s.dpi_changed(&r)));
            return LRESULT(0);
        }
        WM_DESTROY => {
            with_app(|a| {
                a.settings = None; // frees the render target, fonts and brushes
                SetTimer(Some(a.notch.hwnd), notch::T_TRIM, 3000, None);
            });
            return LRESULT(0);
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wp, lp)
}

unsafe extern "system" fn tour_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_PAINT => {
            return paint(hwnd, |a| {
                if let Some(t) = a.tour.as_mut() {
                    t.paint(&a.gfx, &a.cfg);
                }
            })
        }
        WM_ERASEBKGND => return LRESULT(1),
        WM_SIZE => {
            with_app(|a| a.tour.as_mut().map(|t| t.ui.resize()));
            return LRESULT(0);
        }
        WM_MOVE => {
            with_app(|a| a.tour.as_mut().map(|t| t.moved(&a.gfx)));
            return LRESULT(0);
        }
        WM_TIMER => {
            with_app(|a| a.tour.as_mut().map(|t| t.on_timer()));
            return LRESULT(0);
        }
        WM_MOUSEWHEEL => {
            // Only arrives here when Windows sends scrolling to the active window.
            practice_wheel(wp, lp);
            return LRESULT(0);
        }
        WM_MOUSEMOVE | WM_LBUTTONDOWN | WM_LBUTTONUP => {
            let (x, y) = xy(lp);
            capture(hwnd, msg);
            with_app(|a| {
                let Some(t) = a.tour.as_mut() else { return };
                let act = match msg {
                    WM_MOUSEMOVE => {
                        t.on_move(x, y);
                        TourAction::None
                    }
                    WM_LBUTTONDOWN => {
                        t.on_down(x, y);
                        TourAction::None
                    }
                    _ => t.on_up(x, y),
                };
                apply_tour(a, act);
            });
            return LRESULT(0);
        }
        WM_KEYDOWN => {
            with_app(|a| {
                let Some(t) = a.tour.as_mut() else { return };
                let act = t.on_key(wp.0 as u16);
                apply_tour(a, act);
            });
            return LRESULT(0);
        }
        WM_MOUSELEAVE => {
            with_app(|a| a.tour.as_mut().map(|t| t.on_leave()));
            return LRESULT(0);
        }
        WM_DPICHANGED => {
            let r = *(lp.0 as *const RECT);
            with_app(|a| {
                if let Some(t) = a.tour.as_mut() {
                    t.dpi_changed(&r);
                    t.moved(&a.gfx);
                }
            });
            return LRESULT(0);
        }
        WM_DESTROY => {
            with_app(|a| {
                a.tour = None; // frees the render target, bitmaps and fonts
                if !a.cfg.tour_done {
                    a.cfg.tour_done = true;
                    save(a);
                }
                SetTimer(Some(a.notch.hwnd), notch::T_TRIM, 3000, None);
            });
            return LRESULT(0);
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wp, lp)
}

fn practice_wheel(wp: WPARAM, lp: LPARAM) {
    let delta = ((wp.0 >> 16) & 0xffff) as i16 as i32;
    let (sx, sy) = xy(lp);
    with_app(|a| a.tour.as_mut().map(|t| t.practice_wheel(delta, sx, sy)));
}

/// The practice notch on the tour's stage. Same input as the real one, but it
/// only ever reaches the tour: never the media session, volume or settings.
unsafe extern "system" fn practice_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let (x, y) = xy(lp);
    match msg {
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_SETCURSOR => {
            let over = with_app(|a| a.tour.as_ref().is_some_and(|t| t.over_button())).unwrap_or(false);
            SetCursor(LoadCursorW(None, if over { IDC_HAND } else { IDC_ARROW }).ok());
            return LRESULT(1);
        }
        WM_TIMER if wp.0 == notch::T_ANIM => {
            with_app(|a| a.tour.as_mut().map(|t| t.practice_tick(&a.gfx, false)));
        }
        WM_TIMER if wp.0 == notch::T_TUCK => {
            with_app(|a| a.tour.as_mut().map(|t| t.practice_tuck()));
        }
        WM_TIMER => {
            let _ = KillTimer(Some(hwnd), wp.0);
        }
        notch::WM_APP_FRAME => {
            with_app(|a| a.tour.as_mut().map(|t| t.practice_tick(&a.gfx, true)));
        }
        WM_MOUSEMOVE => {
            with_app(|a| a.tour.as_mut().map(|t| t.practice_move(&a.gfx, x, y)));
        }
        WM_MOUSELEAVE => {
            with_app(|a| a.tour.as_mut().map(|t| t.practice_leave()));
        }
        WM_LBUTTONDOWN => {
            SetCapture(hwnd);
            with_app(|a| {
                if let Some(t) = a.tour.as_mut() {
                    t.ui.focus();
                    t.practice_down(x, y);
                }
            });
        }
        WM_LBUTTONUP => {
            let _ = ReleaseCapture();
            with_app(|a| a.tour.as_mut().map(|t| t.practice_up(&a.gfx, x, y)));
        }
        WM_MBUTTONUP => {
            with_app(|a| a.tour.as_mut().map(|t| t.practice_mute()));
        }
        WM_MOUSEWHEEL => practice_wheel(wp, lp),
        _ => return DefWindowProcW(hwnd, msg, wp, lp),
    }
    LRESULT(0)
}

#[cfg(feature = "dev")]
/// `--snapshot <dir>`: renders the notch (collapsed + expanded) and the
/// settings window to PNGs, then exits. Used for README screenshots.
fn snapshot(a: &mut App) {
    unsafe {
        let _ = KillTimer(Some(a.notch.hwnd), T_SNAPSHOT);
    }
    let Some(dir) = a.snapshot.clone() else { return };
    a.notch.set_suppressed(false, &a.gfx, &a.cfg); // also while something is full screen
    let _ = std::fs::create_dir_all(&dir);
    if std::env::args().any(|x| x == "--record") {
        let failed = record::run(&a.gfx, &dir).is_err();
        unsafe { PostQuitMessage(failed as i32) };
        return;
    }
    if std::env::args().any(|x| x == "--film") {
        let failed = record::film(&a.gfx, &dir).is_err();
        unsafe { PostQuitMessage(failed as i32) };
        return;
    }
    if std::env::args().any(|x| x == "--frames") {
        let failed = record::sequences(&a.gfx, &dir).is_err();
        unsafe { PostQuitMessage(failed as i32) };
        return;
    }
    if std::env::args().any(|x| x == "--bench") {
        bench(a, &dir);
        unsafe { PostQuitMessage(0) };
        return;
    }
    if std::env::args().any(|x| x == "--glow") {
        glow_film(a, &dir);
        unsafe { PostQuitMessage(0) };
        return;
    }
    let demo = std::env::args().any(|x| x == "--demo");
    // Demo screenshots use default settings rather than the user's own (never saved;
    // the app quits right after).
    if demo {
        a.cfg = Config::default();
        a.notch.reposition(&a.cfg);
        a.notch.demo(&a.gfx, &a.cfg);
    }
    let saved_view = a.cfg.idle_view;
    for (hover, view, name) in
        [(false, 0, "notch-collapsed"), (true, 0, "notch-expanded"), (false, 1, "notch-visualizer")]
    {
        a.cfg.idle_view = view; // not saved - screenshot only
        a.notch.skip_name_intro();
        a.notch.force_hover = Some(hover);
        a.notch.update_targets(&a.cfg);
        a.notch.settle();
        a.notch.render(&a.gfx, &a.cfg);
        if !hover {
            a.notch.eq_frames(&a.gfx, &a.cfg, 6);
        }
        a.notch.save_png(&a.gfx, &format!("{dir}\\{name}.png"));
    }
    // Volume overlay (shown while scrolling over the notch).
    a.cfg.idle_view = 0;
    a.notch.force_hover = Some(false);
    a.notch.update_targets(&a.cfg);
    a.notch.show_hud(Hud::Volume(0.64));
    a.notch.settle();
    a.notch.render(&a.gfx, &a.cfg);
    a.notch.save_png(&a.gfx, &format!("{dir}\\notch-volume.png"));
    a.notch.clear_hud();
    // Hover drawer (expand-on-hover off), in both collapsed views, and the mute message.
    let saved_expand = a.cfg.expand_on_hover;
    a.cfg.expand_on_hover = false;
    for (view, name) in [(0, "notch-drawer"), (1, "notch-drawer-visualizer")] {
        a.cfg.idle_view = view;
        a.notch.skip_name_intro();
        a.notch.force_hover = Some(true);
        a.notch.update_targets(&a.cfg);
        a.notch.settle();
        a.notch.render(&a.gfx, &a.cfg);
        a.notch.save_png(&a.gfx, &format!("{dir}\\{name}.png"));
    }
    a.notch.force_hover = Some(false);
    a.notch.update_targets(&a.cfg);
    a.notch.show_hud(Hud::Mute(true));
    a.notch.settle();
    a.notch.render(&a.gfx, &a.cfg);
    a.notch.save_png(&a.gfx, &format!("{dir}\\notch-muted.png"));
    a.notch.clear_hud();
    a.cfg.expand_on_hover = saved_expand;
    a.cfg.idle_view = saved_view;
    // Demo screenshots show default options rather than the user's own settings.
    let mut shown_cfg = if demo { Config::default() } else { a.cfg.clone() };
    if demo {
        for (id, on) in [("Spotify.exe", true), ("Chrome", false), ("MSEdge", true)] {
            shown_cfg.see_app(id, &[]);
            if let Some(app) = shown_cfg.apps.last_mut() {
                app.on = on;
            }
        }
        shown_cfg.only_my_apps = true;
    }
    let mut s = SettingsWin::headless(&shown_cfg);
    if demo {
        s.set_startup(false);
    }
    for (page, name) in [
        "settings",
        "settings-apps",
        "settings-appearance",
        "settings-glow",
        "settings-position",
        "settings-controls",
        "settings-about",
    ]
    .into_iter()
    .enumerate()
    {
        s.show_page(page);
        let _ = s.save_png(&a.gfx, &shown_cfg, &format!("{dir}\\{name}.png"));
    }
    shown_cfg.save_failed = true;
    let _ = s.save_png(&a.gfx, &shown_cfg, &format!("{dir}\\settings-unsaved.png"));
    shown_cfg.save_failed = false;
    let mut t = Tour::headless();
    t.set_startup(false);
    for step in 0..tour::STEPS {
        t.show_step(&a.gfx, &shown_cfg, step);
        let _ = t.save_png(&a.gfx, &format!("{dir}\\tour-{}.png", step + 1));
    }
    unsafe { PostQuitMessage(0) };
}

/// `--snapshot <dir> --glow <style>`: the light around the screen while
/// `<dir>\\song.f32` (48 kHz mono) plays, as raw 720 x 450 BGRA pictures at 30
/// fps in `glow.bgra`. Nothing is shown or played.
#[cfg(feature = "dev")]
fn glow_film(a: &App, dir: &str) {
    use std::io::Write;
    let Ok(song) = std::fs::read(format!("{dir}\\song.f32")) else { return };
    let Ok(file) = std::fs::File::create(format!("{dir}\\glow.bgra")) else { return };
    let mut out = std::io::BufWriter::new(file);
    let style = std::env::args().next_back().and_then(|s| s.parse().ok()).unwrap_or(edge::AROUND);
    let scene = edge::Scene {
        style,
        strength: a.cfg.edge_strength,
        monitor: RECT { left: 0, top: 0, right: 720, bottom: 450 },
        k: 0.5,
        bar: RECT { left: 300, top: 0, right: 420, bottom: 19 },
        playing: true,
        showcase: false,
        small: std::env::args().any(|a| a == "--small"),
        away: false,
        song: 1,
        cover_due: false,
        colors: [[0.93, 0.28, 0.52], [0.52, 0.30, 0.95], [1.0, 0.55, 0.38]],
    };
    let mut split = audio::Splitter::new(48_000.0);
    let mut flow = edge::Flow::new(1);
    for frame in song.chunks_exact(1600 * 4) {
        frame.chunks_exact(4).for_each(|b| split.hear(f32::from_le_bytes([b[0], b[1], b[2], b[3]])));
        flow.step(std::mem::take(&mut split.loudest), 1.0 / 30.0);
        let _ = out.write_all(&edge::picture(&scene, None, &flow));
    }
}

/// `--snapshot <dir> --bench [0-2 | closed | tucked | edge0-edge3]`: plays a demo song in the
/// open player (with that timeline style), on the closed bar or on the strip for
/// 15 s, and writes how much CPU it took. The notch sits beside the screen, so it neither covers anything nor meets the mouse.
#[cfg(feature = "dev")]
fn bench(a: &mut App, dir: &str) {
    use std::time::{Duration, Instant};
    use windows::Win32::System::Threading::GetProcessTimes;
    let cpu_ms = || unsafe {
        let mut t = [FILETIME::default(); 4];
        let [made, gone, kernel, user] = &mut t;
        let _ = GetProcessTimes(GetCurrentProcess(), made, gone, kernel, user);
        let ticks = |f: &FILETIME| ((f.dwHighDateTime as u64) << 32 | f.dwLowDateTime as u64) as f64;
        (ticks(&t[2]) + ticks(&t[3])) / 1e4
    };
    let what = std::env::args().next_back().unwrap_or_default();
    let timeline = what.parse().unwrap_or(0);
    a.cfg = Config { x_off: -9000, timeline, ..Default::default() };
    if let Some(style) = what.strip_prefix("edge") {
        a.cfg = Config { x_off: -9000, edge_glow: style.parse().unwrap_or(0), ..Default::default() };
    }
    a.notch.reposition(&a.cfg);
    a.notch.demo(&a.gfx, &a.cfg);
    a.notch.skip_name_intro();
    a.notch.force_hover = Some(!matches!(what.as_str(), "closed" | "tucked") && !what.starts_with("edge"));
    if what == "tucked" {
        a.notch.start_tuck(true, &a.cfg);
        a.watch = Some(tuck::Watch::new(a.notch.hwnd, WM_APP_WINDOWS));
        look_under(a);
    }
    a.notch.update_targets(&a.cfg);
    if what.starts_with("edge") {
        // A made-up beat, on strips beside the screen.
        let mut scene = edge_scene(a);
        (scene.playing, scene.showcase, scene.away) = (false, false, false);
        scene.small = std::env::args().any(|a| a == "--small");
        for r in [&mut scene.monitor, &mut scene.bar] {
            (r.left, r.right) = (r.left - 9000, r.right - 9000);
        }
        a.edge.sync(scene);
        a.edge.sample();
    }
    let mut longest = 0.0f64;
    let mut run = |a: &mut App, secs| {
        let (end, mut frames) = (Instant::now() + Duration::from_secs(secs), 0);
        let mut msg = MSG::default();
        while Instant::now() < end && unsafe { GetMessageW(&mut msg, Some(a.notch.hwnd), 0, 0) }.as_bool() {
            match msg.message {
                notch::WM_APP_FRAME => a.notch.on_frame(&a.gfx, &a.cfg),
                edge::WM_APP_EDGE => {
                    let at = Instant::now();
                    a.edge.frame();
                    longest = longest.max(at.elapsed().as_secs_f64() * 1e3);
                }
                WM_TIMER if msg.wParam.0 == notch::T_ANIM => a.notch.tick(&a.gfx, &a.cfg),
                WM_TIMER if msg.wParam.0 == notch::T_TUCK => a.notch.tuck_timer(tuck::pointer(), &a.cfg),
                WM_APP_WINDOWS => look_soon(a.notch.hwnd),
                WM_TIMER if msg.wParam.0 == T_WINDOWS => {
                    let _ = unsafe { KillTimer(Some(a.notch.hwnd), T_WINDOWS) };
                    look_under(a);
                }
                _ => continue,
            }
            frames += 1;
        }
        frames
    };
    run(a, 3); // opening, colors and memory settle first
    let (before, at) = (cpu_ms(), Instant::now());
    let frames = if what.starts_with("edge") {
        // Keeps the beat going, or five new songs in a row.
        (0..5).fold(0, |n, _| {
            a.edge.sample();
            n + run(a, 3)
        })
    } else {
        run(a, 15)
    };
    let secs = at.elapsed().as_secs_f64();
    let cpu = (cpu_ms() - before) / secs / 10.0;
    let line = format!("{cpu:.2}% of one core, {:.1} fps, longest glow frame {longest:.1} ms", frames as f64 / secs);
    let _ = std::fs::write(format!("{dir}\\bench.txt"), line);
}
