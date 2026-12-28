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
        let fg = GetForegroundWindow();
        if fg.is_invalid() || IsZoomed(fg).as_bool() || is_shell(fg) {
            return false; // maximized apps and the desktop don't count
        }
        let mut r = RECT::default();
        if GetWindowRect(fg, &mut r).is_err() {
            return false;
        }
        r.left <= monitor.left && r.top <= monitor.top && r.right >= monitor.right && r.bottom >= monitor.bottom
    }
}

/// Whether a window is maximized or covers all of its screen.
pub fn fills(hwnd: HWND, monitor: &RECT) -> bool {
    let mut r = RECT::default();
    unsafe {
        IsZoomed(hwnd).as_bool()
            || (GetWindowRect(hwnd, &mut r).is_ok()
                && r.left <= monitor.left
                && r.top <= monitor.top
                && r.right >= monitor.right
                && r.bottom >= monitor.bottom)
    }
}

fn is_shell(hwnd: HWND) -> bool {
    let mut buf = [0u16; 64];
    let n = unsafe { GetClassNameW(hwnd, &mut buf) } as usize;
    let class = String::from_utf16_lossy(&buf[..n.min(buf.len())]);
    matches!(class.as_str(), "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd")
}

/// Exe paths (lower-case) of the games Windows has recognized on this PC -
/// the same list the Xbox Game Bar uses. Lets the notch step aside for games
/// even when they run in a window.
pub fn known_games() -> std::collections::HashSet<String> {
    use windows::core::{w, PWSTR};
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
            let mut path = [0u16; 520];
            let mut size = (path.len() * 2) as u32;
            let ok = RegGetValueW(
                key,
                windows::core::PCWSTR(name.as_ptr()),
                w!("MatchedExeFullPath"),
                RRF_RT_REG_SZ,
                None,
                Some(path.as_mut_ptr() as *mut _),
                Some(&mut size),
            )
            .is_ok();
            if ok {
                let end = path.iter().position(|&c| c == 0).unwrap_or(path.len());
                let p = String::from_utf16_lossy(&path[..end]).to_lowercase();
                if !p.is_empty() {
                    out.insert(p);
                }
            }
        }
        let _ = RegCloseKey(key);
    }
    out
}
