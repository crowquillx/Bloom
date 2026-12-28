//! The sleep timer and "Still watching?".

use bloom_policy::sleep_timer::{GRACE_SECONDS, PlaybackEnd, PlaybackStart, SleepTimer};
use bloom_policy::still_watching::{
    AutoplayChain, DEFAULT_THRESHOLD, THRESHOLD_CHOICES, normalize_threshold,
};

fn chain(length: u32) -> AutoplayChain {
    (0..length).fold(AutoplayChain::default(), |chain, _| chain.after_start(true))
}

#[test]
fn counts_the_autoplay_chain() {
    // A manual start, then three episodes nobody touched.
    let mut count = chain(7).after_start(false);
    assert!(count.is_empty());
    for autoplayed in 1..=3 {
        assert!(!count.should_ask(3));
        count = count.after_start(true);
        assert_eq!(count.len(), autoplayed);
    }
    assert!(count.should_ask(3));
    assert!(count.after_input().is_empty());
    assert!(!count.after_input().should_ask(3));
    assert!(count.after_start(false).is_empty());

    assert!(!chain(100).should_ask(0));
    for threshold in 2..=5_i32 {
        let length = threshold.unsigned_abs();
        assert!(!chain(length - 1).should_ask(threshold));
        assert!(chain(length).should_ask(threshold));
        assert!(chain(length + 1).should_ask(threshold));
    }
}

#[test]
fn normalizes_still_watching_thresholds() {
    assert_eq!(THRESHOLD_CHOICES, [0, 2, 3, 4, 5]);
    assert_eq!(DEFAULT_THRESHOLD, 3);
    for (threshold, expected) in [(0, 0), (-3, 0), (1, 2), (4, 4), (12, 5)] {
        assert_eq!(normalize_threshold(threshold), expected);
    }
    assert!(chain(2).should_ask(1));
    assert!(!chain(4).should_ask(12));
    assert!(chain(5).should_ask(12));
}

#[test]
fn normalizes_sleep_timer_choices() {
    let choices = [0, 15, 30, 45, 60, 90, -1].map(SleepTimer::from_minutes);
    assert_eq!(choices, SleepTimer::CHOICES);
    for unknown in [20, -2, 17, -15] {
        assert_eq!(SleepTimer::from_minutes(unknown), SleepTimer::Off);
    }
    assert_eq!(SleepTimer::Minutes(15).duration_seconds(), Some(15 * 60));
    assert_eq!(SleepTimer::Minutes(90).duration_seconds(), Some(90 * 60));
    assert_eq!(SleepTimer::EndOfItem.duration_seconds(), None);
    assert_eq!(SleepTimer::Off.duration_seconds(), None);
    assert_eq!(GRACE_SECONDS, 30);
}

#[test]
fn sleep_timer_at_the_end_of_a_playback() {
    use PlaybackEnd::{Failed, Finished, Stopped};
    let timer = SleepTimer::Minutes(30);
    let end_of_item = SleepTimer::EndOfItem;
    for (timer, end, survives, fires) in [
        (timer, Finished, true, false),
        (timer, Failed, true, false),
        (timer, Stopped, false, false),
        (end_of_item, Finished, false, true),
        (end_of_item, Failed, true, false),
        (end_of_item, Stopped, false, false),
        (SleepTimer::Off, Finished, false, false),
    ] {
        assert_eq!(timer.survives(end), survives, "{timer:?} {end:?}");
        assert_eq!(timer.fires_at(end), fires, "{timer:?} {end:?}");
    }
}

#[test]
fn sleep_timer_for_the_next_playback() {
    use PlaybackStart::{EpisodeSkip, New, UpNext};
    // The running timer, the default, and what comes of them.
    for (running, default, start, expected) in [
        (45, 0, UpNext, 45),
        (-1, 30, UpNext, 0),
        (0, 30, UpNext, 0),
        (45, 0, EpisodeSkip, 45),
        (-1, 30, EpisodeSkip, -1),
        (0, 30, EpisodeSkip, 0),
        (45, 0, New, 0),
        (0, 60, New, 60),
        (0, -1, New, -1),
        (0, 22, New, 0),
    ] {
        let [running, default, expected] =
            [running, default, expected].map(SleepTimer::from_minutes);
        assert_eq!(running.for_next(default, start), expected);
    }
}
