//! The layers behind a page, computed once and stretched over it.
//!
//! Rune draws each step of a gradient and each picture with its largest shader, over every pixel
//! they cover. Seven of them the size of a window took an integrated GPU 20 ms a frame, and
//! blurring the artwork came on top. None of it changes from one frame to the next, so it is
//! painted here once, small, in the colour space Rune blends in.

use crate::theme::Colors;
use rune::{Color, Pixels};
use std::cell::RefCell;

/// How finely the parts are painted. All of them are smooth, and larger only costs time.
const LAYER_W: usize = 480;
const ART_W: usize = 160;
/// Enough for the pages someone goes back and forth between.
const KEPT: usize = 16;

/// How dark the page colour lies over what is behind it, from the top (0) to the bottom (1).
pub const AMBIENT_SHADE: [(f32, f32); 3] = [(0.0, 0.0), (0.5, 0.35), (1.0, 0.70)];

/// A shade over a hero's picture, in parts of its band.
#[derive(Clone, Copy, PartialEq)]
pub struct Shade {
    /// From the left, behind the words.
    pub across: [(f32, f32); 4],
    /// The part of the band's height the lower shade takes, and how dark it gets.
    pub floor: f32,
    pub down: [(f32, f32); 3],
}

#[derive(Clone, PartialEq)]
enum Key { Page { height: usize, glow_w: f32, shaded: bool, colors: [Color; 4] }, Art { art: (u64, u64), height: usize, base: Color }, Shade { height: usize, shade: Shade, base: Color }, Veil { height: usize, dark: f32, edge: Color } }

thread_local! { static KEPT_LAYERS: RefCell<Vec<(Key, Pixels)>> = const { RefCell::new(Vec::new()) }; }

fn kept(key: Key, paint: impl FnOnce() -> (usize, Vec<u8>)) -> Pixels {
    if let Some(found) = KEPT_LAYERS.with_borrow_mut(|layers| {
        let at = layers.iter().position(|(known, _)| *known == key)?;
        let found = layers.remove(at);
        layers.push(found);
        layers.last().map(|(_, pixels)| pixels.clone())
    }) { return found; }
    let (width, rgba) = paint();
    let pixels = Pixels::from_rgba(width as u32, (rgba.len() / 4 / width) as u32, rgba);
    KEPT_LAYERS.with_borrow_mut(|layers| {
        if layers.len() >= KEPT { layers.remove(0); }
        layers.push((key, pixels.clone()));
    });
    pixels
}

fn rows(width: usize, (w, h): (f32, f32)) -> usize { ((width as f32 * h / w.max(1.0)).round() as usize).clamp(1, width * 4) }

/// A colour as the screen stores it, 0 to 255.
fn stored(color: Color) -> [f32; 3] { let text = color.alpha(1.0).hex(); [1, 3, 5].map(|at| f32::from(u8::from_str_radix(&text[at..at + 2], 16).unwrap_or(0))) }

fn over(under: [f32; 3], color: [f32; 3], alpha: f32) -> [f32; 3] { [0, 1, 2].map(|at| under[at] + (color[at] - under[at]) * alpha) }

fn along(stops: &[(f32, f32)], at: f32) -> f32 {
    let next = stops.iter().position(|stop| stop.0 >= at).unwrap_or(stops.len() - 1).max(1);
    let ((from, low), (to, high)) = (stops[next - 1], stops[next]);
    low + (high - low) * ((at - from) / (to - from)).clamp(0.0, 1.0)
}

/// Rounds up or down by position, so that dark, slow gradients show no steps.
fn dithered(value: f32, x: usize, y: usize) -> u8 {
    let noise = (52.982_918 * (0.067_110_56 * x as f32 + 0.005_837_15 * y as f32).fract()).fract();
    (value + noise).floor().clamp(0.0, 255.0) as u8
}

