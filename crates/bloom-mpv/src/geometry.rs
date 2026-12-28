//! Where the UI wants the video, and the native pixels that covers.

/// The video area in logical window coordinates, plus the window's scale factor.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Viewport { pub x: f64, pub y: f64, pub width: f64, pub height: f64, pub scale: f64 }

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PixelRect { pub x: i32, pub y: i32, pub width: i32, pub height: i32 }

impl Viewport {
    pub fn is_empty(&self) -> bool { self.width <= 0.0 || self.height <= 0.0 }

    /// Rounds edges, not sizes, so neighbouring rectangles still touch. With a known native client
    /// size, edges within one logical pixel of the client's edge snap to it: the UI rounds its
    /// logical size, and a full-window video must not leave a seam.
    pub fn to_native(self, client: Option<(i32, i32)>) -> PixelRect {
        let scale = if self.scale > 0.0 { self.scale } else { 1.0 };
        let round = |edge: f64| (edge * scale).round() as i32;
        let (mut left, mut right) = (round(self.x), round(self.x + self.width));
        let (mut top, mut bottom) = (round(self.y), round(self.y + self.height));
        if let Some((width, height)) = client {
            let slack = scale.ceil() as i32;
            let snap = |edge: i32, bound: i32| if (edge - bound).abs() <= slack { bound } else { edge };
            left = snap(left, 0).clamp(0, width.max(0));
            top = snap(top, 0).clamp(0, height.max(0));
            right = snap(right, width).clamp(left, width.max(left));
            bottom = snap(bottom, height).clamp(top, height.max(top));
        }
        PixelRect { x: left, y: top, width: right - left, height: bottom - top }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view(x: f64, y: f64, width: f64, height: f64, scale: f64) -> Viewport { Viewport { x, y, width, height, scale } }
    fn rect(x: i32, y: i32, width: i32, height: i32) -> PixelRect { PixelRect { x, y, width, height } }

    #[test]
    fn full_window_viewport_covers_native_client() {
        for (client, scale) in [((3840, 2160), 1.0), ((3840, 2160), 1.5), ((3840, 2160), 3.0), ((3840, 2016), 3.0),
            ((1920, 1080), 1.25), ((1003, 565), 1.5), ((1001, 667), 1.75)] {
            let logical = |native: i32| (f64::from(native) / scale).round();
            assert_eq!(view(0.0, 0.0, logical(client.0), logical(client.1), scale).to_native(Some(client)), rect(0, 0, client.0, client.1));
        }
    }

    #[test]
    fn inset_viewport_scales_position_and_size() {
        let inset = view(339.2, 155.52, 921.6, 518.4, 3.0);
        assert_eq!(inset.to_native(Some((3840, 2160))), rect(1018, 467, 2764, 1555));
        assert_eq!(Viewport { scale: 1.0, ..inset }.to_native(None), rect(339, 156, 922, 518));
    }

    #[test]
    fn adjacent_rects_tile_without_gaps() {
        let left = view(0.0, 0.0, 333.5, 100.0, 1.5).to_native(None);
        let right = view(333.5, 0.0, 333.5, 100.0, 1.5).to_native(None);
        assert_eq!(left.x + left.width, right.x);
    }

    #[test]
    fn clamps_to_native_client() {
        assert_eq!(view(-20.0, -20.0, 2000.0, 2000.0, 2.0).to_native(Some((1920, 1080))), rect(0, 0, 1920, 1080));
        assert_eq!(view(0.0, 0.0, 640.0, 360.0, 0.0).to_native(None), rect(0, 0, 640, 360));
    }
}
