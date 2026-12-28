//! Which pointer events mean that somebody is there.

/// In logical pixels. Sensors drift and scenes repeat the position of a resting pointer.
const THRESHOLD: f64 = 8.0;

/// Tells a moved pointer from one that rests. Feed it global positions.
#[derive(Clone, Copy, Debug, Default)]
pub struct PointerPresence { last: Option<(f64, f64)> }

impl PointerPresence {
    /// The pointer entered a window, or a window opened under it: nobody moved it.
    pub fn entered(&mut self, x: f64, y: f64) { self.last = Some((x, y)); }

    /// The application was activated or left; the next position says nothing.
    pub fn forget(&mut self) { self.last = None; }

    /// True when the pointer was moved by hand.
    pub fn moved(&mut self, x: f64, y: f64) -> bool {
        let Some((last_x, last_y)) = self.last else {
            self.last = Some((x, y));
            return false;
        };
        if (x - last_x).hypot(y - last_y) < THRESHOLD { return false; }
        self.last = Some((x, y));
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_real_movement_counts() {
        let mut pointer = PointerPresence::default();
        assert!(!pointer.moved(100.0, 100.0));
        assert!(!pointer.moved(103.0, 104.0));
        assert!(!pointer.moved(100.0, 107.0));
        assert!(pointer.moved(100.0, 108.0));
        pointer.entered(500.0, 500.0);
        assert!(!pointer.moved(501.0, 500.0));
        pointer.forget();
        assert!(!pointer.moved(900.0, 900.0));
        assert!(pointer.moved(920.0, 900.0));
    }
}
