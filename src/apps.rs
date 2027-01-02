//! Everything about "the app that's playing": matching it to running
//! processes, its icon and readable name, and bringing its window forward.
//!
//! Windows identifies a media player by its AppUserModelID, which can be an
//! exe name ("Spotify.exe"), a short name ("Chrome"), a Store app id
//! ("Publisher.App_hash!App") or an opaque hash (Firefox). These helpers turn
//! that into something we can find on screen.

use windows::{
    core::{Interface, BOOL, GUID, HSTRING, PWSTR},
    Win32::Foundation::{CloseHandle, HWND, LPARAM, PROPERTYKEY, SIZE},
    Win32::Graphics::Gdi::{
        CreateCompatibleDC, DeleteDC, DeleteObject, GetDIBits, GetObjectW, BITMAP, BITMAPINFO, BITMAPINFOHEADER,
        BI_RGB, DIB_RGB_COLORS, HBITMAP,
    },
    Win32::System::Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_LOCAL_SERVER},
    Win32::System::Threading::{
        GetCurrentProcessId, OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
        PROCESS_QUERY_LIMITED_INFORMATION,
    },
    Win32::UI::Shell::{
        ApplicationActivationManager, FOLDERID_AppsFolder, IApplicationActivationManager, IShellItem, IShellItem2,
        IShellItemImageFactory, SHCreateItemFromParsingName, SHCreateItemInKnownFolder, AO_NONE, KF_FLAG_DEFAULT,
        SIGDN_NORMALDISPLAY, SIIGBF_ICONONLY,
    },
    Win32::UI::WindowsAndMessaging::*,
};

/// `System.Link.TargetParsingPath`: where a Start menu entry points.
const PKEY_LINK_TARGET: PROPERTYKEY =
    PROPERTYKEY { fmtid: GUID::from_u128(0xb9b4b3fc_2b51_4a42_b5d8_324146afcf25), pid: 2 };

/// Lower-case names an app might run under: its id itself (e.g. "spotify.exe"
/// → "spotify", "Chrome" → "chrome", a Store app's package name), plus the exe
/// its Start menu entry points to (needed for ids like Firefox's hash).
pub fn app_names(app: &str) -> Vec<String> {
    let lower = app.to_lowercase();
    let mut names = vec![lower.trim_end_matches(".exe").to_string()];
    for part in lower.split(['!', '_', '.']) {
        if part.len() >= 4 && part != "exe" {
            names.push(part.to_string());
        }
    }
    if let Some(stem) = start_menu_target(app).and_then(|p| stem_of(&p)) {
        names.push(stem);
    }
    names.sort();
    names.dedup();
    names
}

/// Browsers offer media controls too, but a window of one isn't a music app.
pub fn is_browser(exe: &str) -> bool {
    const BROWSERS: [&str; 15] = [
        "chrome",
        "msedge",
        "firefox",
        "brave",
        "opera",
        "vivaldi",
        "arc",
        "zen",
        "librewolf",
        "waterfox",
        "chromium",
        "thorium",
        "floorp",
        "duckduckgo",
        "iexplore",
    ];
    BROWSERS.contains(&exe)
}

/// Whether a process's exe stem belongs to one of `names`.
pub fn matches(names: &[String], exe: &str) -> bool {
    !exe.is_empty() && names.iter().any(|n| n == exe || (n.len() >= 4 && exe.len() >= 4 && n.contains(exe)))
}

fn apps_folder_item<T: Interface>(app: &str) -> Option<T> {
    if app.is_empty() {
        return None;
    }
    unsafe { SHCreateItemInKnownFolder(&FOLDERID_AppsFolder, KF_FLAG_DEFAULT, &HSTRING::from(app)).ok() }
}

/// Takes over a text Windows made for us, and frees the original.
pub fn take_text(p: PWSTR) -> Option<String> {
    unsafe {
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const _));
        s.filter(|s| !s.is_empty())
    }
}

