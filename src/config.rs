//! Settings persistence (`%APPDATA%\MusicNotch\settings.ini`) and autostart.

use std::{
    fs,
    path::{Path, PathBuf},
};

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
    /// Light around the screen: 0 = off, 1 = all around, 2 = from the notch,
    /// 3 = only when a new song starts (see `edge`).
    pub edge_glow: i32,
    /// How strong it is, in percent.
    pub edge_strength: i32,
    /// Glow while one of the chosen music apps fills the screen, whatever
    /// `edge_glow` says.
    pub app_glow: bool,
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
    /// Shrink to a thin strip over maximized windows.
    pub tuck: bool,
    /// Briefly expand when a new song starts.
    pub peek_on_change: bool,
    /// Lower-case exe names the notch always hides over (e.g. "fc26.exe").
    pub hide_apps: Vec<String>,
    /// Only show apps turned on in `apps`. Off: any app can be on the notch.
    pub only_my_apps: bool,
    /// Every app seen offering media controls, in the order they turned up.
    pub apps: Vec<SeenApp>,
    /// `only_my_apps` was used before, so the choice in `apps` is the user's.
    pub apps_chosen: bool,
    /// How often the cover and the equalizer were clicked, and whether the line
    /// about scrolling was seen. Each hint stops at its limit.
    pub cover_clicks: i32,
    pub mute_clicks: i32,
    pub volume_hint: i32,
    /// The welcome tour was seen (or skipped). Existing installs count as seen.
    pub tour_done: bool,
    /// The last save didn't work (not a setting).
    pub save_failed: bool,
}

/// An app that has offered media controls, by its app id.
#[derive(Clone, Debug, PartialEq)]
pub struct SeenApp {
    pub id: String,
    /// Shown while `only_my_apps` is on.
    pub on: bool,
}

/// The arrow on the cover and the speaker on the equalizer stop after this
/// many clicks.
pub const HINT_CLICKS: i32 = 3;

/// Most apps remembered for "Only show my music apps".
pub const MAX_APPS: usize = 32;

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
            edge_glow: 0,
            edge_strength: 60,
            app_glow: true,
            animate_bars: true,
            locked: false,
            idle_view: 0,
            timeline: 0,
            scroll_volume: true,
            hide_fullscreen: true,
            tuck: true,
            peek_on_change: true,
            hide_apps: Vec::new(),
            only_my_apps: false,
            apps: Vec::new(),
            apps_chosen: false,
            cover_clicks: 0,
            mute_clicks: 0,
            volume_hint: 0,
            tour_done: false,
            save_failed: false,
        }
    }
}

fn path() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("APPDATA")?).join("MusicNotch").join("settings.ini"))
}

fn temp(p: &Path) -> PathBuf {
    p.with_extension("ini.tmp")
}

