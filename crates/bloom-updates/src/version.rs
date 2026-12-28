use std::cmp::Ordering;

use crate::{Build, Manifest, UpdateChannel};

/// The leading dot-separated numbers of a version; a suffix such as `-rc1` does not count. Text
/// without any is `0.0.0`.
fn numbers(version: &str) -> Vec<u64> {
    let mut numbers = Vec::new();
    for part in version.trim().split('.') {
        let digits = part.find(|c: char| !c.is_ascii_digit()).unwrap_or(part.len());
        let Ok(number) = part[..digits].parse() else { break };
        numbers.push(number);
        if digits < part.len() { break; }
    }
    if numbers.is_empty() { vec![0, 0, 0] } else { numbers }
}

fn compare(a: &str, b: &str) -> Ordering { numbers(a).cmp(&numbers(b)) }

/// Whether `manifest`, read for the channel `selected`, should be offered to `current`.
pub(crate) fn is_newer(manifest: &Manifest, current: &Build, selected: UpdateChannel) -> bool {
    if !manifest.rollout_enabled { return false; }
    if selected != current.channel {
        // Switching offers the other channel's build, but never one with an older base version,
        // for example stable 0.7.1 to a dev 0.8.0.
        let marker = format!("{}:{}:{}", current.channel.as_str(), current.version, current.id);
        return manifest.marker() != marker && compare(&manifest.version, &current.version).is_ge();
    }
    match selected {
        // Dev build ids start with a fixed-width timestamp, so text order is build order.
        UpdateChannel::Dev => manifest.build() > current.id.as_str(),
        UpdateChannel::Stable => compare(&manifest.version, &current.version).is_gt(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::tests::manifest;
    use UpdateChannel::{Dev, Stable};

    fn build(version: &str, channel: UpdateChannel, id: &str) -> Build { Build { version: version.into(), channel, id: id.into() } }

    #[test]
    fn versions_compare_by_number() {
        for (a, b, order) in [
            ("0.10.0", "0.9.9", Ordering::Greater), ("1.0.0-rc1", "1.0.0", Ordering::Equal), ("junk", "0.0.0", Ordering::Equal),
            ("0.8", "0.8.0", Ordering::Less), (" 1.2.3 ", "1.2.3", Ordering::Equal), ("1.2x.9", "1.2", Ordering::Equal),
        ] { assert_eq!(compare(a, b), order, "{a} {b}"); }
    }

    #[test]
    fn stable_compares_versions_and_dev_compares_builds() {
        let current = build("0.8.0", Stable, "0.8.0");
        assert!(is_newer(&manifest(Stable, "0.8.1"), &current, Stable));
        assert!(!is_newer(&manifest(Stable, "0.8.0"), &current, Stable));
        assert!(!is_newer(&manifest(Stable, "0.7.9"), &current, Stable));
        assert!(!is_newer(&Manifest { rollout_enabled: false, ..manifest(Stable, "0.9.0") }, &current, Stable));

        let current = build("0.8.0", Dev, "20260810120000-abc");
        let dev = |id: &str| Manifest { build_id: id.into(), ..manifest(Dev, "0.8.0") };
        assert!(is_newer(&dev("20260811000000-000"), &current, Dev));
        assert!(!is_newer(&dev("20260810120000-abc"), &current, Dev));
        assert!(!is_newer(&dev("20260809235959-fff"), &current, Dev));
        // Without a build id the publishing time stands in.
        assert!(!is_newer(&Manifest { published_at: "2025".into(), ..dev("") }, &current, Dev));
    }

    #[test]
    fn switching_channels_never_downgrades() {
        for (own, other) in [(Stable, Dev), (Dev, Stable)] {
            let current = build("0.8.0", own, "0.8.0");
            assert!(!is_newer(&manifest(other, "0.7.9"), &current, other));
            assert!(is_newer(&manifest(other, "0.8.0"), &current, other));
            assert!(is_newer(&manifest(other, "0.9.0"), &current, other));
        }
    }
}
