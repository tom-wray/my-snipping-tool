//! Scrolling capture: repeatedly scrolls the area you selected and stitches the frames into one
//! tall image. Works with most apps that scroll with the mouse wheel (browsers, editors, chats).
//! Press Esc to stop early.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, SendInput, INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_WHEEL, MOUSEINPUT, VK_ESCAPE,
};
use windows::Win32::UI::WindowsAndMessaging::SetCursorPos;

use crate::capture;
use crate::image::Image;
use crate::util::Rect;

const MAX_HEIGHT: i32 = 30000;
const MAX_FRAMES: usize = 120;

fn row_hashes(img: &Image) -> Vec<u64> {
    let row = img.stride();
    (0..img.h as usize)
        .map(|y| {
            let mut h = DefaultHasher::new();
            img.px[y * row..(y + 1) * row].hash(&mut h);
            h.finish()
        })
        .collect()
}

fn wheel(clicks: i32) {
    let input = INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT { mouseData: (-120 * clicks) as u32, dwFlags: MOUSEEVENTF_WHEEL, ..Default::default() },
        },
    };
    unsafe {
        SendInput(&[input], std::mem::size_of::<INPUT>() as i32);
    }
}

fn escape_pressed() -> bool {
    unsafe { (GetAsyncKeyState(VK_ESCAPE.0 as i32) as u16 & 0x8000) != 0 }
}

/// How far the content moved up between two frames, ignoring a fixed header and footer.
/// Returns (shift, header_rows, footer_rows), or None if nothing moved.
fn find_shift(prev: &[u64], next: &[u64]) -> Option<(usize, usize, usize)> {
    let h = prev.len();
    let header = prev.iter().zip(next).take_while(|(a, b)| a == b).count();
    if header == h {
        return None; // identical: the end was reached
    }
    let footer = prev.iter().rev().zip(next.iter().rev()).take_while(|(a, b)| a == b).count();
    let (top, bottom) = (header, h - footer);
    if bottom <= top + 8 {
        return None;
    }
    let body_prev = &prev[top..bottom];
    let body_next = &next[top..bottom];
    let n = body_prev.len();
    let mut best: Option<(usize, f32)> = None;
    for dy in 1..n {
        let overlap = n - dy;
        if overlap < n / 6 {
            break;
        }
        // Sample up to ~200 rows of the overlap for speed.
        let step = (overlap / 200).max(1);
        let mut total = 0;
        let mut same = 0;
        let mut i = 0;
        while i < overlap {
            total += 1;
            if body_prev[dy + i] == body_next[i] {
                same += 1;
            }
            i += step;
        }
        let score = same as f32 / total as f32;
        if score > 0.92 && best.map(|b| score > b.1).unwrap_or(true) {
            best = Some((dy, score));
            if score >= 0.999 {
                break;
            }
        }
    }
    best.map(|(dy, _)| (dy, header, footer))
}

/// Runs the capture on a background thread and calls `done` there with the stitched image.
pub fn start(area: Rect, done: impl FnOnce(Option<Image>) + Send + 'static) {
    std::thread::spawn(move || done(run(area)));
}

fn run(area: Rect) -> Option<Image> {
    let mons = capture::monitors();
    let mon = capture::monitor_at(&mons, area.x + area.w / 2, area.y + area.h / 2);
    let clicks = ((area.h as f32 / mon.scale()) / 220.0).clamp(1.0, 5.0) as i32;
    unsafe {
        let _ = SetCursorPos(area.x + area.w / 2, area.y + area.h / 2);
    }
    std::thread::sleep(std::time::Duration::from_millis(120));
    let first = capture::grab(area);
    let mut prev_hash = row_hashes(&first);
    let row = first.stride();
    // Output rows: everything above the (unknown yet) footer.
    let mut out: Vec<u8> = first.px.clone();
    let mut out_h = first.h;
    let mut footer_rows = 0usize;
    let mut last = first;
    let mut stalls = 0;
    for _ in 0..MAX_FRAMES {
        if escape_pressed() || out_h >= MAX_HEIGHT {
            break;
        }
        wheel(clicks);
        std::thread::sleep(std::time::Duration::from_millis(220));
        let next = capture::grab(area);
        let next_hash = row_hashes(&next);
        match find_shift(&prev_hash, &next_hash) {
            None => {
                stalls += 1;
                if stalls >= 2 {
                    break;
                }
                continue;
            }
            Some((dy, _header, footer)) => {
                stalls = 0;
                if footer_rows == 0 && footer > 0 {
                    // Remove the footer we already appended from the first frame.
                    footer_rows = footer;
                    let cut = (out_h as usize).saturating_sub(footer) * row;
                    out.truncate(cut);
                    out_h -= footer as i32;
                }
                // This frame's footer can be shorter than the one first found, so the shift
                // may reach into it; don't let `from` go below zero.
                let h = next.h as usize;
                let to = h - footer_rows.min(h);
                let from = to.saturating_sub(dy);
                out.extend_from_slice(&next.px[from * row..to * row]);
                out_h += (to - from) as i32;
                prev_hash = next_hash;
                last = next;
            }
        }
    }
    // Put the footer back once, from the last frame.
    if footer_rows > 0 {
        let h = last.h as usize;
        out.extend_from_slice(&last.px[(h - footer_rows) * row..h * row]);
        out_h += footer_rows as i32;
    }
    Some(Image { w: area.w, h: out_h, px: out })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_shift_with_fixed_header() {
        // 3 header rows, then content rows numbered 100.. that move up by 7 rows.
        let frame = |offset: u64| -> Vec<u64> {
            let mut v = vec![1, 2, 3];
            v.extend((0..60).map(|i| 100 + offset + i));
            v
        };
        let (dy, header, footer) = find_shift(&frame(0), &frame(7)).unwrap();
        assert_eq!((dy, header, footer), (7, 3, 0));
    }

    #[test]
    fn identical_frames_mean_end_of_page() {
        let f: Vec<u64> = (0..50).collect();
        assert!(find_shift(&f, &f).is_none());
    }
}