impl Config {
    pub fn load() -> Self {
        let mut c = Self::default();
        if let Some(p) = path() {
            let _ = fs::remove_file(temp(&p)); // left by a save that was cut short
        }
        // A real settings file is a few KB at most; ignore anything huge.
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
                ("edge_glow", Some(n)) => c.edge_glow = if (0..=3).contains(&n) { n } else { 0 },
                ("edge_strength", Some(n)) => c.edge_strength = n.clamp(10, 100),
                ("app_glow", _) => c.app_glow = b,
                ("animate_bars", _) => c.animate_bars = b,
                ("locked", _) => c.locked = b,
                ("idle_view", Some(n)) => c.idle_view = n.clamp(0, 1),
                ("timeline", Some(n)) => c.timeline = n.clamp(0, 2),
                // Before 2.1: "classic" (a plain bar) stays a plain bar.
                ("wave_timeline", _) if !b => c.timeline = 2,
                ("scroll_volume", _) => c.scroll_volume = b,
                ("hide_fullscreen", _) => c.hide_fullscreen = b,
                ("tuck", _) => c.tuck = b,
                ("peek_on_change", _) => c.peek_on_change = b,
                ("cover_clicks", Some(n)) => c.cover_clicks = n.clamp(0, HINT_CLICKS),
                ("mute_clicks", Some(n)) => c.mute_clicks = n.clamp(0, HINT_CLICKS),
                ("volume_hint", Some(n)) => c.volume_hint = n.clamp(0, HINT_CLICKS),
                ("tour_done", _) => c.tour_done = b,
                ("hide_apps", _) => {
                    c.hide_apps = v
                        .split('|')
                        .map(|a| a.trim().to_lowercase())
                        .filter(|a| a.ends_with(".exe") && a.len() <= 64 && !a.contains(['\\', '/', ':']))
                        .take(MAX_HIDE_APPS)
                        .collect()
                }
                ("only_my_apps", _) => c.only_my_apps = b,
                ("apps_chosen", _) => c.apps_chosen = b,
                ("apps", _) => {
                    c.apps.clear();
                    for entry in v.split('|') {
                        let on = entry.starts_with('+');
                        let Some(id) = entry.strip_prefix(['+', '-']) else { continue };
                        if c.apps.len() < MAX_APPS && c.see_app(id, &[]) {
                            c.apps.last_mut().unwrap().on = on;
                        }
                    }
                }
                _ => {}
            }
        }
    }

    /// The only apps the notch may show, or `None` for any app.
    pub fn followed(&self) -> Option<Vec<String>> {
        self.only_my_apps.then(|| self.apps.iter().filter(|a| a.on).map(|a| a.id.clone()).collect())
    }

    /// Remembers an app that offers media controls. It starts turned off, so
    /// it can't take over the notch by itself. Returns whether it was new.
    /// `open` apps are not forgotten to make room, or two of them would push
    /// each other out again and again.
    pub fn see_app(&mut self, id: &str, open: &[String]) -> bool {
        let id = crate::media::clean_app_id(id);
        if id.is_empty() || self.apps.iter().any(|a| a.id == id) {
            return false;
        }
        if self.apps.len() >= MAX_APPS {
            // Full: forget the app that was here longest without being chosen.
            let Some(i) = self.apps.iter().position(|a| !a.on && !open.contains(&a.id)) else { return false };
            self.apps.remove(i);
        }
        self.apps.push(SeenApp { id, on: false });
        true
    }

    /// Turns "Only show my music apps" on or off. The first time it starts with
    /// all of them, so nothing disappears until one is turned off.
    pub fn toggle_only_my_apps(&mut self) {
        self.only_my_apps ^= true;
        if self.only_my_apps && !self.apps_chosen && !self.apps.is_empty() {
            self.apps_chosen = true;
            self.apps.iter_mut().for_each(|a| a.on = true);
        }
    }

    /// Writes the settings file. If that fails, `save_failed` says so.
    pub fn save(&mut self) {
        self.save_failed = !path().is_some_and(|p| self.save_to(&p));
    }

    fn save_to(&self, p: &Path) -> bool {
        if let Some(dir) = p.parent() {
            let _ = fs::create_dir_all(dir);
        }
        // Write a copy, then swap it in: a crash or full disk mid-save can't
        // leave a half-written settings file.
        let tmp = temp(p);
        let saved = fs::write(&tmp, self.text()).and_then(|_| fs::rename(&tmp, p)).is_ok();
        if !saved {
            let _ = fs::remove_file(&tmp);
        }
        saved
    }

    fn text(&self) -> String {
        let b = |v: bool| if v { 1 } else { 0 };
        let apps: Vec<String> = self.apps.iter().map(|a| format!("{}{}", if a.on { '+' } else { '-' }, a.id)).collect();
        format!(
            "anchor={}\nx_off={}\ny_off={}\nmonitor={}\nscale={}\nopacity={}\nexpand_on_hover={}\nhide_when_idle={}\naccent_cover={}\nedge_glow={}\nedge_strength={}\napp_glow={}\nanimate_bars={}\nlocked={}\nidle_view={}\ntimeline={}\nscroll_volume={}\nhide_fullscreen={}\ntuck={}\npeek_on_change={}\nhide_apps={}\nonly_my_apps={}\napps_chosen={}\napps={}\ncover_clicks={}\nmute_clicks={}\nvolume_hint={}\ntour_done={}\n",
            self.anchor, self.x_off, self.y_off, self.monitor, self.scale, self.opacity,
            b(self.expand_on_hover), b(self.hide_when_idle), b(self.accent_cover),
            self.edge_glow, self.edge_strength, b(self.app_glow),
            b(self.animate_bars), b(self.locked), self.idle_view, self.timeline, b(self.scroll_volume),
            b(self.hide_fullscreen), b(self.tuck), b(self.peek_on_change), self.hide_apps.join("|"),
            b(self.only_my_apps), b(self.apps_chosen), apps.join("|"), self.cover_clicks, self.mute_clicks, self.volume_hint,
            b(self.tour_done)
        )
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
    fn remembers_the_chosen_apps() {
        let mut c = Config::default();
        for id in ["Spotify.exe", "Chrome", "Publisher.App_hash!App", "odd=id, é"] {
            assert!(c.see_app(id, &[]));
        }
        assert!(!c.see_app("Chrome", &[]));
        assert_eq!(c.followed(), None);
        c.toggle_only_my_apps(); // nothing chosen yet: starts with all of them
        assert_eq!(c.followed().unwrap().len(), 4);
        c.apps[1].on = false;
        let mut back = Config::default();
        back.parse(&c.text());
        assert_eq!((back.only_my_apps, &back.apps), (true, &c.apps));
        // An app first seen while the list is on stays out until it is chosen.
        back.see_app("new.exe", &[]);
        assert_eq!(back.followed().unwrap(), ["Spotify.exe", "Publisher.App_hash!App", "odd=id, é"]);
        // Every app off: nothing is followed, which is not the same as no list.
        back.apps.iter_mut().for_each(|a| a.on = false);
        assert_eq!(back.followed(), Some(Vec::new()));
        // And it stays that way when the list is turned off and on, also later.
        back.toggle_only_my_apps();
        let mut again = Config::default();
        again.parse(&back.text());
        again.toggle_only_my_apps();
        assert_eq!(again.followed(), Some(Vec::new()));
        // Files from before 2.2 follow every app.
        let mut old = Config::default();
        old.parse("anchor=1\nhide_apps=game.exe\ntour_done=1");
        assert_eq!((old.only_my_apps, old.apps.len(), old.followed()), (false, 0, None));
    }

    #[test]
    fn odd_app_lists_are_cleaned_and_capped() {
        let mut c = Config::default();
        c.parse("apps=+a.exe|b.exe|-|+|+a.exe|-a.exe|-\u{202E}c\u{7}.exe|");
        let apps: Vec<_> = c.apps.iter().map(|a| (a.id.as_str(), a.on)).collect();
        assert_eq!(apps, [("a.exe", true), ("c.exe", false)]);
        let long: Vec<String> = (0..500).map(|i| format!("+{i}{}", "é".repeat(3000))).collect();
        c.parse(&format!("apps={}", long.join("|")));
        assert_eq!(c.apps.len(), MAX_APPS);
        assert!(c.text().len() < 64 * 1024); // `load` ignores bigger files
        assert!(!c.see_app("late.exe", &[])); // full of chosen apps
        c.apps[3].on = false;
        let open = [c.apps[3].id.clone(), "late.exe".to_string()];
        assert!(!c.see_app("late.exe", &open)); // the one to forget is open too
        assert!(c.see_app("late.exe", &[]) && c.apps.len() == MAX_APPS && c.apps[31].id == "late.exe");
    }

    #[test]
    fn hint_counters_are_kept_and_clamped() {
        // Files from before 2.2 have none: every hint shows.
        let mut c = Config::default();
        c.parse("anchor=1\ntour_done=1");
        assert_eq!((c.cover_clicks, c.mute_clicks, c.volume_hint), (0, 0, 0));
        (c.cover_clicks, c.mute_clicks, c.volume_hint) = (2, 3, 1);
        let mut back = Config::default();
        back.parse(&c.text());
        assert_eq!((back.cover_clicks, back.mute_clicks, back.volume_hint), (2, 3, 1));
        back.parse("cover_clicks=-4\nmute_clicks=2147483647\nvolume_hint=99");
        assert_eq!((back.cover_clicks, back.mute_clicks, back.volume_hint), (0, 3, 3));
        back.parse("cover_clicks=99999999999\nmute_clicks=x\nvolume_hint=");
        assert_eq!((back.cover_clicks, back.mute_clicks, back.volume_hint), (0, 3, 3));
    }

    #[test]
    fn edge_glow_is_off_until_chosen() {
        let mut c = Config::default();
        c.parse("glow=1"); // from before it existed
        assert_eq!((c.edge_glow, c.edge_strength, c.app_glow), (0, 60, true));
        c.app_glow = false;
        (c.edge_glow, c.edge_strength) = (3, 85);
        let mut back = Config::default();
        back.parse(&c.text());
        assert_eq!((back.edge_glow, back.edge_strength, back.app_glow), (3, 85, false));
        back.parse("edge_glow=7\nedge_strength=900");
        assert_eq!((back.edge_glow, back.edge_strength), (0, 100));
    }

    #[test]
    fn tuck_is_on_until_turned_off() {
        // Also for files from before 2.2, which don't mention it.
        let mut c = Config::default();
        c.parse("anchor=1\npeek_on_change=0\ntour_done=1");
        assert!(c.tuck && !c.peek_on_change);
        c.tuck = false;
        let mut back = Config::default();
        back.parse(&c.text());
        assert!(!back.tuck);
        back.parse("tuck=1");
        assert!(back.tuck);
        back.parse("tuck=banana"); // like every other switch
        assert!(!back.tuck);
    }

    #[test]
    fn says_when_saving_fails() {
        let dir = std::env::temp_dir().join(format!("music-notch-test-{}", std::process::id()));
        let file = dir.join("settings.ini");
        assert!(Config::default().save_to(&file) && file.exists());
        // The settings path is taken by a folder, so the new file can't go there.
        let blocked = dir.join("blocked.ini");
        fs::create_dir_all(blocked.join("x")).unwrap();
        assert!(!Config::default().save_to(&blocked));
        assert!(!temp(&blocked).exists());
        fs::remove_dir_all(&dir).unwrap();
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
