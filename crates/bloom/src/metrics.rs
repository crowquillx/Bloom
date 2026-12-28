//! Sizes for both layouts. Screens read these and never write a bare pixel value.

/// How Bloom is used. Chosen in onboarding and in Settings > Display. On a TV everything scales with
/// the screen and focus moves with arrows or a pad. A desk gets fixed density, a sidebar and hover.
pub use bloom_config::config::LayoutMode;

/// Height and width of the canvas ten-foot tokens are drawn on (docs/responsive.md).
const CANVAS_H: f32 = 1272.0;
const CANVAS_W: f32 = CANVAS_H * 16.0 / 9.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Metrics {
    pub mode: LayoutMode,
    pub window: (f32, f32),
    /// Points per design unit.
    pub scale: f32,
    pub grid_columns: usize,

    pub hero: f32, pub display: f32, pub header: f32, pub title: f32,
    pub medium: f32, pub body: f32, pub small: f32, pub caption: f32,
    pub icon: f32, pub icon_nav: f32,

    pub space_xs: f32, pub space_s: f32, pub space_m: f32, pub space_l: f32, pub space_xl: f32,
    pub page_x: f32, pub page_top: f32, pub page_bottom: f32,
    pub section_gap: f32, pub section_title_gap: f32, pub control_gap: f32, pub dialog_pad: f32,

    pub radius_s: f32, pub radius_control: f32, pub radius_l: f32, pub radius_dialog: f32,
    pub radius_art: f32, pub radius_panel: f32,

    pub button_s: f32, pub button_m: f32, pub button_l: f32, pub button_hero: f32,
    pub button_pad: f32,

    pub nav_inset: f32, pub nav_h: f32, pub nav_item_h: f32,
    /// Width of the desktop sidebar; 0 in ten-foot, whose bar floats over the page.
    pub sidebar_w: f32,

    pub poster_w: f32, pub landscape_w: f32, pub caption_h: f32, pub card_gap: f32,
    /// Room around cards for the focus lift.
    pub shelf_room: f32,
    pub focus_scale: f32, pub ring_w: f32, pub ring_gap: f32,
    pub progress_h: f32, pub logo_h: f32, pub hero_copy_w: f32,
    /// Where the first shelf starts below a hero.
    pub hero_h: f32,
}

impl Metrics {
    pub fn new(mode: LayoutMode, window: (f32, f32), user_scale: f32) -> Self {
        let user_scale = if user_scale.is_finite() { user_scale.clamp(0.5, 2.0) } else { 1.0 };
        match mode {
            LayoutMode::TenFoot => Self::ten_foot(window, user_scale),
            LayoutMode::Desktop => Self::desktop(window, user_scale),
        }
    }

    pub fn is_desktop(&self) -> bool { self.mode == LayoutMode::Desktop }

    /// `n` design units in points, rounded so edges stay crisp.
    pub fn px(&self, n: f32) -> f32 { (n * self.scale).round() }

    pub fn poster_h(&self) -> f32 { (self.poster_w * 1.5).round() }
    pub fn landscape_h(&self) -> f32 { (self.landscape_w * 9.0 / 16.0).round() }

    /// Width left for page content.
    pub fn content_w(&self) -> f32 { (self.window.0 - self.sidebar_w).max(0.0) }

    /// Poster width that fills the content width with `grid_columns` cards.
    pub fn grid_card_w(&self) -> f32 {
        let columns = self.grid_columns as f32;
        ((self.content_w() - 2.0 * self.page_x - (columns - 1.0) * self.card_gap) / columns).floor().max(1.0)
    }

    fn ten_foot(window: (f32, f32), user_scale: f32) -> Self {
        let (w, h) = (window.0.max(1.0), window.1.max(1.0));
        let scale = (h / CANVAS_H).min(w / CANVAS_W) * user_scale;
        let px = |n: f32| (n * scale).round();
        // Wider than 16:9 shows more cards of the same size.
        let extra = ((w / h) / (16.0 / 9.0)).max(1.0);
        Self {
            mode: LayoutMode::TenFoot, window, scale, grid_columns: (7.0 * extra).round() as usize,
            // At 1080p these are 25, 21 and 19 px for body, small and caption.
            hero: px(92.0), display: px(62.0), header: px(38.0), title: px(34.0),
            medium: px(30.0), body: px(29.0), small: px(25.0), caption: px(22.0),
            icon: px(30.0), icon_nav: px(34.0),
            space_xs: px(8.0 * 0.5).max(4.0), space_s: px(8.0), space_m: px(20.0), space_l: px(32.0), space_xl: px(40.0),
            page_x: px(96.0), page_top: px(34.0) + px(76.0) + px(30.0), page_bottom: px(64.0),
            section_gap: px(60.0), section_title_gap: px(18.0), control_gap: px(16.0), dialog_pad: px(40.0),
            radius_s: px(10.0), radius_control: px(16.0), radius_l: px(22.0), radius_dialog: px(30.0),
            radius_art: px(20.0), radius_panel: px(32.0),
            button_s: px(52.0), button_m: px(60.0), button_l: px(68.0), button_hero: px(84.0), button_pad: px(30.0),
            nav_inset: px(34.0), nav_h: px(76.0), nav_item_h: px(64.0), sidebar_w: 0.0,
            poster_w: px(268.0), landscape_w: px(456.0), caption_h: px(96.0), card_gap: px(30.0), shelf_room: px(38.0),
            focus_scale: 1.05, ring_w: px(4.0).max(2.0), ring_gap: px(4.0).max(1.0),
            progress_h: px(6.0).max(1.0), logo_h: px(210.0), hero_copy_w: px(980.0), hero_h: (h * 0.60).round(),
        }
    }