/// The theme's page colours with their two glows; `shaded` as behind dense pages.
pub fn page(c: &Colors, size: (f32, f32), shaded: bool) -> Pixels {
    let height = rows(LAYER_W, size);
    let key = Key::Page { height, glow_w: (size.0 / size.1.max(1.0) * 100.0).round(), shaded, colors: [c.base, c.deep, c.glow, c.glow_2] };
    kept(key, || {
        let (base, deep, glow, glow_2) = (stored(c.base), stored(c.deep), stored(c.glow), stored(c.glow_2));
        let (w, h) = (LAYER_W as f32, height as f32);
        let mut rgba = Vec::with_capacity(LAYER_W * height * 4);
        for y in 0..height { for x in 0..LAYER_W {
            let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
            let mut color = over(base, deep, py / h);
            for (tint, alpha, center, radius) in [(glow, c.glow.a, (0.18, 0.04), 0.55), (glow_2, c.glow_2.a, (0.92, 0.88), 0.48)] {
                let far = (px - center.0 * w).hypot(py - center.1 * h) / (radius * w);
                color = over(color, tint, alpha * (1.0 - far).max(0.0));
            }
            if shaded { color = over(color, base, along(&AMBIENT_SHADE, py / h)); }
            rgba.extend(color.map(|value| dithered(value, x, y)));
            rgba.push(255);
        } }
        (LAYER_W, rgba)
    })
}

/// Artwork to go over [`page`], shaded, at the theme's `ambient_art` opacity: cropped to the page
/// and blurred.
pub fn art(c: &Colors, art: &Pixels, size: (f32, f32)) -> Option<Pixels> {
    if art.size().0 == 0 { return None; }
    let height = rows(ART_W, size);
    Some(kept(Key::Art { art: art.signature(), height, base: c.base }, || {
        let small = art.with_rgba(|w, h, rgba| crop(rgba, (w as usize, h as usize), (ART_W, height))).unwrap_or_else(|| vec![0.0; ART_W * height * 3]);
        let soft = blur(&small, ART_W, height);
        let base = stored(c.base);
        let rgba = soft.as_chunks::<3>().0.iter().enumerate().flat_map(|(at, color)| {
            let [r, g, b] = over(*color, base, along(&AMBIENT_SHADE, ((at / ART_W) as f32 + 0.5) / height as f32)).map(|value| value.round() as u8);
            [r, g, b, 255]
        }).collect();
        (ART_W, rgba)
    }))
}

/// The page colour over a hero's picture, so that words on it can be read.
pub fn shade(c: &Colors, size: (f32, f32), shade: Shade) -> Pixels {
    let height = rows(LAYER_W, size);
    kept(Key::Shade { height, shade, base: c.base }, || {
        let [r, g, b] = stored(c.base).map(|value| value as u8);
        let mut rgba = Vec::with_capacity(LAYER_W * height * 4);
        for y in 0..height { for x in 0..LAYER_W {
            let across = along(&shade.across, (x as f32 + 0.5) / LAYER_W as f32);
            let low = ((y as f32 + 0.5) / height as f32 - (1.0 - shade.floor)) / shade.floor;
            let down = if low > 0.0 { along(&shade.down, low) } else { 0.0 };
            rgba.extend([r, g, b, dithered((1.0 - (1.0 - across) * (1.0 - down)) * 255.0, x, y)]);
        } }
        (LAYER_W, rgba)
    })
}

/// How dark [`veil`] makes the edges, from the top (0) to the bottom (1) of the screen.
const EDGES: [(f32, f32); 4] = [(0.0, 0.8), (0.4, 0.0), (0.6, 0.0), (1.0, 0.86)];

/// Darkens a whole picture evenly, and its top and bottom further towards `edge` for the words there.
pub fn veil(edge: Color, size: (f32, f32), dark: f32) -> Pixels {
    let height = rows(LAYER_W, size);
    kept(Key::Veil { height, dark, edge }, || {
        let color = stored(edge);
        let mut rgba = Vec::with_capacity(LAYER_W * height * 4);
        for y in 0..height {
            let at_edge = along(&EDGES, (y as f32 + 0.5) / height as f32);
            // The edge lies over an even black.
            let alpha = 1.0 - (1.0 - dark) * (1.0 - at_edge);
            let [r, g, b] = color.map(|value| (value * at_edge / alpha.max(f32::EPSILON)).round() as u8);
            for x in 0..LAYER_W { rgba.extend([r, g, b, dithered(alpha * 255.0, x, y)]); }
        }
        (LAYER_W, rgba)
    })
}

