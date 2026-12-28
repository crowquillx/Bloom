use std::hash::{BuildHasher, Hasher, RandomState};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use bloom_models::RetryPolicy;

use crate::Headers;

/// The pause after failed attempt number `attempt`, counted from zero.
pub(crate) fn backoff(policy: &RetryPolicy, attempt: u32) -> Duration {
    // Spreading retries needs no better source than the hasher's random keys.
    policy.backoff_delay(attempt, RandomState::new().build_hasher().finish() as f64 / u64::MAX as f64)
}

/// How long the server asked to wait, in seconds or as an HTTP date, capped at `max`.
pub fn retry_after(headers: &Headers, max: Duration) -> Option<Duration> {
    let value = headers.get("Retry-After")?.trim();
    let delay = match value.parse::<u64>() {
        Ok(seconds) => Duration::from_secs(seconds),
        Err(_) => parse_http_date(value)?.duration_since(SystemTime::now()).unwrap_or_default(),
    };
    Some(delay.min(max))
}

/// Parses `Sun, 06 Nov 1994 08:49:37 GMT`, the only form a server may send today.
fn parse_http_date(text: &str) -> Option<SystemTime> {
    let mut parts = text.split_once(',')?.1.split_ascii_whitespace();
    let day: i64 = parts.next()?.parse().ok().filter(|day| (1..=31).contains(day))?;
    let month = parts.next()?;
    let month = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"]
        .iter().position(|name| name.eq_ignore_ascii_case(month))? as i64 + 1;
    let year: i64 = parts.next()?.parse().ok().filter(|year| (1970..=9999).contains(year))?;
    let mut clock = parts.next()?.split(':').map(|part| part.parse::<i64>().ok());
    let (hour, minute, second) = (clock.next()??, clock.next()??, clock.next()??);
    let zone = parts.next()?;
    if !matches!(zone, "GMT" | "UTC" | "+0000") || parts.next().is_some() || clock.next().is_some()
        || !(0..24).contains(&hour) || !(0..60).contains(&minute) || !(0..=60).contains(&second) { return None; }
    // Days since 1970 in the proleptic Gregorian calendar, with the year starting in March.
    let (y, m) = if month <= 2 { (year - 1, month + 9) } else { (year, month - 3) };
    let days = 365 * y + y / 4 - y / 100 + y / 400 + (153 * m + 2) / 5 + day - 1 - 719_468;
    let seconds = u64::try_from(days * 86_400 + hour * 3600 + minute * 60 + second).ok()?;
    Some(UNIX_EPOCH + Duration::from_secs(seconds))
}

#[cfg(test)]
mod tests {
    use super::*;

    const CAP: Duration = Duration::from_millis(250);

    fn asked(value: &str) -> Option<Duration> { retry_after(&Headers::from_iter([("retry-after", value)]), CAP) }

    #[test]
    fn retry_after_is_bounded() {
        assert_eq!(asked("7"), Some(CAP));
        assert_eq!(asked("0"), Some(Duration::ZERO));
        assert_eq!(asked("Fri, 31 Dec 9999 23:59:59 GMT"), Some(CAP));
        assert_eq!(asked("Sun, 06 Nov 1994 08:49:37 GMT"), Some(Duration::ZERO));
        assert_eq!(asked("invalid"), None);
        assert_eq!(asked("-5"), None);
        assert_eq!(retry_after(&Headers::new(), CAP), None);
    }

    #[test]
    fn http_dates_land_on_the_right_second() {
        let parsed = |text| parse_http_date(text).unwrap().duration_since(UNIX_EPOCH).unwrap().as_secs();
        assert_eq!(parsed("Sun, 06 Nov 1994 08:49:37 GMT"), 784_111_777);
        assert_eq!(parsed("Thu, 29 Feb 2024 00:00:00 GMT"), 1_709_164_800);
        assert_eq!(parsed("Thu, 01 Jan 1970 00:00:00 GMT"), 0);
        assert!(parse_http_date("Sun, 06 Nov 1994 25:49:37 GMT").is_none());
    }

    #[test]
    fn backoff_doubles_up_to_the_cap_with_bounded_jitter() {
        let policy = RetryPolicy { jitter_ratio: 0.0, max_delay: Duration::from_secs(5), ..RetryPolicy::default() };
        let seconds: Vec<u64> = [0, 1, 2, 3, 40].map(|n| backoff(&policy, n).as_secs()).into();
        assert_eq!(seconds, [1, 2, 4, 5, 5]);
        let jittered = RetryPolicy { jitter_ratio: 0.2, ..policy };
        for _ in 0..100 {
            let delay = backoff(&jittered, 1).as_secs_f64();
            assert!((1.6..=2.4).contains(&delay), "{delay}");
        }
        assert_eq!(backoff(&RetryPolicy { base_delay: Duration::ZERO, ..policy }, 2), Duration::ZERO);
    }
}