    fn desktop(window: (f32, f32), scale: f32) -> Self {
        let px = |n: f32| (n * scale).round();
        let (sidebar_w, page_x, gap) = (px(232.0), px(32.0), px(18.0));
        // As many columns as keep posters near 172 points wide.
        let room = window.0 - sidebar_w - 2.0 * page_x;
        let grid_columns = (((room + gap) / (px(172.0) + gap)).round() as usize).clamp(2, 14);
        Self {
            mode: LayoutMode::Desktop, window, scale, grid_columns,
            hero: px(44.0), display: px(30.0), header: px(18.0), title: px(18.0),
            medium: px(15.0), body: px(14.0), small: px(13.0), caption: px(12.0),
            icon: px(18.0), icon_nav: px(20.0),
            space_xs: px(4.0), space_s: px(6.0), space_m: px(12.0), space_l: px(18.0), space_xl: px(24.0),
            page_x, page_top: px(28.0), page_bottom: px(40.0),
            section_gap: px(30.0), section_title_gap: px(8.0), control_gap: px(8.0), dialog_pad: px(24.0),
            radius_s: px(6.0), radius_control: px(8.0), radius_l: px(12.0), radius_dialog: px(14.0),
            radius_art: px(10.0), radius_panel: px(14.0),
            button_s: px(28.0), button_m: px(34.0), button_l: px(38.0), button_hero: px(42.0), button_pad: px(16.0),
            nav_inset: px(12.0), nav_h: px(48.0), nav_item_h: px(34.0), sidebar_w,
            poster_w: px(164.0), landscape_w: px(284.0), caption_h: px(50.0), card_gap: gap, shelf_room: px(10.0),
            focus_scale: 1.0, ring_w: px(2.0), ring_gap: px(2.0),
            progress_h: px(4.0), logo_h: px(112.0), hero_copy_w: px(520.0),
            hero_h: px(430.0).min((window.1 * 0.62).round()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ten_foot_keeps_every_element_the_same_fraction_of_the_screen() {
        let share = |size: (f32, f32)| Metrics::new(LayoutMode::TenFoot, size, 1.0).poster_w / size.1;
        let reference = share((1920.0, 1080.0));
        for size in [(1280.0, 720.0), (2560.0, 1440.0), (3840.0, 2160.0), (3440.0, 1440.0)] {
            assert!((share(size) - reference).abs() < 0.002, "{size:?}");
        }
        let columns = |size| Metrics::new(LayoutMode::TenFoot, size, 1.0).grid_columns;
        assert_eq!((columns((1920.0, 1080.0)), columns((3440.0, 1440.0))), (7, 9));
    }

    #[test]
    fn a_narrow_ten_foot_window_is_fitted_by_width() {
        let tall = Metrics::new(LayoutMode::TenFoot, (1024.0, 768.0), 1.0);
        assert!((tall.scale - 1024.0 / CANVAS_W).abs() < 1e-4);
    }

    #[test]
    fn desktop_keeps_density_and_adds_columns() {
        let at = |w| Metrics::new(LayoutMode::Desktop, (w, 900.0), 1.0);
        assert_eq!(at(1100.0).body, at(2400.0).body);
        assert!(at(2400.0).grid_columns > at(1100.0).grid_columns);
        for width in [720.0, 1100.0, 1440.0, 2400.0] {
            let card = at(width).grid_card_w();
            assert!((120.0..=230.0).contains(&card), "{width}: {card}");
        }
    }

    #[test]
    fn a_broken_saved_scale_falls_back() {
        assert_eq!(Metrics::new(LayoutMode::Desktop, (1200.0, 800.0), f32::NAN).body, 14.0);
    }
}
