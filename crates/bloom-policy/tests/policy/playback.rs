//! Completion, what follows a playback, and seeking.

use bloom_models::MediaType;
use bloom_policy::completion::{
    ContentKind, EndedPlayback, EpisodeContext, PostPlaybackScreen, PrefetchInput,
    is_usable_prefetch,
};
use bloom_policy::seek::{Seek, StreamWindow};

use crate::item;

#[test]
fn extras_play_alone_without_touching_the_parent() {
    for (name, kind) in [
        ("extra", ContentKind::Extra),
        (" Extra ", ContentKind::Extra),
        ("", ContentKind::Feature),
        ("trailer", ContentKind::Feature),
    ] {
        assert_eq!(ContentKind::from_name(name), kind);
    }
    assert_eq!(ContentKind::Extra.as_str(), "extra");
    assert_eq!(ContentKind::Feature.as_str(), "feature");
    let rules = |kind: ContentKind| {
        [
            kind.resumes_from_requested_position(),
            kind.keeps_series_context(),
            kind.allows_next_episode(),
            kind.allows_up_next(),
            kind.saves_track_picks(),
            kind.saves_subtitle_delay(),
        ]
    };
    assert_eq!(rules(ContentKind::Feature), [true; 6]);
    assert_eq!(rules(ContentKind::Extra), [false; 6]);
}

#[test]
fn evaluates_completion_and_prefetch_thresholds() {
    let episode = EndedPlayback {
        item_id: "episode",
        series_id: "series",
        position_seconds: 90.0,
        duration_seconds: 100.0,
        threshold_percent: 90,
        ..EndedPlayback::default()
    };
    assert!(episode.is_completed_episode());
    let short = EndedPlayback {
        position_seconds: 89.999,
        ..episode
    };
    assert!(!short.is_completed_episode());
    let repeated = EndedPlayback {
        position_seconds: 100.0,
        already_evaluated: true,
        ..episode
    };
    assert!(!repeated.is_completed_episode());
    let movie = EndedPlayback {
        series_id: "",
        ..episode
    };
    assert!(!movie.is_completed_episode());

    let prefetch = PrefetchInput {
        already_requested: false,
        is_playing: true,
        series_id: "series",
        item_id: "episode",
        position_seconds: 75.0,
        duration_seconds: 100.0,
        trigger_percent: 75.0,
    };
    assert!(prefetch.is_due());
    let paused = PrefetchInput {
        is_playing: false,
        ..prefetch
    };
    assert!(!paused.is_due());
    let requested = PrefetchInput {
        already_requested: true,
        ..prefetch
    };
    assert!(!requested.is_due());
}

fn movie() -> EndedPlayback<'static> {
    EndedPlayback {
        item_id: "movie-1",
        is_movie: true,
        position_seconds: 95.0,
        duration_seconds: 100.0,
        threshold_percent: 90,
        ..EndedPlayback::default()
    }
}

#[test]
fn chooses_the_post_playback_screen() {
    let movie = movie();
    let episode = EndedPlayback {
        series_id: "series-1",
        ..movie
    };
    assert_eq!(movie.next_screen(), PostPlaybackScreen::AfterMovie);
    assert_eq!(episode.next_screen(), PostPlaybackScreen::UpNext);

    let extra = EndedPlayback {
        content: ContentKind::Extra,
        position_seconds: 100.0,
        ..movie
    };
    #[rustfmt::skip]
    let nowhere = [
        EndedPlayback { position_seconds: 40.0, ..movie },
        EndedPlayback { failed: true, ..movie },
        EndedPlayback { already_evaluated: true, ..movie },
        EndedPlayback { duration_seconds: 0.0, ..movie },
        EndedPlayback { item_id: "", ..movie },
        // Without a series, only an item the request called a movie counts.
        EndedPlayback { is_movie: false, ..movie },
        EndedPlayback { ended_by_sleep_timer: true, ..movie },
        EndedPlayback { ended_by_sleep_timer: true, ..episode },
        extra,
        EndedPlayback { series_id: "series-1", ..extra },
    ];
    for ended in nowhere {
        assert_eq!(ended.next_screen(), PostPlaybackScreen::None, "{ended:?}");
    }
}

#[test]
fn completed_shuffle_pick_leads_into_shuffle_up_next() {
    let movie = EndedPlayback {
        is_shuffle: true,
        ..movie()
    };
    let episode = EndedPlayback {
        is_movie: false,
        series_id: "series-1",
        ..movie
    };
    assert_eq!(movie.next_screen(), PostPlaybackScreen::ShuffleUpNext);
    assert_eq!(episode.next_screen(), PostPlaybackScreen::ShuffleUpNext);
    #[rustfmt::skip]
    let ends = [
        EndedPlayback { position_seconds: 50.0, ..episode },
        EndedPlayback { failed: true, ..movie },
        EndedPlayback { ended_by_sleep_timer: true, ..movie },
        EndedPlayback { duration_seconds: 0.0, ..movie },
    ];
    for ended in ends {
        assert_eq!(ended.next_screen(), PostPlaybackScreen::None, "{ended:?}");
    }
}

#[test]
fn validates_prefetched_episodes() {
    let context = |series_id, item_id| EpisodeContext { series_id, item_id };
    let ended = context("series", "current");
    let next = item("next", MediaType::Episode);
    assert!(is_usable_prefetch(&next, ended, ended));
    let same = item("current", MediaType::Episode);
    assert!(!is_usable_prefetch(&same, ended, ended));
    assert!(!is_usable_prefetch(
        &next,
        context("stale-series", "current"),
        ended
    ));
    assert!(!is_usable_prefetch(
        &next,
        context("series", "stale"),
        ended
    ));
    let nowhere = context("", "current");
    assert!(!is_usable_prefetch(&next, nowhere, nowhere));
}

#[test]
fn seeks_locally_or_asks_for_a_new_stream() {
    // Started 600 s into the source, 100 s played, 30 s buffered.
    let transcode = StreamWindow {
        needs_reanchor: true,
        offset: 600.0,
        start: 0.0,
        position: 100.0,
        cache_end: 130.0,
    };
    assert_eq!(transcode.seek_to(720.0), Seek::Local(120.0));
    let asks = |source, fallback| Seek::Reanchor { source, fallback };
    assert_eq!(transcode.seek_to(800.0), asks(800.0, 200.0));
    assert_eq!(transcode.seek_to(650.0), asks(650.0, 50.0));
    assert_eq!(transcode.seek_to(300.0), asks(300.0, 0.0));
    assert_eq!(transcode.seek_to(-5.0), asks(0.0, 0.0));

    // A whole file seeks anywhere.
    let file = StreamWindow {
        needs_reanchor: false,
        offset: 0.0,
        ..transcode
    };
    assert_eq!(file.seek_to(5000.0), Seek::Local(5000.0));
}
