//! The thin strip the notch tucks into, in physical pixels. It is only a few
//! pixels high, so anything between two pixels would look blurred.

use windows::Win32::Foundation::RECT;

/// Size in logical pixels.
pub const STRIP: (f32, f32) = (200.0, 6.0);

/// Which of its edges stays where the bar's was, and where that is.
#[derive(Clone, Copy)]
pub enum Keep {
    Top(i32),
    Bottom(i32),
}

fn px(logical: f32, k: f32) -> i32 {
    ((logical * k).round() as i32).max(1)
}

/// Where the strip lies on a surface `width` wide. `k` is pixels per logical
/// pixel, `side` the room the surface has beside a left or right notch.
pub fn place(k: f32, anchor: i32, width: i32, side: i32, keep: Keep) -> RECT {
    let (w, h) = (px(STRIP.0, k), px(STRIP.1, k));
    let left = match anchor {
        0 => side,
        2 => width - side - w,
        _ => (width - w) / 2,
    };
    let top = match keep {
        Keep::Top(y) => y,
        Keep::Bottom(y) => y - h,
    };
    RECT { left, top, right: left + w, bottom: top + h }
}

/// Sizes of what's on the strip.
#[derive(Debug, PartialEq)]
pub struct Marks {
    /// From the strip's ends to the line's.
    pub pad: i32,
    pub line: i32,
    /// The playhead.
    pub head: (i32, i32),
    /// From one dot to the next.
    pub pitch: i32,
    /// Moves the dots half a pixel if that puts them on whole ones.
    pub nudge: f32,
}

/// Everything is centered on the strip, so heights are even or odd like it.
pub fn marks(k: f32) -> Marks {
    let h = px(STRIP.1, k);
    let fit = |logical: f32| {
        let v = logical * k;
        let low = v as i32 - (v as i32 - h).rem_euclid(2);
        if v - low as f32 > 1.0 {
            low + 2
        } else {
            low.max(2 - h % 2)
        }
    };
    let line = fit(2.0);
    Marks {
        pad: px(9.0, k),
        line,
        head: (px(2.0, k), fit(4.0).max(line + 2).min(h)),
        pitch: px(4.0, k),
        nudge: (h % 2) as f32 / 2.0,
    }
}

/// How far along a line of `room` pixels the playhead is.
pub fn head(frac: f32, room: f32) -> i32 {
    (frac * room).round() as i32
}

/// Milliseconds until the playhead gets to the next pixel.
pub fn next_move(pos: f64, dur: f64, room: f32) -> u32 {
    let room = (room as f64).max(1.0);
    let next = ((pos / dur * room).round() + 0.5) / room * dur;
    (((next - pos) * 1000.0) as u32 + 5).clamp(250, 60_000)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCALES: [f32; 8] = [0.7, 1.0, 1.25, 1.5, 1.6, 1.75, 2.0, 3.2];

    #[test]
    fn the_strip_keeps_to_the_bars_edge() {
        let r = |anchor, keep| {
            let r = place(1.25, anchor, 565, 15, keep);
            (r.left, r.top, r.right, r.bottom)
        };
        assert_eq!(r(1, Keep::Top(0)), (157, 0, 407, 8));
        assert_eq!(r(0, Keep::Top(3)), (15, 3, 265, 11));
        assert_eq!(r(2, Keep::Bottom(208)), (300, 200, 550, 208));
    }

    #[test]
    fn marks_sit_on_whole_pixels_at_any_scale() {
        for k in SCALES {
            let (m, h) = (marks(k), px(STRIP.1, k));
            assert!((h - m.line) % 2 == 0 && (h - m.head.1) % 2 == 0, "{k}: {m:?}");
            assert!(m.line >= 1 && m.line < m.head.1 && m.head.1 <= h, "{k}: {m:?}");
            assert!((m.line as f32 - 2.0 * k).abs() <= 1.0, "{k}: {m:?}");
        }
        assert_eq!(marks(1.0), Marks { pad: 9, line: 2, head: (2, 4), pitch: 4, nudge: 0.0 });
        assert_eq!(marks(1.5), Marks { pad: 14, line: 3, head: (3, 5), pitch: 6, nudge: 0.5 });
    }

    #[test]
    fn the_next_pixel_is_waited_for() {
        // 182 px for 182 s: a pixel a second, halfway between two.
        assert_eq!(next_move(10.0, 182.0, 182.0), 505);
        assert_eq!(next_move(10.4, 182.0, 182.0), 250); // never a busy loop
        for (pos, dur) in [(0.0, 5.0), (83.2, 214.0), (214.0, 214.0), (4000.0, 36000.0)] {
            let ms = next_move(pos, dur, 182.0);
            assert!((250..=60_000).contains(&ms), "{pos} of {dur}: {ms}");
            let at = |p: f64| head((p / dur) as f32, 182.0);
            if ms > 250 && ms < 60_000 {
                assert_eq!(at(pos + ms as f64 / 1000.0), at(pos) + 1);
            }
        }
    }
}
