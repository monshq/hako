//! The picture behind the grid: the selected cover, blurred past recognition.
//!
//! The blur is computed once per cover, on a tiny version of it, so drawing costs no more than any
//! other picture.

use rune::{Image, ImageCache};

/// The width the blur works at, and the one it's enlarged to so the GPU's own scaling stays smooth.
const SMALL: usize = 24;
const LARGE: usize = 144;

pub(super) fn blurred(cover: &Image, images: &ImageCache) -> Option<Image> {
    let level = (0..16).take_while(|&l| cover.with_mip(l, |w, _, _| w as usize >= SMALL) == Some(true)).last()?;
    let (w, h, mut pixels) = cover.with_mip(level, |w, h, rgba| (w as usize, h as usize, rgba.to_vec()))?;
    for _ in 0..3 {
        box_blur(&mut pixels, w, h, w / 8); // Three box blurs are close to a Gaussian.
    }
    let (lw, lh) = (LARGE, LARGE * h / w);
    let large = enlarge(&pixels, (w, h), (lw, lh));
    let image = images.rgba(lw as u32, lh as u32, large);
    Some(image)
}

fn box_blur(rgba: &mut [u8], w: usize, h: usize, radius: usize) {
    let source = rgba.to_vec();
    for (i, out) in rgba.iter_mut().enumerate() {
        let (x, y, channel) = (i / 4 % w, i / 4 / w, i % 4);
        let (xs, ys) = (x.saturating_sub(radius)..(x + radius + 1).min(w), y.saturating_sub(radius)..(y + radius + 1).min(h));
        let count = xs.len() * ys.len();
        let sum: usize = ys.flat_map(|y| xs.clone().map(move |x| (y * w + x) * 4 + channel)).map(|i| source[i] as usize).sum();
        *out = (sum / count) as u8;
    }
}

/// Bilinear, with a little noise so dark gradients don't band.
fn enlarge(rgba: &[u8], (w, h): (usize, usize), (lw, lh): (usize, usize)) -> Vec<u8> {
    let at = |v: usize, large: usize, small: usize| {
        let v = ((v as f32 + 0.5) / large as f32 * small as f32 - 0.5).clamp(0.0, small as f32 - 1.0);
        (v as usize, (v as usize + 1).min(small - 1), v.fract())
    };
    let mut out = Vec::with_capacity(lw * lh * 4);
    for y in 0..lh {
        let (y0, y1, fy) = at(y, lh, h);
        for x in 0..lw {
            let (x0, x1, fx) = at(x, lw, w);
            let noise = ((x * 7919 + y * 104_729) % 16) as f32 / 16.0;
            for c in 0..3 {
                let p = |x: usize, y: usize| f32::from(rgba[(y * w + x) * 4 + c]);
                let top = p(x0, y0) * (1.0 - fx) + p(x1, y0) * fx;
                let bottom = p(x0, y1) * (1.0 - fx) + p(x1, y1) * fx;
                out.push((top * (1.0 - fy) + bottom * fy + noise) as u8);
            }
            out.push(255);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blurring_spreads_a_dot_and_keeps_flat_areas() {
        let mut dot = vec![0u8; 9 * 9 * 4];
        dot[(4 * 9 + 4) * 4] = 255;
        box_blur(&mut dot, 9, 9, 1);
        assert_eq!((dot[(4 * 9 + 4) * 4], dot[(3 * 9 + 3) * 4], dot[0]), (28, 28, 0));
        let mut flat = vec![90u8; 9 * 9 * 4];
        box_blur(&mut flat, 9, 9, 2);
        assert!(flat.iter().all(|&v| v == 90));
        let large = enlarge(&flat, (9, 9), (20, 20));
        assert_eq!(large.len(), 20 * 20 * 4);
        assert!(large.chunks(4).all(|p| p == [90, 90, 90, 255]));
    }
}
