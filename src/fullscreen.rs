//! Detects fullscreen games and videos, so the notch can step aside.
//!
//! An always-on-top window that keeps re-asserting itself above an exclusive
//! or borderless fullscreen game knocks the game out of its fullscreen mode
//! over and over, which can hang it. While something is fullscreen on the
//! notch's monitor, the notch hides completely and stops re-asserting itself.

use std::sync::atomic::{AtomicIsize, Ordering};

use windows::Win32::{
    Foundation::{HWND, LPARAM, RECT, WPARAM},
    UI::Accessibility::{SetWinEventHook, HWINEVENTHOOK},
    UI::Shell::{SHQueryUserNotificationState, QUNS_PRESENTATION_MODE, QUNS_RUNNING_D3D_FULL_SCREEN},
    UI::WindowsAndMessaging::*,
};

use crate::apps::is_desktop;

/// Window that gets `msg` posted whenever the foreground window changes.
static TARGET: AtomicIsize = AtomicIsize::new(0);
static MSG: AtomicIsize = AtomicIsize::new(0);

unsafe extern "system" fn on_foreground(
    _hook: HWINEVENTHOOK,
    _event: u32,
    _hwnd: HWND,
    _id_object: i32,
    _id_child: i32,
    _thread: u32,
    _time: u32,
) {
    let target = TARGET.load(Ordering::Relaxed);
    if target != 0 {
        let _ = unsafe {
            PostMessageW(Some(HWND(target as *mut _)), MSG.load(Ordering::Relaxed) as u32, WPARAM(0), LPARAM(0))
        };
    }
}

/// Asks Windows to tell `hwnd` (via `msg`) whenever the active window changes.
pub fn watch_foreground(hwnd: HWND, msg: u32) {
    TARGET.store(hwnd.0 as isize, Ordering::Relaxed);
    MSG.store(msg as isize, Ordering::Relaxed);
    unsafe {
        let _ = SetWinEventHook(
            EVENT_SYSTEM_FOREGROUND,
            EVENT_SYSTEM_FOREGROUND,
            None,
            Some(on_foreground),
            0,
            0,
            WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
        );
    }
}

/// True when a fullscreen app (game, video, presentation) covers `monitor`.
pub fn active_on(monitor: &RECT) -> bool {
    unsafe {
        // Exclusive-mode Direct3D games and presentation mode: always step aside.
        if let Ok(state) = SHQueryUserNotificationState() {
            if state == QUNS_RUNNING_D3D_FULL_SCREEN || state == QUNS_PRESENTATION_MODE {
                return true;
            }
        }
        // Borderless fullscreen: the active window covers our whole monitor.
        // Maximized apps and the desktop don't count.
        let fg = GetForegroundWindow();
        !fg.is_invalid() && !IsZoomed(fg).as_bool() && !is_desktop(fg) && covers(fg, monitor)
    }
}

/// Whether a window is maximized or covers all of its screen.
pub fn fills(hwnd: HWND, monitor: &RECT) -> bool {
    unsafe { IsZoomed(hwnd) }.as_bool() || covers(hwnd, monitor)
}

fn covers(hwnd: HWND, m: &RECT) -> bool {
    let mut r = RECT::default();
    unsafe { GetWindowRect(hwnd, &mut r) }.is_ok()
        && r.left <= m.left
        && r.top <= m.top
        && r.right >= m.right
        && r.bottom >= m.bottom
}

/// Exe paths (lower-case) of the games Windows has recognized on this PC -
/// the same list the Xbox Game Bar uses. Lets the notch step aside for games
/// even when they run in a window.
pub fn known_games() -> std::collections::HashSet<String> {
    use crate::config::autostart::read_text;
    use windows::core::{w, PCWSTR, PWSTR};
    use windows::Win32::System::Registry::*;
    let mut out = std::collections::HashSet::new();
    unsafe {
        let mut key = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, w!(r"System\GameConfigStore\Children"), Some(0), KEY_READ, &mut key)
            .is_err()
        {
            return out;
        }
        for i in 0..2000u32 {
            let mut name = [0u16; 128];
            let mut len = name.len() as u32;
            if RegEnumKeyExW(key, i, Some(PWSTR(name.as_mut_ptr())), &mut len, None, None, None, None).is_err() {
                break;
            }
            if let Some(p) = read_text(key, PCWSTR(name.as_ptr()), w!("MatchedExeFullPath")).filter(|p| !p.is_empty()) {
                out.insert(p.to_lowercase());
            }
        }
        let _ = RegCloseKey(key);
    }
    out
}