/// The centre of a picture, averaged down to `to`, without its alpha.
fn crop(rgba: &[u8], (w, h): (usize, usize), to: (usize, usize)) -> Vec<f32> {
    let scale = (w as f32 / to.0 as f32).min(h as f32 / to.1 as f32);
    let left = ((w as f32 - to.0 as f32 * scale) / 2.0, (h as f32 - to.1 as f32 * scale) / 2.0);
    let span = |at: usize, left: f32, end: usize| {
        let from = ((left + at as f32 * scale) as usize).min(end - 1);
        from..((left + (at + 1) as f32 * scale).ceil() as usize).clamp(from + 1, end)
    };
    let mut small = Vec::with_capacity(to.0 * to.1 * 3);
    for y in 0..to.1 { for x in 0..to.0 {
        let (mut sum, mut count) = ([0u32; 3], 0u32);
        for row in span(y, left.1, h) { for column in span(x, left.0, w) {
            let at = (row * w + column) * 4;
            for (sum, value) in sum.iter_mut().zip(&rgba[at..at + 3]) { *sum += u32::from(*value); }
            count += 1;
        } }
        small.extend(sum.map(|sum| sum as f32 / count as f32));
    } }
    small
}

/// A Gaussian with a deviation of 1.7 pixels, which is 20 on a page 1920 wide.
fn blur(rgb: &[f32], width: usize, height: usize) -> Vec<f32> {
    const WEIGHTS: [f32; 6] = [0.2349, 0.1976, 0.1176, 0.0495, 0.014_75, 0.0031];
    let pass = |from: &[f32], along_x: bool| -> Vec<f32> {
        let mut to = Vec::with_capacity(from.len());
        for y in 0..height { for x in 0..width { for channel in 0..3 {
            let at = |step: isize| {
                let (x, y) = if along_x { (x.saturating_add_signed(step).min(width - 1), y) } else { (x, y.saturating_add_signed(step).min(height - 1)) };
                from[(y * width + x) * 3 + channel]
            };
            to.push(WEIGHTS[0] * at(0) + (1..WEIGHTS.len() as isize).map(|step| WEIGHTS[step as usize] * (at(step) + at(-step))).sum::<f32>());
        } } }
        to
    };
    pass(&pass(rgb, true), false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_blur_keeps_flat_colour_and_spreads_an_edge() {
        let flat = [10.0, 200.0, 90.0].repeat(160 * 90);
        assert!(blur(&flat, 160, 90).iter().zip(&flat).all(|(a, b)| (a - b).abs() < 0.2));
        let edge: Vec<f32> = (0..160 * 90).flat_map(|at| [if at % 160 < 80 { 0.0 } else { 255.0 }, 0.0, 0.0]).collect();
        let soft = blur(&edge, 160, 90);
        let red = |x: usize| soft[(45 * 160 + x) * 3];
        assert!(red(70) < 0.5 && red(90) > 254.5 && (90.0..166.0).contains(&red(80)));
        assert!((74..86).map(red).is_sorted());
    }

    #[test]
    fn a_picture_is_cropped_to_the_middle() {
        // Red, green and blue thirds; a square keeps the green one.
        let wide: Vec<u8> = (0..90 * 30).flat_map(|at| { let mut color = [0, 0, 0, 255]; color[at % 90 / 30] = 255; color }).collect();
        assert_eq!(crop(&wide, (90, 30), (4, 4)), [0.0, 255.0, 0.0].repeat(16));
        assert_eq!(crop(&[9, 8, 7, 255], (1, 1), (2, 2)), [9.0, 8.0, 7.0].repeat(4), "a tiny one is enlarged");
    }

    #[test]
    fn stops_are_followed() {
        assert_eq!([0.0, 0.25, 0.5, 1.0].map(|at| along(&AMBIENT_SHADE, at)), [0.0, 0.175, 0.35, 0.70]);
        assert_eq!(along(&[(0.2, 0.5), (0.4, 0.0)], 0.0), 0.5);
    }

    #[test]
    fn the_same_layer_is_painted_once() {
        let c = crate::theme::colors("Bloom", "dusk", "lavender");
        let (first, second) = (page(&c, (1920.0, 1080.0), true), page(&c, (1920.0, 1080.0), true));
        assert_eq!(first.signature(), second.signature());
        assert_eq!(first.size(), (480, 270));
        assert_ne!(first.signature(), page(&c, (1920.0, 1080.0), false).signature());
    }
}
