//! `--snapshot <dir> --record`: plays a scripted demo on a real notch and saves
//! every frame, for the README GIF. Only built with `--features record`, so
//! none of this is in the released app. See `tools/make_gif.py`.

use std::time::{Duration, Instant};

use windows::{
    core::*,
    Win32::Foundation::{HWND, RECT},
    Win32::Graphics::{Direct2D::Common::*, Imaging::*},
};

use crate::{
    anim::{ease, set_reduced},
    config::Config,
    cover::Cover,
    gfx::*,
    media::{Cmd, Track},
    notch::{Hud, Notch},
    tuck::Pointer,
};

/// Canvas in logical pixels, rendered at 2x.
const SIZE: (f32, f32) = (480.0, 176.0);
const K: f32 = 2.0;
/// GIF delays are in 1/100 s, so 30 ms is exact.
const FRAME: Duration = Duration::from_millis(30);
const SECS: f32 = 11.4;

/// Where the cursor is at a time: (seconds, x, y), eased in between.
const PATH: [(f32, f32, f32); 11] = [
    (0.0, 452.0, 200.0),
    (1.2, 452.0, 200.0),
    (1.9, 240.0, 22.0),
    (2.5, 240.0, 22.0),
    (3.0, 212.0, 126.0),
    (3.3, 212.0, 126.0),
    (4.1, 290.0, 126.0),
    (4.4, 290.0, 126.0),
    (4.9, 421.0, 50.0),
    (7.9, 421.0, 50.0),
    (8.5, 452.0, 200.0),
];

#[derive(Clone, Copy)]
enum Do {
    Down,
    Up,
    Volume(f32),
    Visualizer,
}

const SCRIPT: [(f32, Do); 10] = [
    (3.2, Do::Down),
    (4.25, Do::Up),
    (5.1, Do::Down),
    (5.2, Do::Up),
    (6.5, Do::Volume(0.64)),
    (6.65, Do::Volume(0.68)),
    (6.8, Do::Volume(0.72)),
    (6.95, Do::Volume(0.76)),
    (7.1, Do::Volume(0.80)),
    (9.3, Do::Visualizer),
];

fn cursor(t: f32) -> (f32, f32) {
    let i = PATH.iter().rposition(|p| p.0 <= t).unwrap_or(0);
    let (a, b) = (PATH[i], PATH[(i + 1).min(PATH.len() - 1)]);
    let f = if b.0 > a.0 { ease((t - a.0) / (b.0 - a.0)) } else { 0.0 };
    (a.1 + (b.1 - a.1) * f, a.2 + (b.2 - a.2) * f)
}

fn px(v: f32) -> i32 {
    (v * K) as i32
}

/// A notch playing the first demo song on a pretend screen.
fn stage(gfx: &Gfx, cfg: &Config) -> Notch {
    let r = RECT { left: 0, top: 0, right: px(SIZE.0), bottom: px(SIZE.1) };
    let mut n = Notch::new(HWND::default());
    n.stage = Some(Mon { name: String::new(), rect: r, work: r, primary: false, dpi: (96.0 * K) as u32 });
    n.reposition(cfg);
    n.demo(gfx, cfg);
    n.update_targets(cfg);
    n.settle();
    n.render(gfx, cfg);
    n
}

