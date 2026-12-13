//! Settings persistence (`%APPDATA%\MusicNotch\settings.ini`) and autostart.

use std::{fs, path::PathBuf};

#[derive(Clone)]
pub struct Config {
    /// 0 = left, 1 = center, 2 = right
    pub anchor: i32,
    /// Horizontal offset in physical pixels (from center, or from the edge).
    pub x_off: i32,
    /// Distance from the top of the screen in physical pixels.
    pub y_off: i32,
    /// Monitor device name, empty = primary.
    pub monitor: String,
    pub scale: i32,
    pub opacity: i32,
    pub expand_on_hover: bool,
    pub hide_when_idle: bool,
    /// Accent color: false = the brand orange, true = picked from the cover.
    pub accent_cover: bool,
    /// A faint light under the notch in the accent color while music plays.
    pub glow: bool,
    pub animate_bars: bool,
    pub locked: bool,
    /// Collapsed notch shows: 0 = song name, 1 = visualizer.
    pub idle_view: i32,
    /// Expanded timeline: 0 = writing waveform, 1 = OG waveform (the 1.4
    /// hills), 2 = plain bar.
    pub timeline: i32,
    /// Scrolling over the notch changes the playing app's volume.
    pub scroll_volume: bool,
    /// Step aside (hide, stop staying on top) while a fullscreen app or a game
    /// covers the notch's screen.
    pub hide_fullscreen: bool,
    /// Briefly expand when a new song starts.
    pub peek_on_change: bool,
    /// Lower-case exe names the notch always hides over (e.g. "fc26.exe").
    pub hide_apps: Vec<String>,
    /// The welcome tour was seen (or skipped). Existing installs count as seen.
    pub tour_done: bool,
}

/// Most apps the user can add to the "always hide over" list.
pub const MAX_HIDE_APPS: usize = 32;

impl Default for Config {
    fn default() -> Self {
        Self {
            anchor: 1,
            x_off: 0,
            y_off: 0,
            monitor: String::new(),
            scale: 100,
            opacity: 100,
            expand_on_hover: true,
            hide_when_idle: false,
            accent_cover: false,
            glow: true,
            animate_bars: true,
            locked: false,
            idle_view: 0,
            timeline: 0,
            scroll_volume: true,
            hide_fullscreen: true,
            peek_on_change: true,
            hide_apps: Vec::new(),
            tour_done: false,
        }
    }
}

fn path() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("APPDATA")?).join("MusicNotch").join("settings.ini"))
}

impl Config {
    pub fn load() -> Self {
        let mut c = Self::default();
        // A real settings file is a few hundred bytes; ignore anything huge.
        let small = |p: &PathBuf| fs::metadata(p).is_ok_and(|m| m.len() <= 64 * 1024);
        let Some(text) = path().filter(small).and_then(|p| fs::read_to_string(p).ok()) else { return c };
        c.parse(&text);
        c
    }

    /// Reads settings text over the current values. Anything unknown or out of
    /// range is ignored or clamped, so a damaged file can't break the app.
    fn parse(&mut self, text: &str) {
        let c = self;
        // Settings from before the tour existed: not a new install.
        c.tour_done = true;
        for line in text.lines() {
            let Some((k, v)) = line.split_once('=') else { continue };
            let (k, v) = (k.trim(), v.trim());
            let n = v.parse::<i32>().ok();
            let b = v == "1" || v.eq_ignore_ascii_case("true");
            match (k, n) {
                ("anchor", Some(n)) => c.anchor = n.clamp(0, 2),
                ("x_off", Some(n)) => c.x_off = n.clamp(-100_000, 100_000),
                ("y_off", Some(n)) => c.y_off = n.clamp(0, 100_000),
                ("scale", Some(n)) => c.scale = n.clamp(70, 160),
                ("opacity", Some(n)) => c.opacity = n.clamp(30, 100),
                ("monitor", _) => c.monitor = v.chars().filter(|c| !c.is_control()).take(64).collect(),
                ("expand_on_hover", _) => c.expand_on_hover = b,
                ("hide_when_idle", _) => c.hide_when_idle = b,
                ("accent_cover", _) => c.accent_cover = b,
                ("glow", _) => c.glow = b,
                ("animate_bars", _) => c.animate_bars = b,
                ("locked", _) => c.locked = b,
                ("idle_view", Some(n)) => c.idle_view = n.clamp(0, 1),
                ("timeline", Some(n)) => c.timeline = n.clamp(0, 2),
                // Before 2.1: "classic" (a plain bar) stays a plain bar.
                ("wave_timeline", _) if !b => c.timeline = 2,
                ("scroll_volume", _) => c.scroll_volume = b,
                ("hide_fullscreen", _) => c.hide_fullscreen = b,
                ("peek_on_change", _) => c.peek_on_change = b,
                ("tour_done", _) => c.tour_done = b,
                ("hide_apps", _) => {
                    c.hide_apps = v
                        .split('|')
                        .map(|a| a.trim().to_lowercase())
                        .filter(|a| a.ends_with(".exe") && a.len() <= 64 && !a.contains(['\\', '/', ':']))
                        .take(MAX_HIDE_APPS)
                        .collect()
                }
                _ => {}
            }
        }
    }

