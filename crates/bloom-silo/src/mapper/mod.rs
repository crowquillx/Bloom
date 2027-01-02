//! Wire JSON to canonical models. Entries without an ID, and values out of range, are dropped.

pub(crate) mod airing;
pub(crate) mod artwork;
pub(crate) mod badges;
pub(crate) mod collections;
pub(crate) mod item;
pub(crate) mod people;
pub(crate) mod segments;
pub(crate) mod sessions;
pub(crate) mod state;
pub(crate) mod versions;

/// Whether a time from a server is a real position that fits in milliseconds.
pub(crate) fn is_position(seconds: f64) -> bool {
    seconds.is_finite() && seconds >= 0.0 && seconds * 1000.0 <= i64::MAX as f64
}

/// Seconds as milliseconds; 0 for anything that is not a position.
pub(crate) fn milliseconds(seconds: f64) -> i64 {
    if is_position(seconds) {
        (seconds * 1000.0).round() as i64
    } else {
        0
    }
}