/// Full path of the exe a Start menu entry launches.
fn start_menu_target(app: &str) -> Option<String> {
    let item: IShellItem2 = apps_folder_item(app)?;
    take_text(unsafe { item.GetString(&PKEY_LINK_TARGET) }.ok()?)
}

pub fn process_path(pid: u32) -> Option<String> {
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 520];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len).is_ok();
        let _ = CloseHandle(h);
        ok.then(|| String::from_utf16_lossy(&buf[..len as usize]))
    }
}

pub fn process_stem(pid: u32) -> Option<String> {
    stem_of(&process_path(pid)?)
}

pub fn stem_of(path: &str) -> Option<String> {
    let name = path.rsplit(['\\', '/']).next()?.to_lowercase();
    let stem = name.trim_end_matches(".exe");
    (!stem.is_empty()).then(|| stem.to_string())
}

/// A top-level, visible, normal app window owned by `pid`'s process.
fn is_app_window(hwnd: HWND) -> bool {
    unsafe {
        IsWindowVisible(hwnd).as_bool()
            && GetWindow(hwnd, GW_OWNER).map_or(true, |o| o.is_invalid())
            && (GetWindowLongW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW.0) == 0
            && GetWindowTextLengthW(hwnd) > 0
    }
}

fn window_pid(hwnd: HWND) -> u32 {
    let mut pid = 0u32;
    unsafe {
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
    }
    pid
}

/// The playing app's main window, if it has one we can see.
fn find_window(app: &str) -> Option<HWND> {
    struct Search {
        names: Vec<String>,
        own: u32,
        found: Option<HWND>,
    }
    unsafe extern "system" fn each(hwnd: HWND, lp: LPARAM) -> BOOL {
        let s = unsafe { &mut *(lp.0 as *mut Search) };
        if is_app_window(hwnd) {
            let pid = window_pid(hwnd);
            if pid != s.own && process_stem(pid).is_some_and(|exe| matches(&s.names, &exe)) {
                s.found = Some(hwnd);
                return BOOL(0); // stop
            }
        }
        BOOL(1)
    }
    let mut s = Search { names: app_names(app), own: unsafe { GetCurrentProcessId() }, found: None };
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&mut s as *mut _ as isize));
    }
    s.found
}

/// Brings the playing app to the front. Returns false if it couldn't.
pub fn focus(app: &str) -> bool {
    unsafe {
        if let Some(hwnd) = find_window(app) {
            if IsIconic(hwnd).as_bool() {
                let _ = ShowWindow(hwnd, SW_RESTORE);
            }
            return SetForegroundWindow(hwnd).as_bool();
        }
        // Store apps (e.g. Spotify from the Microsoft Store) live inside a host
        // window, so ask Windows to bring the app itself forward instead.
        if app.contains('!') {
            if let Ok(mgr) = CoCreateInstance::<_, IApplicationActivationManager>(
                &ApplicationActivationManager,
                None,
                CLSCTX_LOCAL_SERVER,
            ) {
                return mgr.ActivateApplication(&HSTRING::from(app), None, AO_NONE).is_ok();
            }
        }
        false
    }
}

/// A readable name for the app ("Spotify", "Firefox").
pub fn display_name(app: &str) -> String {
    let shell = apps_folder_item::<IShellItem>(app)
        .and_then(|item| take_text(unsafe { item.GetDisplayName(SIGDN_NORMALDISPLAY) }.ok()?));
    let name = shell.unwrap_or_else(|| {
        let stem = app.rsplit('!').next().unwrap_or(app).trim_end_matches(".exe").trim_end_matches(".EXE");
        let mut c = stem.chars();
        c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
    });
    shorten(&name)
}

/// Cut to fit, without characters that could make it read as something else.
fn shorten(name: &str) -> String {
    crate::media::clean(name, 40)
}

