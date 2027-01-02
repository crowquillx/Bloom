//! Theme catalogue and semantic colours (docs/theme.md). Names and ids match saved settings.

use rune::Color;

/// Rune colours are linear light, and theme colours are written as sRGB.
fn srgb_decode(v: f32) -> f32 { if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) } }
fn srgb_encode(v: f32) -> f32 { if v <= 0.003_130_8 { v * 12.92 } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 } }

pub struct Palette {
    base: u32, deep: u32, text: u32, muted: u32, disabled: u32, tint: u32,
    error: u32, success: u32, warning: u32, second: u32, light: bool,
    accents: &'static [(&'static str, u32)],
}

pub struct ThemeDef {
    pub name: &'static str,
    pub default_flavor: &'static str,
    pub default_scheme: &'static str,
    /// `(id, label)`.
    pub schemes: &'static [(&'static str, &'static str)],
    /// `(id, label, colours)`. A theme without flavors has one entry with an empty id.
    pub flavors: &'static [(&'static str, &'static str, Palette)],
}

/// Every colour the UI may use.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Colors {
    pub light: bool,
    pub base: Color, pub deep: Color, pub accent: Color, pub accent_2: Color,
    pub text: Color, pub text_2: Color, pub text_3: Color, pub text_disabled: Color,
    pub error: Color, pub success: Color, pub warning: Color, pub favorite: Color,
    pub glass: Color, pub dialog: Color, pub border: Color, pub border_strong: Color,
    pub fill: Color, pub fill_hover: Color, pub fill_press: Color, pub fill_disabled: Color,
    pub primary: Color, pub primary_hover: Color, pub primary_press: Color, pub on_primary: Color,
    pub danger_fill: Color, pub danger_hover: Color,
    pub ring: Color, pub ring_halo: Color,
    pub selected: Color, pub indicator: Color,
    pub track: Color, pub track_on_art: Color,
    pub placeholder: Color, pub placeholder_icon: Color,
    pub scrim: Color, pub shadow: Color,
    pub on_art: Color, pub art_scrim: Color, pub art_border: Color,
    pub glow: Color, pub glow_2: Color,
    pub ambient_art: f32,
}

pub const DISABLED_OPACITY: f32 = 0.42;

/// The saved theme, flavor and accent, with the theme's own where nothing valid was chosen.
pub fn chosen(config: &bloom_config::Config) -> (String, String, String) {
    let theme = theme(&config.theme());
    let (flavor, scheme) = (config.theme_flavor(), config.theme_color_scheme());
    let flavor = if theme.flavors.iter().any(|known| known.0 == flavor) { flavor } else { theme.default_flavor.to_owned() };
    let scheme = if theme.schemes.iter().any(|known| known.0 == scheme) { scheme } else { theme.default_scheme.to_owned() };
    (theme.name.to_owned(), flavor, scheme)
}

pub fn theme(name: &str) -> &'static ThemeDef {
    THEMES.iter().find(|theme| theme.name == name).unwrap_or(&THEMES[0])
}

/// Unknown saved ids fall back to the theme's defaults.
pub fn colors(name: &str, flavor: &str, scheme: &str) -> Colors {
    let theme = theme(name);
    let find = |id: &str| theme.flavors.iter().find(|f| f.0 == id);
    let palette = &find(flavor).or_else(|| find(theme.default_flavor)).unwrap_or(&theme.flavors[0]).2;
    let accent = |id: &str| palette.accents.iter().find(|a| a.0 == id).map(|a| a.1);
    let accent = accent(scheme).or_else(|| accent(theme.default_scheme)).unwrap_or(palette.accents[0].1);
    // Jellyfin's second accent depends on the first.
    let second = match (theme.name, scheme) {
        ("Jellyfin", "purple" | "blend") => 0x00a4dc,
        _ => palette.second,
    };
    Colors::new(palette, hex(accent), hex(second))
}

