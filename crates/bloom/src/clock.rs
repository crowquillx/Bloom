//! The time of day, as people write it where Bloom runs.

use std::sync::LazyLock;

static TWELVE: LazyLock<bool> = LazyLock::new(|| {
    let name = ["LC_ALL", "LC_TIME", "LANG"].into_iter().find_map(|name| std::env::var(name).ok().filter(|value| !value.is_empty()));
    // Windows has no such variables.
    name.or_else(|| rune::system_languages().into_iter().next()).is_some_and(|name| in_twelve(&name))
});

/// Whether a locale such as "en_US.UTF-8" counts to twelve twice a day.
fn in_twelve(locale: &str) -> bool {
    let place = locale.split(['.', '@']).next().unwrap_or_default().split(['_', '-']).nth(1).unwrap_or_default().to_uppercase();
    matches!(place.as_str(), "US" | "CA" | "AU" | "NZ" | "IN" | "PK" | "BD" | "PH" | "MY" | "EG" | "SA" | "AE" | "JO" | "CO" | "MX" | "KR") && !locale.starts_with("fr")
}

pub fn is_12_hour() -> bool { *TWELVE }

pub fn text(hour: i8, minute: i8) -> String { written(hour, minute, is_12_hour()) }

fn written(hour: i8, minute: i8, twelve: bool) -> String {
    if !twelve { return format!("{hour:02}:{minute:02}"); }
    format!("{}:{minute:02} {}", if hour % 12 == 0 { 12 } else { hour % 12 }, if hour < 12 { "AM" } else { "PM" })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn midnight_and_noon_are_twelve() {
        assert_eq!([(0, 5), (12, 0), (21, 45)].map(|(hour, minute)| written(hour, minute, true)), ["12:05 AM", "12:00 PM", "9:45 PM"]);
        assert_eq!(written(7, 5, false), "07:05");
        assert!(in_twelve("en_US.UTF-8") && !in_twelve("en_GB.UTF-8") && !in_twelve("fr_CA") && !in_twelve("C"));
    }
}
