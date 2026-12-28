//! Reading the dates providers send.

use jiff::Timestamp;
use jiff::civil::{Date, DateTime};
use jiff::tz::TimeZone;

/// An instant in ISO 8601. Jellyfin sends seven fractional digits. A value without an offset, or
/// a bare date, counts as UTC, so ordering does not depend on this machine's zone.
pub fn parse_instant(text: &str) -> Option<Timestamp> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    text.parse::<Timestamp>().ok().or_else(|| {
        let civil = text.parse::<DateTime>().ok()?;
        Some(civil.to_zoned(TimeZone::UTC).ok()?.timestamp())
    })
}

/// [`parse_instant`] in milliseconds since the epoch.
pub fn parse_epoch_ms(text: &str) -> Option<i64> {
    parse_instant(text).map(Timestamp::as_millisecond)
}

/// The calendar date a `YYYY-MM-DD` or longer ISO 8601 text starts with.
pub fn parse_calendar_date(text: &str) -> Option<Date> {
    let day = text.get(..10)?;
    let shaped = day.bytes().enumerate().all(|(i, b)| {
        if i == 4 || i == 7 {
            b == b'-'
        } else {
            b.is_ascii_digit()
        }
    });
    shaped.then(|| day.parse().ok()).flatten()
}
