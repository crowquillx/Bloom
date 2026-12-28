//! When a display already shows a frame rate well enough.

/// The frame rates whose modes Windows names by the truncated integer, such as 23 for 23.976.
/// Add families such as 47.952 or 119.88 here once refresh matching supports them.
const FRACTIONAL_FAMILIES: [i32; 3] = [23, 29, 59];

/// The truncated rate for targets strictly inside a fractional family.
pub(super) fn fractional_family(target: f64) -> Option<i32> {
    FRACTIONAL_FAMILIES.into_iter().find(|low| target > f64::from(*low) && target < f64::from(low + 1))
}

/// Each frame is shown the same whole number of times, at least twice.
pub(super) fn is_compatible_multiple(current: f64, target: f64) -> bool {
    if current <= 0.0 || target <= 0.0 || current <= target { return false; }
    let ratio = current / target;
    // The drift covers fractional rates on integer modes and the reverse.
    ratio.round() >= 2.0 && (ratio - ratio.round()).abs() <= 0.01
}

/// `integer_modes` is set where the system reports 23, 29 and 59 for the fractional modes. Only
/// those exact integers count: a wide tolerance would take a true 24 Hz mode for 23.976.
pub(super) fn is_same_rate(current: f64, target: f64, integer_modes: bool) -> bool {
    if current <= 0.0 || target <= 0.0 { return false; }
    match fractional_family(target) {
        Some(low) if integer_modes && current.round() as i32 == low => true,
        Some(_) => (current - target).abs() < 0.01,
        None => (current - target).abs() < 0.1,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whole_multiples_keep_the_cadence() {
        for (current, target, expected) in [
            (60.0, 30.0, true), (120.0, 24.0, true), (59.94, 29.97, true), (119.88, 23.976, true), (48.0, 23.976, true),
            (60.0, 24.0, false), (60.0, 60.0, false), (24.0, 48.0, false), (60.0, 25.0, false), (0.0, 24.0, false), (60.0, 0.0, false),
        ] {
            assert_eq!(is_compatible_multiple(current, target), expected, "{current} for {target}");
        }
    }

    #[test]
    fn fractional_modes_are_not_confused_with_whole_ones() {
        for (current, target, integer_modes, expected) in [
            (23.0, 23.976, true, true), (23.0, 23.976, false, false), (24.0, 23.976, true, false), (23.976, 23.976, false, true),
            (59.0, 59.94, true, true), (60.0, 59.94, true, false), (29.0, 29.97, true, true), (24.0, 24.0, true, true),
            (59.95, 60.0, false, true), (59.94, 60.0, false, true), (59.8, 60.0, false, false), (0.0, 24.0, true, false),
        ] {
            assert_eq!(is_same_rate(current, target, integer_modes), expected, "{current} for {target}");
        }
    }
}