impl Colors {
    fn new(p: &Palette, accent: Color, accent_2: Color) -> Self {
        let light = p.light;
        let pick = |on_light: f32, on_dark: f32| if light { on_light } else { on_dark };
        let (base, text, tint, error) = (hex(p.base), hex(p.text), hex(p.tint), hex(p.error));
        let text_2 = hex(p.muted);
        let on_text = |a, b| text.alpha(pick(a, b));
        Self {
            light, base, deep: hex(p.deep), accent, accent_2,
            text, text_2, text_3: mix(text_2, base, 0.22), text_disabled: hex(p.disabled),
            error, success: hex(p.success), warning: hex(p.warning),
            favorite: hex(if light { 0xc0304a } else { 0xff6f86 }),
            glass: mix(base, tint, 0.35).alpha(pick(0.92, 0.86)),
            dialog: mix(base, tint, 0.45).alpha(0.97),
            border: on_text(0.14, 0.11), border_strong: on_text(0.24, 0.20),
            fill: on_text(0.07, 0.10), fill_hover: on_text(0.11, 0.16),
            fill_press: on_text(0.16, 0.22), fill_disabled: on_text(0.04, 0.05),
            primary: text, primary_hover: mix(text, accent, 0.12), primary_press: mix(text, accent, 0.24), on_primary: base,
            danger_fill: error.alpha(pick(0.12, 0.18)), danger_hover: error.alpha(pick(0.18, 0.28)),
            ring: if light { text } else { hex(0xffffff) },
            ring_halo: if light { rgba(1.0, 1.0, 1.0, 0.85) } else { rgba(0.0, 0.0, 0.0, 0.55) },
            selected: accent.alpha(pick(0.16, 0.22)), indicator: accent,
            track: on_text(0.16, 0.24), track_on_art: rgba(1.0, 1.0, 1.0, 0.28),
            placeholder: mix(base, tint, 0.75), placeholder_icon: text.alpha(0.38),
            scrim: if light { rgba(0.10, 0.07, 0.14, 0.42) } else { rgba(0.0, 0.0, 0.0, 0.62) },
            shadow: rgba(0.0, 0.0, 0.0, pick(0.30, 0.65)),
            on_art: hex(0xffffff), art_scrim: rgba(0.04, 0.03, 0.06, 0.74), art_border: rgba(1.0, 1.0, 1.0, 0.16),
            glow: accent.alpha(pick(0.20, 0.16)), glow_2: accent_2.alpha(pick(0.16, 0.12)),
            ambient_art: pick(0.22, 0.30),
        }
    }
}

/// Around and behind video, in every theme.
pub const BLACK: Color = Color::BLACK;

/// On a white disc or button over a picture, in every theme.
pub fn ink() -> Color { hex(0x17131f) }

/// The player's controls are white on whatever plays, whatever the theme.
pub fn on_video(c: &Colors) -> Colors {
    let white = hex(0xffffff);
    Colors { text: white, text_2: white.alpha(0.82), text_3: white.alpha(0.62), fill: white.alpha(0.12), fill_hover: white.alpha(0.2), fill_press: white.alpha(0.28),
        border: white.alpha(0.14), border_strong: white.alpha(0.3), track: white.alpha(0.24), ring: white, base: hex(0x000000),
        primary: white, primary_hover: white.alpha(0.9), primary_press: white.alpha(0.8), on_primary: hex(0x111016), ..*c }
}

/// Stands for a film's picture behind the preview of subtitles, from top to bottom.
pub fn scene() -> [(f32, Color); 2] { [(0.0, hex(0x51606f)), (1.0, hex(0x1d2229))] }

/// Behind the names of studios, networks and genres that have no logo.
pub const BRANDS: [[u32; 2]; 8] = [[0x7c3aed, 0x312e81], [0x0f766e, 0x134e4a], [0xb45309, 0x78350f], [0xbe123c, 0x4c0519], [0x1d4ed8, 0x172554], [0x4d7c0f, 0x1a2e05], [0xa21caf, 0x4a044e], [0x0e7490, 0x083344]];

/// `0xRRGGBB`. Rune colours are linear light; palettes are written in sRGB.
pub fn hex(rgb: u32) -> Color {
    let channel = |shift: u32| ((rgb >> shift) & 0xff) as f32 / 255.0;
    rgba(channel(16), channel(8), channel(0), 1.0)
}

/// sRGB channels from 0 to 1.
pub fn rgba(r: f32, g: f32, b: f32, a: f32) -> Color {
    Color { r: srgb_decode(r), g: srgb_decode(g), b: srgb_decode(b), a }
}

/// Mixes in sRGB, as the QML theme did, so derived colours match it exactly.
pub fn mix(a: Color, b: Color, t: f32) -> Color {
    let channel = |a: f32, b: f32| { let a = srgb_encode(a); a + (srgb_encode(b) - a) * t };
    rgba(channel(a.r, b.r), channel(a.g, b.g), channel(a.b, b.b), a.a + (b.a - a.a) * t)
}

const JELLYFIN: ThemeDef = ThemeDef { name: "Jellyfin", default_flavor: "", default_scheme: "blue",
    schemes: &[("blue", "Blue"), ("purple", "Purple"), ("blend", "Blend")],
    flavors: &[("", "", Palette { base: 0x000b25, deep: 0x05081a, text: 0xffffff, muted: 0xbdc3d1, disabled: 0x6b7385,
        tint: 0x151d33, error: 0xff7b7b, success: 0x7fd69a, warning: 0xf2c46d, second: 0xaa5cc3, light: false,
        accents: &[("blue", 0x00a4dc), ("purple", 0xaa5cc3), ("blend", 0x5580d0)] })] };

