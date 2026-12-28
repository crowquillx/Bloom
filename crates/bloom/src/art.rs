//! Generated artwork for demo mode: no network, no copyrighted posters, the same every run.

use rune::Pixels;

/// Sky top, sky horizon, sun and nearest ridge of one title.
#[derive(Clone, Copy)]
pub struct Scene { pub sky: [u32; 2], pub sun: u32, pub ridge: u32, pub seed: u32 }

pub fn paint(scene: Scene, w: u32, h: u32) -> Pixels {
    let (wf, hf) = (w as f32, h as f32);
    let rgb = |c: u32| [((c >> 16) & 255) as f32, ((c >> 8) & 255) as f32, (c & 255) as f32];
    let mix = |a: [f32; 3], b: [f32; 3], t: f32| [0, 1, 2].map(|i| a[i] + (b[i] - a[i]) * t.clamp(0.0, 1.0));
    let (top, low, sun, ridge) = (rgb(scene.sky[0]), rgb(scene.sky[1]), rgb(scene.sun), rgb(scene.ridge));
    let rand = |n: u32| hash(scene.seed.wrapping_mul(7919).wrapping_add(n));
    let unit = wf.min(hf);
    let (sun_x, sun_y) = (wf * (0.52 + 0.3 * rand(1)), hf * (0.24 + 0.2 * rand(2)));
    let sun_r = unit * (0.09 + 0.09 * rand(3));
    const LAYERS: usize = 5;
    // Ridge heights per column: summed value noise, rougher and lower toward the viewer.
    let ridges: Vec<Vec<f32>> = (0..LAYERS).map(|layer| {
        let depth = layer as f32 / (LAYERS - 1) as f32;
        let seed = scene.seed.wrapping_add(layer as u32 * 101);
        (0..w).map(|x| {
            let at = x as f32 / unit * (1.6 + depth * 2.2);
            let bump = noise(at, seed) * 0.6 + noise(at * 2.3, seed + 7) * 0.27 + noise(at * 5.1, seed + 13) * 0.13;
            hf * (0.50 + depth * 0.36) - bump * unit * (0.34 - depth * 0.12)
        }).collect()
    }).collect();
    let mut out = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        for x in 0..w {
            let (xf, yf) = (x as f32, y as f32);
            let mut c = mix(top, low, (yf / hf / 0.68).powf(1.15));
            let d = ((xf - sun_x).powi(2) + (yf - sun_y).powi(2)).sqrt();
            c = mix(c, sun, (1.0 - d / (unit * 0.75)).max(0.0).powi(3) * 0.55);
            c = mix(c, sun, ((sun_r - d) / 1.5 + 0.5).clamp(0.0, 1.0) * 0.95);
            if yf < hf * 0.45 && hash(x.wrapping_mul(73_856_093) ^ y.wrapping_mul(19_349_663) ^ scene.seed) > 0.9993 {
                c = mix(c, [255.0; 3], 0.55 * (1.0 - yf / (hf * 0.45)));
            }
            for (layer, line) in ridges.iter().enumerate() {
                let below = yf - line[x as usize];
                if below > -1.0 {
                    let depth = (layer + 1) as f32 / LAYERS as f32;
                    // Haze gathers at the foot of each ridge.
                    let shade = mix(mix(low, ridge, depth), low, (below / (unit * 0.42)).min(1.0) * 0.40 * (1.0 - depth));
                    c = mix(c, shade, below + 1.0);
                }
            }
            // A little grain hides banding.
            let grain = (hash(x.wrapping_mul(374_761_393) ^ y.wrapping_mul(668_265_263)) - 0.5) * 5.0;
            out.extend(c.map(|v| (v + grain).clamp(0.0, 255.0) as u8));
            out.push(255);
        }
    }
    Pixels::from_rgba(w, h, out)
}

fn hash(n: u32) -> f32 {
    let n = (n ^ (n >> 15)).wrapping_mul(0x2c1b_3c6d);
    let n = (n ^ (n >> 12)).wrapping_mul(0x297a_2d39);
    ((n ^ (n >> 15)) & 0xff_ffff) as f32 / 0xff_ffff as f32
}

fn noise(x: f32, seed: u32) -> f32 {
    let (cell, t) = (x.floor(), x.fract());
    let at = |i: f32| hash((i as u32).wrapping_mul(2_654_435_761).wrapping_add(seed.wrapping_mul(97)));
    let t = t * t * (3.0 - 2.0 * t);
    at(cell) + (at(cell + 1.0) - at(cell)) * t
}