pub fn run(gfx: &Gfx, dir: &str) -> Result<()> {
    let mut cfg = Config { peek_on_change: false, ..Default::default() };
    let mut n = stage(gfx, &cfg);

    let (mut song, mut held, mut next) = (0, false, 0);
    let start = Instant::now();
    for frame in 0..(SECS / FRAME.as_secs_f32()) as u32 {
        // The notch animates in real time, so frames are taken in real time too.
        let due = start + FRAME * frame;
        match due.checked_duration_since(Instant::now()) {
            Some(d) => std::thread::sleep(d),
            None if due.elapsed() > FRAME => eprintln!("frame {frame} is late"),
            None => {}
        }
        let t = frame as f32 * FRAME.as_secs_f32();
        let (cx, cy) = cursor(t);
        let (x, y) = n.to_client(px(cx), px(cy));
        n.mouse_move(x, y, &cfg);
        while let Some((_, what)) = SCRIPT.get(next).filter(|s| s.0 <= t) {
            next += 1;
            match *what {
                Do::Down => {
                    held = true;
                    n.lbutton_down(x, y, &cfg);
                }
                Do::Up => {
                    held = false;
                    if n.lbutton_up(x, y, &cfg).cmd == Some(Cmd::Next) {
                        song += 1;
                        n.play_demo(gfx, &cfg, song);
                    }
                }
                Do::Volume(v) => n.show_hud(Hud::Volume(v)),
                Do::Visualizer => {
                    cfg.idle_view = 1;
                    n.skip_name_intro();
                    n.update_targets(&cfg);
                }
            }
        }
        n.tick(gfx, &cfg);
        save(gfx, &n, (cx, cy, held), &format!("{dir}\\frame-{frame:04}.png"))?;
    }
    Ok(())
}

/// What happens in a sequence, besides the pointer.
#[derive(Clone, Copy)]
enum Act {
    Song(usize),
    SameAlbum,
    NoCover,
    Pause,
    Mute(bool),
    /// A maximized window arrives, was there already, or goes away.
    Maximize,
    Covered,
    Restore,
    /// The music stops.
    Stop,
}

