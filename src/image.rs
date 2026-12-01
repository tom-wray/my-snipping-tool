//! A plain in-memory image: 32-bit BGRA, premultiplied alpha, top-down rows.

use crate::util::Rect;

#[derive(Clone)]
pub struct Image {
    pub w: i32,
    pub h: i32,
    pub px: Vec<u8>,
}

impl Image {
    pub fn new(w: i32, h: i32) -> Self {
        Image { w, h, px: vec![0; (w.max(0) * h.max(0) * 4) as usize] }
    }

    pub fn stride(&self) -> usize {
        self.w as usize * 4
    }

    pub fn bounds(&self) -> Rect {
        Rect::new(0, 0, self.w, self.h)
    }

    /// The pixel at (x, y) as 0xRRGGBB, or None outside the image.
    pub fn rgb_at(&self, x: i32, y: i32) -> Option<u32> {
        if x < 0 || y < 0 || x >= self.w || y >= self.h {
            return None;
        }
        let i = (y as usize * self.w as usize + x as usize) * 4;
        let (b, g, r) = (self.px[i] as u32, self.px[i + 1] as u32, self.px[i + 2] as u32);
        Some((r << 16) | (g << 8) | b)
    }

    /// A copy of `r`, clipped to the image.
    pub fn crop(&self, r: Rect) -> Image {
        let r = r.intersect(&self.bounds());
        let mut out = Image::new(r.w, r.h);
        if r.is_empty() {
            return out;
        }
        let row = r.w as usize * 4;
        for y in 0..r.h as usize {
            let src = ((r.y as usize + y) * self.w as usize + r.x as usize) * 4;
            out.px[y * row..(y + 1) * row].copy_from_slice(&self.px[src..src + row]);
        }
        out
    }

    /// A pixelated copy of `r` with square blocks of `block` pixels, used by the blur tool.
    /// Pixelating, unlike a soft blur, cannot be reversed to recover the hidden text.
    pub fn pixelate(&self, r: Rect, block: i32) -> Image {
        let mut out = self.crop(r);
        let block = block.max(2);
        let (w, h) = (out.w, out.h);
        let mut by = 0;
        while by < h {
            let mut bx = 0;
            let bh = block.min(h - by);
            while bx < w {
                let bw = block.min(w - bx);
                let mut sum = [0u32; 4];
                for y in by..by + bh {
                    for x in bx..bx + bw {
                        let i = ((y * w + x) * 4) as usize;
                        for c in 0..4 {
                            sum[c] += out.px[i + c] as u32;
                        }
                    }
                }
                let n = (bw * bh) as u32;
                let avg = [sum[0] / n, sum[1] / n, sum[2] / n, sum[3] / n];
                for y in by..by + bh {
                    for x in bx..bx + bw {
                        let i = ((y * w + x) * 4) as usize;
                        for c in 0..4 {
                            out.px[i + c] = avg[c] as u8;
                        }
                    }
                }
                bx += block;
            }
            by += block;
        }
        out
    }

    /// Clears every pixel outside `poly` (in image coordinates) to transparent. Used by freeform capture.
    pub fn mask_polygon(&mut self, poly: &[(f32, f32)]) {
        if poly.len() < 3 {
            return;
        }
        let w = self.w as usize;
        let mut xs: Vec<f32> = Vec::new();
        for y in 0..self.h {
            let fy = y as f32 + 0.5;
            xs.clear();
            for i in 0..poly.len() {
                let (x0, y0) = poly[i];
                let (x1, y1) = poly[(i + 1) % poly.len()];
                if (y0 <= fy && y1 > fy) || (y1 <= fy && y0 > fy) {
                    xs.push(x0 + (fy - y0) / (y1 - y0) * (x1 - x0));
                }
            }
            xs.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
            let row = y as usize * w * 4;
            let mut inside_spans: Vec<(i32, i32)> = Vec::new();
            for pair in xs.chunks(2) {
                if pair.len() == 2 {
                    inside_spans.push((pair[0].round() as i32, pair[1].round() as i32));
                }
            }
            let mut x = 0i32;
            for (a, b) in inside_spans.iter().copied().chain(std::iter::once((self.w, self.w))) {
                let a = a.clamp(0, self.w);
                while x < a {
                    let i = row + x as usize * 4;
                    self.px[i..i + 4].fill(0);
                    x += 1;
                }
                x = x.max(b.clamp(0, self.w));
            }
        }
    }

