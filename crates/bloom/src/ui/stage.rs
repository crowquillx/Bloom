use super::Ui;
use super::baked::{self, Shade};
use super::stretch;
use rune::{El, Pixels, el};
use std::f32::consts::PI;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    /// Sharp art behind hero copy, settling into the theme for the shelves below.
    Hero,
    /// Softened, quiet art behind dense content.
    Ambient,
}

/// Darkens the edges of a picture that has words on it and no page behind it.
pub fn vignette(u: &Ui, w: f32, h: f32) -> El {
    let c = u.c.art_scrim;
    let band = |top: f32, stops: [(f32, f32); 2]| el().absolute(0.0, top).size(w, h * 0.4).linear_gradient(PI, stops.map(|(at, a)| (at, c.alpha(a))));
    el().absolute(0.0, 0.0).size(w, h).a11y_hidden().child(band(0.0, [(0.0, 0.8), (1.0, 0.0)])).child(band(h * 0.6, [(0.0, 0.0), (1.0, 0.86)]))
}

/// The full-bleed layer under every page. Never draw a page background by hand.
pub fn backdrop(u: &Ui, art: Option<(&str, &Pixels)>, stage: Stage) -> El {
    let (c, (w, h)) = (&u.c, (u.m.content_w(), u.m.window.1));
    let layer = || el().absolute(0.0, 0.0).w_full().h_full();
    let hero = stage == Stage::Hero;
    // A desktop hero is a band at the top of a scrolling page, not the whole window. It fades into
    // flat colour, so no edge shows where the band ends.
    let is_band = hero && u.m.is_desktop();
    let band_h = if is_band { u.m.hero_h + u.m.page_top } else { h };
    let band = || el().absolute(0.0, 0.0).w_full().h(band_h);
    let ground = layer().a11y_hidden();
    let mut e = if is_band { ground.fill(c.base) } else { stretch::layer(ground, &baked::page(c, (w, h), !hero)) };
    let picture = art.and_then(|(id, art)| Some((id, if hero { art.clone() } else { baked::art(c, art, (w, h))? })));
    if let Some((id, picture)) = picture {
        let place = band().key(format!("stage-{id}"));
        let mut image = if hero { stretch::covered(place, &picture, w) } else { stretch::layer(place, &picture) };
        if !hero { image = image.opacity(c.ambient_art); }
        if u.animate { image = image.transition(rune::Transition::opacity()); }
        e = e.child(image);
    }
    if hero {
        let (floor, down) = if is_band { (0.6, [(0.0, 0.0), (0.6, 0.62), (1.0, 1.0)]) } else { (0.55, [(0.0, 0.0), (0.5, 0.66), (1.0, 0.97)]) };
        let shade = Shade { across: [(0.0, 0.94), (0.32, 0.84), (0.5, 0.5), (0.72, 0.0)], floor, down };
        e = e.child(stretch::shade(band(), &baked::shade(c, (w, band_h), shade)));
    }
    e
}