    pub fn save(&self) {
        let Some(p) = path() else { return };
        if let Some(dir) = p.parent() {
            let _ = fs::create_dir_all(dir);
        }
        let b = |v: bool| if v { 1 } else { 0 };
        let text = format!(
            "anchor={}\nx_off={}\ny_off={}\nmonitor={}\nscale={}\nopacity={}\nexpand_on_hover={}\nhide_when_idle={}\naccent_cover={}\nglow={}\nanimate_bars={}\nlocked={}\nidle_view={}\ntimeline={}\nscroll_volume={}\nhide_fullscreen={}\npeek_on_change={}\nhide_apps={}\ntour_done={}\n",
            self.anchor, self.x_off, self.y_off, self.monitor, self.scale, self.opacity,
            b(self.expand_on_hover), b(self.hide_when_idle), b(self.accent_cover), b(self.glow),
            b(self.animate_bars), b(self.locked), self.idle_view, self.timeline, b(self.scroll_volume),
            b(self.hide_fullscreen), b(self.peek_on_change), self.hide_apps.join("|"), b(self.tour_done)
        );
        // Write a copy, then swap it in: a crash or full disk mid-save can't
        // leave a half-written settings file.
        let tmp = p.with_extension("ini.tmp");
        if fs::write(&tmp, text).is_ok() {
            let _ = fs::rename(&tmp, &p);
        }
    }
}

/// "Start with Windows" via the per-user Run key (no admin needed).
///
/// Windows also keeps an approval flag per startup entry (what the Startup
/// Apps page and Task Manager toggle). Recent Windows builds skip Run entries
/// that have no flag at all, so we write one, exactly as Task Manager does.
pub mod autostart {
    use windows::core::{w, HSTRING, PCWSTR};
    use windows::Win32::System::Registry::*;

    const RUN: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
    const APPROVED: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\StartupApproved\\Run");
    const NAME: PCWSTR = w!("MusicNotch");

    fn has_run_entry() -> bool {
        unsafe { RegGetValueW(HKEY_CURRENT_USER, RUN, NAME, RRF_RT_REG_SZ, None, None, None).is_ok() }
    }

