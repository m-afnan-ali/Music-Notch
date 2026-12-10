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
    anim::ease,
    config::Config,
    gfx::*,
    media::Cmd,
    notch::{Hud, Notch},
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

pub fn run(gfx: &Gfx, dir: &str) -> Result<()> {
    let px = |v: f32| (v * K) as i32;
    let r = RECT { left: 0, top: 0, right: px(SIZE.0), bottom: px(SIZE.1) };
    let mut cfg = Config { peek_on_change: false, ..Default::default() };
    let mut n = Notch::new(HWND::default());
    n.stage = Some(Mon { name: String::new(), rect: r, work: r, primary: false, dpi: (96.0 * K) as u32 });
    n.reposition(&cfg);
    n.demo(gfx, &cfg);
    n.settle();
    n.render(gfx, &cfg);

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