    /// Scales the image with a box filter (shrinking) or nearest neighbour (enlarging).
    pub fn resize(&self, nw: i32, nh: i32) -> Image {
        let nw = nw.max(1);
        let nh = nh.max(1);
        let mut out = Image::new(nw, nh);
        let sx = self.w as f32 / nw as f32;
        let sy = self.h as f32 / nh as f32;
        for y in 0..nh {
            let y0 = (y as f32 * sy) as i32;
            let y1 = (((y + 1) as f32 * sy) as i32).max(y0 + 1).min(self.h);
            for x in 0..nw {
                let x0 = (x as f32 * sx) as i32;
                let x1 = (((x + 1) as f32 * sx) as i32).max(x0 + 1).min(self.w);
                let mut sum = [0u32; 4];
                for yy in y0..y1 {
                    for xx in x0..x1 {
                        let i = ((yy * self.w + xx) * 4) as usize;
                        for c in 0..4 {
                            sum[c] += self.px[i + c] as u32;
                        }
                    }
                }
                let n = ((y1 - y0) * (x1 - x0)).max(1) as u32;
                let o = ((y * nw + x) * 4) as usize;
                for c in 0..4 {
                    out.px[o + c] = (sum[c] / n) as u8;
                }
            }
        }
        out
    }

    pub fn has_transparency(&self) -> bool {
        self.px.chunks_exact(4).any(|p| p[3] != 255)
    }

    /// A copy without premultiplied alpha, for encoders and the clipboard.
    pub fn to_straight(&self) -> Vec<u8> {
        let mut v = self.px.clone();
        for p in v.chunks_exact_mut(4) {
            let a = p[3] as u32;
            if a != 0 && a != 255 {
                for c in 0..3 {
                    p[c] = ((p[c] as u32 * 255 + a / 2) / a).min(255) as u8;
                }
            }
        }
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid(w: i32, h: i32, v: u8) -> Image {
        let mut img = Image::new(w, h);
        img.px.fill(v);
        img
    }

    #[test]
    fn crop_clips_to_bounds() {
        let img = solid(10, 10, 255);
        let c = img.crop(Rect::new(5, 5, 20, 20));
        assert_eq!((c.w, c.h), (5, 5));
    }

    #[test]
    fn freeform_mask_clears_outside() {
        let mut img = solid(10, 10, 255);
        img.mask_polygon(&[(2.0, 2.0), (8.0, 2.0), (8.0, 8.0), (2.0, 8.0)]);
        assert_eq!(img.px[(5 * 10 + 5) * 4 + 3], 255, "inside stays opaque");
        assert_eq!(img.px[3], 0, "corner is cleared");
        assert!(img.has_transparency());
    }

    #[test]
    fn pixelate_averages_blocks() {
        let mut img = Image::new(4, 4);
        for (i, p) in img.px.chunks_exact_mut(4).enumerate() {
            let v = if i % 2 == 0 { 0 } else { 200 };
            p.copy_from_slice(&[v, v, v, 255]);
        }
        let out = img.pixelate(img.bounds(), 4);
        assert!(out.px.chunks_exact(4).all(|p| p[0] == 100));
    }

    #[test]
    fn resize_halves() {
        let img = solid(8, 6, 50);
        let r = img.resize(4, 3);
        assert_eq!((r.w, r.h), (4, 3));
        assert!(r.px.iter().all(|&v| v == 50));
    }
}