    /// Whether the exe the startup entry launches still exists.
    fn run_target_exists() -> bool {
        let mut buf = [0u16; 1024];
        let mut size = (buf.len() * 2) as u32;
        let ok = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                RUN,
                NAME,
                RRF_RT_REG_SZ,
                None,
                Some(buf.as_mut_ptr() as *mut _),
                Some(&mut size),
            )
            .is_ok()
        };
        if !ok {
            return false;
        }
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        let cmd = String::from_utf16_lossy(&buf[..end]);
        let path = cmd.trim().trim_start_matches('"').split('"').next().unwrap_or("").trim();
        !path.is_empty() && std::path::Path::new(path).exists()
    }

    /// `Some(true)` = approved, `Some(false)` = disabled by the user in
    /// Startup Apps / Task Manager, `None` = no flag written yet.
    fn approval() -> Option<bool> {
        let mut buf = [0u8; 12];
        let mut size = buf.len() as u32;
        let ok = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                APPROVED,
                NAME,
                RRF_RT_REG_BINARY,
                None,
                Some(buf.as_mut_ptr() as *mut _),
                Some(&mut size),
            )
            .is_ok()
        };
        // Low bit set (03, 07...) means disabled; 02/06 mean enabled.
        (ok && size > 0).then(|| buf[0] & 1 == 0)
    }

    fn write_approval() {
        let flag: [u8; 12] = [2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        unsafe {
            let _ = RegSetKeyValueW(
                HKEY_CURRENT_USER,
                APPROVED,
                NAME,
                REG_BINARY.0,
                Some(flag.as_ptr() as *const _),
                flag.len() as u32,
            );
        }
    }

    fn write_run_entry() {
        let Ok(exe) = std::env::current_exe() else { return };
        let value = HSTRING::from(format!("\"{}\"", exe.display()));
        let bytes = (value.len() + 1) * 2;
        unsafe {
            let _ =
                RegSetKeyValueW(HKEY_CURRENT_USER, RUN, NAME, REG_SZ.0, Some(value.as_ptr() as *const _), bytes as u32);
        }
    }

    /// On only if the entry exists and the user hasn't disabled it in Windows.
    pub fn enabled() -> bool {
        has_run_entry() && approval() != Some(false)
    }

    pub fn set(on: bool) {
        if on {
            write_run_entry();
            write_approval();
        } else {
            unsafe {
                let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN, NAME);
                let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, APPROVED, NAME);
            }
        }
    }

    /// Called at launch: if startup is on, add the approval flag older versions
    /// forgot, and if the exe it points to is gone (moved or uninstalled),
    /// point it at this one. A working entry - e.g. the installed copy - is
    /// never hijacked by another copy, and a Task Manager "disabled" is kept.
    pub fn repair() {
        if !has_run_entry() || approval() == Some(false) {
            return;
        }
        if !run_target_exists() {
            write_run_entry();
        }
        if approval().is_none() {
            write_approval();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_it_saves() {
        let mut c = Config::default();
        c.parse("anchor=2\nscale=120\nlocked=1\nhide_apps=Game.exe|tool.exe\nmonitor=\\\\.\\DISPLAY2");
        assert_eq!((c.anchor, c.scale, c.locked), (2, 120, true));
        // Older files: a plain-bar timeline stays a plain bar.
        let mut old = Config::default();
        old.parse("wave_timeline=0\nalbum_tint=1");
        assert_eq!((old.timeline, old.accent_cover), (2, false));
        old.parse("timeline=9");
        assert_eq!(old.timeline, 2);
        assert_eq!(c.hide_apps, ["game.exe", "tool.exe"]);
        assert_eq!(c.monitor, "\\\\.\\DISPLAY2");
    }

    #[test]
    fn damaged_files_stay_in_range() {
        let mut c = Config::default();
        c.parse("anchor=-5\nscale=99999\nopacity=0\ny_off=-1\nidle_view=7\nx_off=2147483647\nhide_apps=..\\x.exe|c:/y.exe|a.dll|ok.exe");
        assert_eq!((c.anchor, c.scale, c.opacity, c.y_off, c.idle_view), (0, 160, 30, 0, 1));
        assert_eq!(c.x_off, 100_000);
        assert_eq!(c.hide_apps, ["ok.exe"]);
        // Random junk never panics and never escapes the limits.
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        for _ in 0..2000 {
            let line: String = (0..40)
                .map(|_| {
                    seed ^= seed << 13;
                    seed ^= seed >> 7;
                    seed ^= seed << 17;
                    b"anchorscale=opacity|monitor\n-019.exe\\\0\x7f"[(seed % 35) as usize] as char
                })
                .collect();
            c.parse(&line);
            assert!((0..=2).contains(&c.anchor) && (70..=160).contains(&c.scale) && (30..=100).contains(&c.opacity));
            assert!(c.monitor.chars().count() <= 64 && c.hide_apps.len() <= MAX_HIDE_APPS);
        }
    }
}