/// The app's icon as premultiplied BGRA pixels (`px` × `px`).
pub fn icon(app: &str, px: u32) -> Option<(Vec<u8>, u32)> {
    let factory: IShellItemImageFactory = apps_folder_item(app).or_else(|| {
        // Not in the Start menu under this id: use the running exe instead.
        let hwnd = find_window(app)?;
        let path = process_path(window_pid(hwnd))?;
        unsafe { SHCreateItemFromParsingName(&HSTRING::from(path), None).ok() }
    })?;
    let size = SIZE { cx: px as i32, cy: px as i32 };
    let bmp = unsafe { factory.GetImage(size, SIIGBF_ICONONLY).ok()? };
    let out = bitmap_pixels(bmp, px);
    unsafe {
        let _ = DeleteObject(bmp.into());
    }
    out
}

fn bitmap_pixels(bmp: HBITMAP, px: u32) -> Option<(Vec<u8>, u32)> {
    unsafe {
        let mut info = BITMAP::default();
        if GetObjectW(bmp.into(), std::mem::size_of::<BITMAP>() as i32, Some(&mut info as *mut _ as *mut _)) == 0 {
            return None;
        }
        let (w, h) = (info.bmWidth.max(1) as u32, info.bmHeight.unsigned_abs().max(1));
        if w != px || h != px {
            return None;
        }
        let mut bi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w as i32,
                biHeight: -(h as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut buf = vec![0u8; (w * h * 4) as usize];
        let dc = CreateCompatibleDC(None);
        let lines = GetDIBits(dc, bmp, 0, h, Some(buf.as_mut_ptr() as *mut _), &mut bi, DIB_RGB_COLORS);
        let _ = DeleteDC(dc);
        if lines == 0 {
            return None;
        }
        // No alpha at all means an opaque icon; otherwise premultiply.
        let has_alpha = buf.chunks_exact(4).any(|p| p[3] != 0);
        for p in buf.chunks_exact_mut(4) {
            if !has_alpha {
                p[3] = 255;
            } else {
                let a = p[3] as u32;
                for c in &mut p[..3] {
                    *c = ((*c as u32 * a + 127) / 255) as u8;
                }
            }
        }
        Some((buf, w))
    }
}

/// The kind of window, as its app named it.
pub fn class_name(hwnd: HWND) -> String {
    let mut buf = [0u16; 64];
    let n = unsafe { GetClassNameW(hwnd, &mut buf) } as usize;
    String::from_utf16_lossy(&buf[..n.min(buf.len())])
}

/// The desktop itself, or a taskbar.
pub fn is_desktop(hwnd: HWND) -> bool {
    matches!(class_name(hwnd).as_str(), "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd")
}

/// The exe path of the active window's app, unless it's us or the desktop/taskbar.
pub fn foreground_app() -> Option<(String, HWND)> {
    unsafe {
        let fg = GetForegroundWindow();
        if fg.is_invalid() {
            return None;
        }
        let pid = window_pid(fg);
        if pid == 0 || pid == GetCurrentProcessId() {
            return None;
        }
        if is_desktop(fg) {
            return None;
        }
        Some((process_path(pid)?, fg))
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn music_apps_are_told_from_browsers() {
        // As `music_app_fills` in main compares them.
        for (id, exe) in [
            ("Spotify.exe", "spotify"),
            ("SpotifyAB.SpotifyMusic_zpdnekdrzrea0!Spotify", "spotify"),
            ("AppleInc.AppleMusicWin_nzyj5cx40ttqa!App", "applemusic"),
        ] {
            assert!(super::matches(&super::app_names(id), exe), "{id}");
            assert!(!super::matches(&super::app_names(id), "explorer"));
            assert!(!super::is_browser(exe));
        }
        assert!(super::is_browser("chrome") && super::is_browser("msedge"));
    }

    #[test]
    fn long_names_show_that_they_are_cut() {
        assert_eq!(super::shorten("Spotify"), "Spotify");
        assert_eq!(super::shorten("a\u{202E}exe.b\u{7}"), "aexe.b");
        assert_eq!(super::shorten(&"a".repeat(40)), "a".repeat(40));
        assert_eq!(super::shorten(&format!("{} bcd", "a".repeat(39))), format!("{}…", "a".repeat(39)));
    }
}