pub const THEMES: &[ThemeDef] = &[
    ThemeDef { name: "Bloom", default_flavor: "dusk", default_scheme: "lavender",
        schemes: &[("lavender", "Lavender"), ("orchid", "Orchid"), ("rose", "Rose"), ("peach", "Peach"), ("sky", "Sky"), ("mint", "Mint")],
        flavors: &[
            ("dusk", "Dusk", Palette { base: 0x18121f, deep: 0x120d18, text: 0xf5f1fb, muted: 0xcdc3dc, disabled: 0x71678a, tint: 0x2a2139, error: 0xff8f9c, success: 0x93d9ac, warning: 0xf2cd84, second: 0xe2a8ec, light: false,
            accents: &[("lavender", 0xc7b5f7), ("orchid", 0xe2a8ec), ("rose", 0xf3a9c6), ("peach", 0xf6c09f), ("sky", 0xa2c9f4), ("mint", 0x9edcc6)] }),
            ("midnight", "Midnight", Palette { base: 0x0a080d, deep: 0x060508, text: 0xefeaf6, muted: 0xc4bad3, disabled: 0x665d7b, tint: 0x1b1526, error: 0xff8f9c, success: 0x93d9ac, warning: 0xf2cd84, second: 0xdda2e8, light: false,
            accents: &[("lavender", 0xc2b0f5), ("orchid", 0xdda2e8), ("rose", 0xf0a3c1), ("peach", 0xf3bb98), ("sky", 0x9cc4f1), ("mint", 0x97d8c1)] }),
            ("dawn", "Dawn", Palette { base: 0xf8f5fc, deep: 0xf0ebf7, text: 0x271f33, muted: 0x4f4462, disabled: 0x9c93ad, tint: 0xe8e2f1, error: 0xb8304a, success: 0x2c7f50, warning: 0x8a6000, second: 0x9445a3, light: true,
            accents: &[("lavender", 0x6a4fc0), ("orchid", 0x9445a3), ("rose", 0xad4673), ("peach", 0xa85a2e), ("sky", 0x326fae), ("mint", 0x257f62)] }),
        ] },
    JELLYFIN,
    ThemeDef { name: "Rosé Pine", default_flavor: "main", default_scheme: "foam",
        schemes: &[("love", "Love"), ("gold", "Gold"), ("rose", "Rose"), ("pine", "Pine"), ("foam", "Foam"), ("iris", "Iris")],
        flavors: &[
            ("main", "Main", Palette { base: 0x191724, deep: 0x1f1d2e, text: 0xe0def4, muted: 0x908caa, disabled: 0x6e6a86, tint: 0x1f1d2e, error: 0xeb6f92, success: 0x31748f, warning: 0xf6c177, second: 0xc4a7e7, light: false,
            accents: &[("love", 0xeb6f92), ("gold", 0xf6c177), ("rose", 0xebbcba), ("pine", 0x31748f), ("foam", 0x9ccfd8), ("iris", 0xc4a7e7)] }),
            ("moon", "Moon", Palette { base: 0x232136, deep: 0x2a273f, text: 0xe0def4, muted: 0x908caa, disabled: 0x6e6a86, tint: 0x2a273f, error: 0xeb6f92, success: 0x3e8fb0, warning: 0xf6c177, second: 0xc4a7e7, light: false,
            accents: &[("love", 0xeb6f92), ("gold", 0xf6c177), ("rose", 0xea9a97), ("pine", 0x3e8fb0), ("foam", 0x9ccfd8), ("iris", 0xc4a7e7)] }),
            ("dawn", "Dawn", Palette { base: 0xfaf4ed, deep: 0xfffaf3, text: 0x575279, muted: 0x797593, disabled: 0x9893a5, tint: 0xfffaf3, error: 0xb4637a, success: 0x286983, warning: 0xea9d34, second: 0x907aa9, light: true,
            accents: &[("love", 0xb4637a), ("gold", 0xea9d34), ("rose", 0xd7827e), ("pine", 0x286983), ("foam", 0x56949f), ("iris", 0x907aa9)] }),
        ] },
    ThemeDef { name: "Catppuccin", default_flavor: "mocha", default_scheme: "mauve",
        schemes: &[("rosewater", "Rosewater"), ("flamingo", "Flamingo"), ("pink", "Pink"), ("mauve", "Mauve"), ("red", "Red"), ("maroon", "Maroon"), ("peach", "Peach"), ("yellow", "Yellow"), ("green", "Green"), ("teal", "Teal"), ("sky", "Sky"), ("sapphire", "Sapphire"), ("blue", "Blue"), ("lavender", "Lavender")],
        flavors: &[
            ("latte", "Latte", Palette { base: 0xeff1f5, deep: 0xe6e9ef, text: 0x4c4f69, muted: 0x5c5f77, disabled: 0x9ca0b0, tint: 0xccd0da, error: 0xd20f39, success: 0x40a02b, warning: 0xdf8e1d, second: 0x7287fd, light: true,
            accents: &[("rosewater", 0xdc8a78), ("flamingo", 0xdd7878), ("pink", 0xea76cb), ("mauve", 0x8839ef), ("red", 0xd20f39), ("maroon", 0xe64553), ("peach", 0xfe640b), ("yellow", 0xdf8e1d), ("green", 0x40a02b), ("teal", 0x179299), ("sky", 0x04a5e5), ("sapphire", 0x209fb5), ("blue", 0x1e66f5), ("lavender", 0x7287fd)] }),
            ("frappe", "Frappé", Palette { base: 0x303446, deep: 0x292c3c, text: 0xc6d0f5, muted: 0xb5bfe2, disabled: 0x737994, tint: 0x414559, error: 0xe78284, success: 0xa6d189, warning: 0xe5c890, second: 0xbabbf1, light: false,
            accents: &[("rosewater", 0xf2d5cf), ("flamingo", 0xeebebe), ("pink", 0xf4b8e4), ("mauve", 0xca9ee6), ("red", 0xe78284), ("maroon", 0xea999c), ("peach", 0xef9f76), ("yellow", 0xe5c890), ("green", 0xa6d189), ("teal", 0x81c8be), ("sky", 0x99d1db), ("sapphire", 0x85c1dc), ("blue", 0x8caaee), ("lavender", 0xbabbf1)] }),
            ("macchiato", "Macchiato", Palette { base: 0x24273a, deep: 0x1e2030, text: 0xcad3f5, muted: 0xb8c0e0, disabled: 0x6e738d, tint: 0x363a4f, error: 0xed8796, success: 0xa6da95, warning: 0xeed49f, second: 0xb7bdf8, light: false,
            accents: &[("rosewater", 0xf4dbd6), ("flamingo", 0xf0c6c6), ("pink", 0xf5bde6), ("mauve", 0xc6a0f6), ("red", 0xed8796), ("maroon", 0xee99a0), ("peach", 0xf5a97f), ("yellow", 0xeed49f), ("green", 0xa6da95), ("teal", 0x8bd5ca), ("sky", 0x91d7e3), ("sapphire", 0x7dc4e4), ("blue", 0x8aadf4), ("lavender", 0xb7bdf8)] }),
            ("mocha", "Mocha", Palette { base: 0x1e1e2e, deep: 0x181825, text: 0xcdd6f4, muted: 0xbac2de, disabled: 0x6c7086, tint: 0x313244, error: 0xf38ba8, success: 0xa6e3a1, warning: 0xf9e2af, second: 0xb4befe, light: false,
            accents: &[("rosewater", 0xf5e0dc), ("flamingo", 0xf2cdcd), ("pink", 0xf5c2e7), ("mauve", 0xcba6f7), ("red", 0xf38ba8), ("maroon", 0xeba0ac), ("peach", 0xfab387), ("yellow", 0xf9e2af), ("green", 0xa6e3a1), ("teal", 0x94e2d5), ("sky", 0x89dceb), ("sapphire", 0x74c7ec), ("blue", 0x89b4fa), ("lavender", 0xb4befe)] }),
        ] },
];