/// A name, where the pointer is at which time, and what happens when.
type Sequence = (&'static str, &'static [(f32, f32, f32)], &'static [(f32, Act)]);

const AWAY: &[(f32, f32, f32)] = &[(0.0, 452.0, 200.0)];
/// On the open player, right of the song name.
const OPEN: &[(f32, f32, f32)] = &[(0.0, 300.0, 100.0)];
/// On the strip at the top center.
const ON_STRIP: (f32, f32) = (220.0, 3.0);
const SEQUENCES: [Sequence; 26] = [
    ("new-album", OPEN, &[(1.0, Act::Song(1))]),
    ("new-album-tinted", OPEN, &[(1.0, Act::Song(2))]),
    ("same-album", OPEN, &[(1.0, Act::SameAlbum)]),
    ("going-in", OPEN, &[(1.0, Act::Song(1)), (1.12, Act::Song(2))]),
    ("coming-out", OPEN, &[(1.0, Act::Song(1)), (1.32, Act::Song(2))]),
    ("no-cover", OPEN, &[(0.5, Act::Pause), (1.0, Act::NoCover)]),
    ("closed", AWAY, &[(1.0, Act::Song(1))]),
    ("reduced", &[(0.0, 452.0, 200.0), (0.8, 240.0, 20.0)], &[(1.1, Act::Song(1))]),
    ("arrow", &[(0.0, 300.0, 100.0), (1.0, 80.0, 45.0), (1.4, 300.0, 100.0)], &[]),
    ("speaker", &[(0.0, 452.0, 200.0), (1.0, 380.0, 20.0), (1.9, 452.0, 200.0)], &[(1.4, Act::Mute(true))]),
    ("speaker-visualizer", &[(0.0, 452.0, 200.0), (1.0, 380.0, 20.0), (1.4, 452.0, 200.0)], &[]),
    ("volume-line", OPEN, &[]),
    // Those that start with "tuck" get the timer that reads the pointer.
    ("tuck", AWAY, &[(0.9, Act::Maximize)]),
    ("tuck-untuck", AWAY, &[(0.0, Act::Covered), (1.0, Act::Restore)]),
    ("tuck-wake", &[(0.0, 452.0, 200.0), (0.8, ON_STRIP.0, ON_STRIP.1), (1.9, 452.0, 200.0)], &[(0.0, Act::Covered)]),
    (
        "tuck-quick-pass",
        &[(0.0, 452.0, 200.0), (1.0, 180.0, 3.0), (1.05, 210.0, 3.0), (1.1, 240.0, 3.0), (1.15, 452.0, 200.0)],
        &[(0.0, Act::Covered)],
    ),
    ("tuck-song", AWAY, &[(0.0, Act::Covered), (1.0, Act::Song(2))]),
    ("tuck-song-tinted", AWAY, &[(0.0, Act::Covered), (1.0, Act::Song(2))]),
    ("tuck-paused", AWAY, &[(0.0, Act::Covered), (1.0, Act::Pause)]),
    ("tuck-stopped", AWAY, &[(0.0, Act::Covered), (1.0, Act::Stop)]),
    ("tuck-reduced", AWAY, &[(0.0, Act::Covered), (1.0, Act::Restore)]),
    ("tuck-corner", AWAY, &[(0.4, Act::Maximize)]),
    ("tuck-side", AWAY, &[(0.4, Act::Maximize)]),
    ("tuck-float", AWAY, &[(0.4, Act::Maximize)]),
    ("tuck-low", AWAY, &[(0.4, Act::Maximize)]),
    ("tuck-bottom", AWAY, &[(0.4, Act::Maximize)]),
];

/// `--snapshot <dir> --frames`: plays each sequence and saves its frames with
/// the time in their names, to compare with the design.
pub fn sequences(gfx: &Gfx, dir: &str) -> Result<()> {
    for (name, path, acts) in SEQUENCES {
        set_reduced(name.ends_with("reduced"));
        let cfg = Config {
            peek_on_change: name.starts_with("tuck"),
            accent_cover: name.ends_with("tinted"),
            anchor: match name {
                "tuck-corner" => 2,
                "tuck-side" => 0,
                _ => 1,
            },
            y_off: match name {
                "tuck-side" | "tuck-float" => px(40.0),
                "tuck-low" => px(110.0),
                "tuck-bottom" => px(SIZE.1 - 38.0),
                _ => 0,
            },
            idle_view: (name == "speaker-visualizer") as i32,
            volume_hint: (name != "volume-line") as i32,
            ..Default::default()
        };
        let mut n = stage(gfx, &cfg);
        n.skip_name_intro();
        // Opening first takes longer than a sequence has.
        let warm = Instant::now();
        while warm.elapsed().as_secs_f32() < 1.0 {
            // Over the closed bar to open it, unless the pointer starts outside.
            let at = if path[0].1 < 440.0 && warm.elapsed().as_secs_f32() < 0.3 {
                (240.0, 20.0)
            } else {
                (path[0].1, path[0].2)
            };
            let (x, y) = n.to_client(px(at.0), px(at.1));
            n.mouse_move(x, y, &cfg);
            n.tick(gfx, &cfg);
            std::thread::sleep(Duration::from_millis(12));
        }
        let (from, to) = if name == "volume-line" { (0.0, 4.0) } else { (0.7, 2.2) };
        let (start, mut next, mut shot) = (Instant::now(), 0, from);
        loop {
            let t = start.elapsed().as_secs_f32();
            if t > to {
                break;
            }
            while let Some((_, act)) = acts.get(next).filter(|a| a.0 <= t) {
                next += 1;
                let song = |n: &Notch, cover| Track {
                    title: "Exit Lights".into(),
                    key: n.track.key + 100,
                    pos: 0.0,
                    at: Some(Instant::now()),
                    cover,
                    ..n.track.clone()
                };
                match *act {
                    Act::Song(i) => n.play_demo(gfx, &cfg, i),
                    Act::SameAlbum => {
                        n.track.album = "Coast".into();
                        n.on_media(gfx, &cfg, song(&n, Cover::Wait));
                    }
                    Act::NoCover => n.on_media(gfx, &cfg, song(&n, Cover::None)),
                    Act::Pause => {
                        n.track.playing = false;
                        n.update_targets(&cfg);
                    }
                    Act::Maximize => n.windows_changed(true, &cfg),
                    Act::Covered => n.start_tuck(true, &cfg),
                    Act::Restore => n.windows_changed(false, &cfg),
                    Act::Stop => n.on_media(gfx, &cfg, Track::default()),
                    Act::Mute(on) => n.show_hud(Hud::Mute(on)),
                }
            }
            let at = path[path.iter().rposition(|p| p.0 <= t).unwrap_or(0)];
            let (x, y) = n.to_client(px(at.1), px(at.2));
            n.mouse_move(x, y, &cfg);
            if name.starts_with("tuck") {
                n.tuck_timer(Some(Pointer { x: px(at.1), y: px(at.2), pressed: false }), &cfg);
            }
            n.tick(gfx, &cfg);
            if t >= shot {
                shot += if name == "volume-line" { 0.12 } else { 0.03 };
                save(gfx, &n, (at.1, at.2, false), &format!("{dir}\\{name}-{:04}.png", (t * 1000.0) as u32))?;
            }
            std::thread::sleep(Duration::from_millis(4));
        }
    }
    set_reduced(false);
    Ok(())
}

fn save(gfx: &Gfx, n: &Notch, (cx, cy, held): (f32, f32, bool), path: &str) -> Result<()> {
    unsafe {
        let (w, h) = ((SIZE.0 * K) as u32, (SIZE.1 * K) as u32);
        let bmp = gfx.wic.CreateBitmap(w, h, &GUID_WICPixelFormat32bppPBGRA, WICBitmapCacheOnLoad)?;
        let rt = gfx.d2d.CreateWicBitmapRenderTarget(&bmp, &rt_props(true))?;
        let b = rt.CreateSolidColorBrush(&hex(0, 1.0), None)?;
        rt.BeginDraw();
        rt.Clear(Some(&hex(0x1e252c, 1.0)));
        n.blit(&rt);

        // the mouse pointer, a little smaller while pressed
        let s = if held { 0.9 } else { 1.0 };
        let p = |x: f32, y: f32| v2(cx + x * s, cy + y * s);
        let shape = gfx.d2d.CreatePathGeometry()?;
        let sink = shape.Open()?;
        sink.BeginFigure(p(0.0, 0.0), D2D1_FIGURE_BEGIN_FILLED);
        for (x, y) in [(0.0, 16.0), (3.8, 12.4), (6.4, 18.2), (9.0, 17.0), (6.5, 11.4), (11.6, 11.2)] {
            sink.AddLine(p(x, y));
        }
        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
        sink.Close()?;
        rt.SetTransform(&scale(K));
        b.SetColor(&hex(0xffffff, 1.0));
        rt.FillGeometry(&shape, &b, None);
        b.SetColor(&hex(0x000000, 1.0));
        rt.DrawGeometry(&shape, &b, 1.0, None);
        rt.EndDraw(None, None)?;
        gfx.save_source(&bmp.cast()?, w, h, path)
    }
}

// ------------------------------------------------------------------ film

/// `--film`: the notch alone, on a transparent background at 60 frames a
/// second, for videos. The pointer isn't drawn; `<take>.json` says where it was.
struct Take {
    name: &'static str,
    /// Pixels per logical pixel.
    k: f32,
    secs: f32,
    /// The closed bar, with a maximized window arriving at this time. Otherwise
    /// it is the open player.
    covered: Option<f32>,
    /// Where the song is at the start, in seconds.
    pos: f64,
    /// The pointer, in logical pixels from the stage's top left.
    path: &'static [(f32, f32, f32)],
    clicks: &'static [(f32, bool)],
    /// Songs that come on by themselves.
    songs: &'static [(f32, usize)],
    /// Volume changes, as from scrolling.
    volume: &'static [(f32, f32)],
}

const TAKES: [Take; 3] = [
    Take {
        name: "bar",
        k: 4.5,
        secs: 5.2,
        covered: Some(99.0),
        pos: 71.0,
        path: &[(0.0, 430.0, 330.0)],
        clicks: &[],
        songs: &[(2.4, 1), (3.6, 2)],
        volume: &[],
    },
    Take {
        name: "snap",
        k: 3.0,
        secs: 9.9,
        covered: Some(4.2),
        pos: 75.8,
        path: &[
            (0.0, 430.0, 330.0),
            (5.1, 430.0, 330.0),
            (5.85, 262.0, 21.0),
            (6.8, 262.0, 21.0),
            (7.75, 236.0, 3.0),
            (8.6, 236.0, 3.0),
            (9.5, 250.0, 70.0),
        ],
        clicks: &[],
        songs: &[],
        volume: &[],
    },
    Take {
        name: "hero",
        k: 4.5,
        secs: 9.9,
        covered: None,
        pos: 83.0,
        path: &[
            (0.0, 300.0, 100.0),
            (0.45, 421.0, 50.0),
            (0.9, 421.0, 50.0),
            (1.55, 353.0, 50.0),
            (1.95, 353.0, 50.0),
            (2.35, 206.0, 126.0),
            (2.55, 206.0, 126.0),
            (3.45, 330.0, 126.0),
            (3.65, 330.0, 126.0),
            (4.6, 140.0, 126.0),
            (4.8, 140.0, 126.0),
            (5.3, 387.0, 50.0),
            (6.8, 387.0, 50.0),
            (7.2, 240.0, 78.0),
        ],
        clicks: &[
            (0.52, true),
            (0.6, false),
            (1.72, true),
            (1.8, false),
            (2.45, true),
            (4.7, false),
            (5.32, true),
            (5.4, false),
            (6.52, true),
            (6.6, false),
        ],
        songs: &[],
        volume: &[
            (7.35, 0.4),
            (7.5, 0.46),
            (7.65, 0.52),
            (7.8, 0.58),
            (7.95, 0.64),
            (8.1, 0.7),
            (8.25, 0.76),
            (8.4, 0.82),
            (8.55, 0.88),
        ],
    },
];

pub fn film(gfx: &Gfx, dir: &str) -> Result<()> {
    apps(dir, gfx)?;
    TAKES.iter().try_for_each(|t| take(gfx, dir, t))
}

/// The Apps page with made-up apps, one more turned on in each picture.
fn apps(dir: &str, gfx: &Gfx) -> Result<()> {
    for on in 0..=3 {
        let mut cfg = Config::default();
        for id in ["Records.exe", "Radio.exe", "Mixtapes.exe", "Browser.exe"] {
            cfg.see_app(id, &[]);
        }
        cfg.only_my_apps = true;
        cfg.apps.iter_mut().take(on).for_each(|a| a.on = true);
        let mut s = crate::settings::SettingsWin::headless(&cfg);
        s.show_page(1);
        s.save_png(gfx, &cfg, &format!("{dir}\\apps{on}.png"))?;
    }
    Ok(())
}

fn take(gfx: &Gfx, dir: &str, take: &Take) -> Result<()> {
    use std::io::Write;
    let k = take.k;
    let px = |v: f32| (v * k) as i32;
    let cfg = Config { peek_on_change: false, volume_hint: 1, cover_clicks: 3, ..Default::default() };
    let r = RECT { left: 0, top: 0, right: px(SIZE.0), bottom: px(SIZE.1) };
    let mut n = Notch::new(HWND::default());
    n.stage = Some(Mon { name: String::new(), rect: r, work: r, primary: false, dpi: (96.0 * k) as u32 });
    n.reposition(&cfg);
    n.demo(gfx, &cfg);
    (n.track.pos, n.track.at) = (take.pos, Some(Instant::now()));
    n.force_hover = take.covered.is_none().then_some(true);
    n.start_tuck(false, &cfg);
    n.skip_name_intro();
    n.update_targets(&cfg);
    n.settle();
    n.render(gfx, &cfg);

    let at = |t: f32| {
        let i = take.path.iter().rposition(|p| p.0 <= t).unwrap_or(0);
        let (a, b) = (take.path[i], take.path[(i + 1).min(take.path.len() - 1)]);
        let f = if b.0 > a.0 { ease((t - a.0) / (b.0 - a.0)) } else { 0.0 };
        (a.1 + (b.1 - a.1) * f, a.2 + (b.2 - a.2) * f)
    };
    // Writing happens on its own thread, so it doesn't hold up the notch.
    let file = std::fs::File::create(format!("{dir}\\{}.raw", take.name)).map_err(|_| Error::empty())?;
    let (tx, rx) = std::sync::mpsc::sync_channel::<Vec<u8>>(120);
    let writer = std::thread::spawn(move || {
        let mut raw = std::io::BufWriter::with_capacity(1 << 24, file);
        rx.into_iter().all(|f| raw.write_all(&f).is_ok()) && raw.flush().is_ok()
    });
    let (w, h) = (r.right as u32, r.bottom as u32);
    let bmp = unsafe { gfx.wic.CreateBitmap(w, h, &GUID_WICPixelFormat32bppPBGRA, WICBitmapCacheOnLoad)? };
    let rt = unsafe { gfx.d2d.CreateWicBitmapRenderTarget(&bmp, &rt_props(true))? };
    let (mut song, mut click, mut covered, mut log) = (0, 0, false, Vec::new());
    let (mut on, mut loud) = (0, 0);
    let (start, step) = (Instant::now(), Duration::from_micros(16_667));
    for frame in 0..(take.secs * 60.0) as u32 {
        if let Some(d) = (start + step * frame).checked_duration_since(Instant::now()) {
            std::thread::sleep(d);
        }
        let t = start.elapsed().as_secs_f32();
        let (cx, cy) = at(t);
        let (x, y) = n.to_client(px(cx), px(cy));
        n.mouse_move(x, y, &cfg);
        while let Some((_, down)) = take.clicks.get(click).filter(|c| c.0 <= t) {
            click += 1;
            if *down {
                n.lbutton_down(x, y, &cfg);
            } else {
                match n.lbutton_up(x, y, &cfg).cmd {
                    Some(Cmd::Next) => song += 1,
                    Some(Cmd::Prev) => song += 2, // of three
                    Some(Cmd::Toggle) => {
                        let t = Track { stalled: false, at: Some(Instant::now()), ..n.track.clone() };
                        n.on_media(gfx, &cfg, t);
                        continue;
                    }
                    _ => continue,
                }
                n.play_demo(gfx, &cfg, song);
            }
        }
        while let Some((_, i)) = take.songs.get(on).filter(|s| s.0 <= t) {
            on += 1;
            n.play_demo(gfx, &cfg, *i);
        }
        while let Some((_, v)) = take.volume.get(loud).filter(|v| v.0 <= t) {
            loud += 1;
            n.show_hud(Hud::Volume(*v));
        }
        if take.covered.is_some_and(|c| t >= c) && !covered {
            covered = true;
            n.windows_changed(true, &cfg);
        }
        if take.covered.is_some() {
            n.tuck_timer(Some(Pointer { x: px(cx), y: px(cy), pressed: false }), &cfg);
        }
        n.tick(gfx, &cfg);
        let mut buf = vec![0u8; (w * h * 4) as usize];
        unsafe {
            rt.BeginDraw();
            rt.Clear(None);
            n.blit(&rt);
            rt.EndDraw(None, None)?;
            bmp.CopyPixels(std::ptr::null(), w * 4, &mut buf)?;
        }
        log.push(format!("[{t:.4},{cx:.2},{cy:.2}]"));
        let _ = tx.send(buf);
    }
    drop(tx);
    let _ = writer.join();
    let json = format!("{{\"w\":{w},\"h\":{h},\"k\":{k},\"frames\":[{}]}}", log.join(","));
    std::fs::write(format!("{dir}\\{}.json", take.name), json).map_err(|_| Error::empty())
}