#[cfg(test)]
mod tests {
    use super::*;

    fn luminance(c: Color) -> f32 {
        0.2126 * c.r + 0.7152 * c.g + 0.0722 * c.b
    }

    #[test]
    fn body_text_is_legible_in_every_variant() {
        for theme in THEMES {
            for (flavor, _, _) in theme.flavors {
                let c = colors(theme.name, flavor, "");
                let (a, b) = (luminance(c.text), luminance(c.base));
                let contrast = (a.max(b) + 0.05) / (a.min(b) + 0.05);
                // WCAG AA. The published Rosé Pine Dawn palette reaches 6.7.
                assert!(contrast >= 4.5, "{} {flavor}: {contrast}", theme.name);
            }
        }
    }

    #[test]
    fn mixing_happens_in_srgb() {
        let grey = mix(hex(0x000000), hex(0xffffff), 0.5);
        assert!((srgb_encode(grey.r) - 0.5).abs() < 1e-3);
    }

    #[test]
    fn unknown_ids_use_the_defaults() {
        assert_eq!(colors("Nope", "x", "y"), colors("Bloom", "dusk", "lavender"));
        assert_eq!(colors("Catppuccin", "", ""), colors("Catppuccin", "mocha", "mauve"));
    }

    #[test]
    fn every_scheme_has_a_colour_in_every_flavor() {
        for theme in THEMES {
            for (flavor, _, palette) in theme.flavors {
                for (scheme, _) in theme.schemes {
                    assert!(palette.accents.iter().any(|a| a.0 == *scheme), "{} {flavor} {scheme}", theme.name);
                }
            }
        }
    }
}
