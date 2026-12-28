use bloom_models::{
    MediaSource, MediaStream, ServerSubtitleMode, ServerSubtitleSignature, ServerTrackPreferences,
};
use bloom_policy::language::{LanguageMatch, match_language, normalize_language};
use bloom_policy::tracks::{
    DefaultTrack, PickedTrack, ResolvedTracks, TrackKind, TrackOverride, TrackPick, TrackPicks,
    TrackRequest, language_stream, resolve_tracks,
};

use crate::{audio, stream, subtitle};

fn is_default(stream: MediaStream) -> MediaStream {
    MediaStream {
        is_default: true,
        ..stream
    }
}

fn forced(stream: MediaStream) -> MediaStream {
    MediaStream {
        is_forced: true,
        ..stream
    }
}

fn external(stream: MediaStream) -> MediaStream {
    MediaStream {
        is_external: true,
        ..stream
    }
}

fn titled(stream: MediaStream, title: &str, codec: &str, channels: i32) -> MediaStream {
    MediaStream {
        title: title.into(),
        codec: codec.into(),
        channels,
        ..stream
    }
}

fn file(streams: Vec<MediaStream>) -> MediaSource {
    crate::source("source", "Version", "/media/show/episode.mkv", streams)
}

/// The index, -1 for off, and what decided it.
fn tracks(resolved: ResolvedTracks) -> [(i32, &'static str); 2] {
    [resolved.audio, resolved.subtitle]
        .map(|choice| (choice.index.unwrap_or(-1), choice.reason.as_str()))
}

fn resolve(source: &MediaSource, request: TrackRequest<'_>) -> [(i32, &'static str); 2] {
    tracks(resolve_tracks(source, &request))
}

fn resolve_picks(source: &MediaSource, picks: &TrackPicks) -> [(i32, &'static str); 2] {
    let picks = picks.clone();
    resolve(
        source,
        TrackRequest {
            picks,
            ..TrackRequest::default()
        },
    )
}

fn defaults<'a>(audio: DefaultTrack<'a>, subtitle: DefaultTrack<'a>) -> TrackRequest<'a> {
    TrackRequest {
        default_audio: audio,
        default_subtitle: subtitle,
        ..TrackRequest::default()
    }
}

/// A pick as an old Bloom saved it.
fn index_only(stream_index: i32) -> TrackPick {
    TrackPick::Track(PickedTrack {
        stream_index: Some(stream_index),
        ..PickedTrack::default()
    })
}

/// Picks on a file; no subtitle index turns subtitles off.
fn picks_on(source: &MediaSource, audio: i32, subtitle: Option<i32>) -> TrackPicks {
    TrackPicks {
        audio: TrackPick::new(source, TrackKind::Audio, Some(audio)),
        subtitle: TrackPick::new(source, TrackKind::Subtitle, subtitle),
    }
}

/// Japanese (default) and English audio; full English, English signs and Japanese subtitles.
fn episode(server: ServerTrackPreferences) -> MediaSource {
    MediaSource {
        server_track_preferences: server,
        ..file(vec![
            is_default(audio(0, "ja")),
            audio(1, "en"),
            subtitle(2, "en"),
            forced(subtitle(3, "en")),
            subtitle(4, "ja"),
        ])
    }
}

fn server(mode: ServerSubtitleMode, language: &str) -> ServerTrackPreferences {
    ServerTrackPreferences {
        subtitle_mode: Some(mode),
        subtitle_language: language.into(),
        ..ServerTrackPreferences::default()
    }
}

fn server_audio(index: i32, mode: ServerSubtitleMode, language: &str) -> ServerTrackPreferences {
    ServerTrackPreferences {
        audio_stream_index: Some(index),
        ..server(mode, language)
    }
}

#[test]
fn normalizes_language_aliases() {
    for (input, expected) in [
        (" EN ", "eng"),
        ("fra", "fre"),
        ("ger", "ger"),
        (" X-Custom ", "x-custom"),
        ("", ""),
    ] {
        assert_eq!(normalize_language(input), expected);
    }
}

#[test]
fn matches_server_language_tags() {
    use LanguageMatch::{Exact, OtherVariant};
    for (candidate, preferred, expected) in [
        ("eng", "en", Some(Exact)),
        ("pt-BR", "pt_br", Some(Exact)),
        ("pt-BR", "por", Some(OtherVariant)),
        ("und", "und", None),
        ("en", "x-silo-original", None),
        ("fr", "de", None),
    ] {
        assert_eq!(
            match_language(candidate, preferred),
            expected,
            "{candidate} {preferred}"
        );
    }

    // The remembered subtitle track wins over a plain language match.
    let remembered = ServerTrackPreferences {
        subtitle_signature: ServerSubtitleSignature {
            source: "embedded".into(),
            language: "en".into(),
            forced: true,
            ..ServerSubtitleSignature::default()
        },
        ..server(ServerSubtitleMode::Always, "en")
    };
    let [_, subtitle] = resolve(&episode(remembered), TrackRequest::default());
    assert_eq!(subtitle, (3, "server-signature"));
}

#[test]
fn scores_language_streams() {
    let tracks = [audio(1, "eng"), is_default(audio(2, "en")), audio(3, "jpn")];
    let tracks: Vec<_> = tracks.iter().collect();
    assert_eq!(language_stream(&tracks, "en", TrackKind::Audio), Some(2));

    let hearing_impaired = MediaStream {
        is_hearing_impaired: true,
        ..subtitle(11, "en")
    };
    let tracks = [
        forced(subtitle(10, "eng")),
        hearing_impaired,
        subtitle(12, "eng"),
        subtitle(13, "jpn"),
    ];
    let tracks: Vec<_> = tracks.iter().collect();
    assert_eq!(
        language_stream(&tracks, "eng", TrackKind::Subtitle),
        Some(12)
    );
    assert_eq!(language_stream(&tracks, "spa", TrackKind::Subtitle), None);
    assert_eq!(
        language_stream(&tracks[..2], "eng", TrackKind::Subtitle),
        Some(10)
    );
    // Whole tags only, unlike the server's preferences.
    let regional = subtitle(1, "en-US");
    assert_eq!(
        language_stream(&[&regional], "eng", TrackKind::Subtitle),
        None
    );
}

#[test]
fn resolves_track_selection_precedence() {
    let mut source = file(vec![
        is_default(audio(1, "eng")),
        audio(2, "jpn"),
        forced(subtitle(5, "eng")),
        is_default(subtitle(6, "jpn")),
        subtitle(7, "eng"),
    ]);
    source.default_audio_stream_index = Some(1);
    source.default_subtitle_stream_index = Some(5);
    let english = DefaultTrack::Language("eng");
    let picks = TrackPicks {
        audio: index_only(2),
        subtitle: index_only(6),
    };

    let request = TrackRequest {
        picks,
        ..defaults(english, english)
    };
    let overridden = TrackRequest {
        audio_override: TrackOverride::Stream(1),
        subtitle_override: TrackOverride::Off,
        ..request.clone()
    };
    assert_eq!(
        resolve(&source, overridden),
        [(1, "override"), (-1, "override-off")]
    );
    assert_eq!(
        resolve(&source, request),
        [(2, "explicit"), (6, "explicit")]
    );

    let off = TrackRequest {
        picks: TrackPicks {
            subtitle: TrackPick::Off,
            ..TrackPicks::default()
        },
        ..defaults(DefaultTrack::Language("jpn"), DefaultTrack::Server)
    };
    assert_eq!(
        resolve(&source, off),
        [(2, "global-language"), (-1, "explicit-off")]
    );

    let forced_only = || defaults(DefaultTrack::Server, DefaultTrack::Forced);
    assert_eq!(
        resolve(&source, forced_only()),
        [(1, "jellyfin-default"), (5, "global-forced")]
    );

    source.default_subtitle_stream_index = None;
    source.media_streams = vec![audio(8, ""), subtitle(9, "eng")];
    assert_eq!(
        resolve(&source, forced_only()),
        [(8, "fallback"), (-1, "global-forced-off")]
    );
}

#[test]
fn falls_back_to_the_file() {
    let default = TrackRequest::default;
    assert_eq!(
        resolve(&file(vec![]), default()),
        [(-1, "none"), (-1, "fallback-off")]
    );
    let source = file(vec![
        audio(0, "en"),
        forced(subtitle(1, "en")),
        subtitle(2, "en"),
    ]);
    assert_eq!(
        resolve(&source, default()),
        [(0, "fallback"), (1, "forced-default")]
    );

    // "File default" goes before the server's default stream.
    let mut source = file(vec![
        audio(0, "en"),
        is_default(audio(1, "ja")),
        subtitle(2, "en"),
        is_default(subtitle(3, "ja")),
    ]);
    source.default_audio_stream_index = Some(0);
    source.default_subtitle_stream_index = Some(2);
    let by_file = defaults(DefaultTrack::File, DefaultTrack::File);
    assert_eq!(
        resolve(&source, by_file),
        [(1, "file-default"), (3, "file-default")]
    );
    assert_eq!(
        resolve(&source, default()),
        [(0, "jellyfin-default"), (2, "jellyfin-default")]
    );

    // An override that names no stream of the file does nothing.
    let request = TrackRequest {
        audio_override: TrackOverride::Stream(9),
        subtitle_override: TrackOverride::Stream(9),
        ..default()
    };
    assert_eq!(resolve(&source, request), resolve(&source, default()));
}

#[test]
fn prefers_embedded_subtitles_over_external_files() {
    let english = DefaultTrack::Language("eng");
    let source = file(vec![
        is_default(audio(1, "eng")),
        external(subtitle(2, "eng")),
        external(forced(subtitle(3, "eng"))),
        subtitle(4, "eng"),
        forced(subtitle(5, "eng")),
    ]);
    assert_eq!(
        resolve(&source, defaults(english, english))[1],
        (4, "global-language")
    );
    assert_eq!(
        resolve(&source, defaults(english, DefaultTrack::Forced))[1].0,
        5
    );

    // An external file still wins when it is the only match.
    let only_external = file(vec![subtitle(4, "spa"), external(subtitle(2, "eng"))]);
    assert_eq!(resolve(&only_external, defaults(english, english))[1].0, 2);
}

#[test]
fn local_season_pick_beats_server_on_next_episode() {
    let next = episode(server_audio(1, ServerSubtitleMode::Always, "en"));
    let mut season = TrackPicks {
        audio: index_only(0),
        subtitle: TrackPick::Off,
    };
    assert_eq!(
        resolve_picks(&next, &season),
        [(0, "explicit"), (-1, "explicit-off")]
    );
    season.subtitle = index_only(4);
    assert_eq!(
        resolve_picks(&next, &season),
        [(0, "explicit"), (4, "explicit")]
    );
    // Only the picked kind is pinned; the other still follows the server.
    season.subtitle = TrackPick::Unset;
    assert_eq!(
        resolve_picks(&next, &season),
        [(0, "explicit"), (2, "server-language")]
    );
}

fn numbered_episode_1() -> MediaSource {
    file(vec![
        stream(bloom_models::MediaStreamKind::Video, 0, ""),
        titled(is_default(audio(1, "jpn")), "", "flac", 2),
        titled(audio(2, "eng"), "Dub", "eac3", 6),
        titled(subtitle(3, "eng"), "Full", "ass", 0),
        titled(subtitle(4, "eng"), "Signs & Songs", "ass", 0),
    ])
}

#[test]
fn local_pick_follows_shifted_jellyfin_indexes() {
    // Jellyfin numbers every stream of the file in one sequence.
    let episode1 = numbered_episode_1();
    let season = picks_on(&episode1, 2, Some(4));
    let expected = PickedTrack {
        stream_index: Some(2),
        language: "eng".into(),
        title: "Dub".into(),
        codec: "eac3".into(),
        channels: 6,
        ..PickedTrack::default()
    };
    assert_eq!(season.audio, TrackPick::Track(expected));
    let expected = PickedTrack {
        stream_index: Some(4),
        language: "eng".into(),
        title: "Signs & Songs".into(),
        codec: "ass".into(),
        ..PickedTrack::default()
    };
    assert_eq!(season.subtitle, TrackPick::Track(expected));

    // Episode 2 adds a German dub, which moves everything after it.
    let preferences = server_audio(1, ServerSubtitleMode::Always, "en");
    let mut episode2 = file(vec![
        titled(is_default(audio(1, "jpn")), "", "flac", 2),
        titled(audio(2, "ger"), "Dub", "eac3", 6),
        titled(audio(3, "eng"), "Dub", "eac3", 6),
        titled(subtitle(4, "eng"), "Full", "ass", 0),
        titled(subtitle(5, "eng"), "Signs & Songs", "ass", 0),
    ]);
    episode2.server_track_preferences = preferences.clone();
    assert_eq!(
        resolve_picks(&episode2, &season),
        [(3, "explicit"), (5, "explicit")]
    );

    // Episode 3 has no signs, so the server decides its subtitles.
    let mut episode3 = file(vec![
        titled(audio(1, "eng"), "Dub", "eac3", 6),
        titled(is_default(audio(2, "jpn")), "", "flac", 2),
        titled(subtitle(3, "eng"), "Full", "ass", 0),
    ]);
    episode3.server_track_preferences = preferences;
    assert_eq!(
        resolve_picks(&episode3, &season),
        [(1, "explicit"), (3, "server-language")]
    );

    // While the saved index holds the picked track, it beats an identical one elsewhere.
    let mut twins = episode1;
    twins
        .media_streams
        .insert(1, titled(audio(5, "eng"), "Dub", "eac3", 6));
    assert_eq!(resolve_picks(&twins, &season)[0].0, 2);
}

#[test]
fn local_pick_follows_shifted_silo_indexes() {
    let ass = |stream| titled(stream, "", "ass", 0);
    let aac = |stream| titled(stream, "", "aac", 2);
    // Silo numbers subtitles by FFmpeg stream index, which an attached font shifts.
    let episode1 = file(vec![
        aac(is_default(audio(0, "ja"))),
        aac(audio(1, "en")),
        ass(subtitle(3, "en")),
        ass(forced(subtitle(4, "en"))),
    ]);
    let season = picks_on(&episode1, 0, Some(4));
    assert!(matches!(&season.subtitle, TrackPick::Track(pick) if pick.forced));

    let mut preferences = server_audio(1, ServerSubtitleMode::Off, "");
    preferences.show_forced_subtitles = Some(false);
    let mut episode2 = file(vec![
        aac(is_default(audio(0, "ja"))),
        aac(audio(1, "en")),
        ass(subtitle(4, "en")),
        ass(forced(subtitle(5, "en"))),
    ]);
    episode2.server_track_preferences = preferences.clone();
    assert_eq!(
        resolve_picks(&episode2, &season),
        [(0, "explicit"), (5, "explicit")]
    );

    // Its audio index is the place in the file's list. Here English comes first.
    preferences.audio_stream_index = Some(0);
    let mut episode3 = file(vec![
        aac(is_default(audio(0, "en"))),
        aac(audio(1, "ja")),
        ass(forced(subtitle(3, "en"))),
    ]);
    episode3.server_track_preferences = preferences;
    assert_eq!(
        resolve_picks(&episode3, &season),
        [(1, "explicit"), (3, "explicit")]
    );
}

#[test]
fn local_pick_without_match_falls_through() {
    // French audio and forced English, neither in the next file.
    let mut previous = episode(ServerTrackPreferences::default());
    previous.media_streams.push(audio(7, "fr"));
    let picks = picks_on(&previous, 7, Some(3));
    let mut next = file(vec![
        is_default(audio(0, "ja")),
        audio(1, "en"),
        subtitle(2, "en"),
        subtitle(3, "ja"),
    ]);
    next.server_track_preferences = server_audio(1, ServerSubtitleMode::Always, "ja");
    let english = DefaultTrack::Language("eng");
    let request = TrackRequest {
        picks,
        ..defaults(english, english)
    };
    // The server, then Bloom's defaults, then the file.
    assert_eq!(
        resolve(&next, request.clone()),
        [(1, "server"), (3, "server-language")]
    );
    next.server_track_preferences = ServerTrackPreferences::default();
    assert_eq!(
        resolve(&next, request),
        [(1, "global-language"), (2, "global-language")]
    );

    // A pick saved by an older Bloom knows only its index.
    let old = |index| TrackPicks {
        audio: index_only(index),
        subtitle: TrackPick::Unset,
    };
    assert_eq!(resolve_picks(&next, &old(9))[0], (0, "file-default"));
    assert_eq!(resolve_picks(&next, &old(1))[0], (1, "explicit"));
}

#[test]
fn local_pick_keeps_commentary_and_region() {
    let episode1 = file(vec![
        titled(audio(0, "en"), "Main", "truehd", 8),
        titled(audio(1, "en"), "Commentary", "ac3", 2),
    ]);
    let episode2 = file(vec![
        titled(audio(0, "en"), "Director's Commentary", "truehd", 8),
        titled(audio(1, "en"), "", "ac3", 2),
    ]);
    let picked = |source, index| picks_on(source, index, None);
    assert_eq!(
        resolve_picks(&episode2, &picked(&episode1, 0))[0],
        (1, "explicit")
    );
    assert_eq!(resolve_picks(&episode2, &picked(&episode1, 1))[0].0, 0);

    // The exact region outranks codec and channels.
    let brazil = file(vec![titled(audio(0, "pt-BR"), "", "eac3", 6)]);
    let next = file(vec![
        titled(audio(0, "pt-PT"), "", "eac3", 6),
        titled(audio(1, "pt-BR"), "", "aac", 2),
    ]);
    assert_eq!(resolve_picks(&next, &picked(&brazil, 0))[0].0, 1);
}

#[test]
fn builds_and_carries_picks() {
    let source = numbered_episode_1();
    let new = |kind, index| TrackPick::new(&source, kind, index);
    assert_eq!(new(TrackKind::Subtitle, None), TrackPick::Off);
    assert_eq!(new(TrackKind::Audio, None), TrackPick::Unset);
    assert_eq!(new(TrackKind::Subtitle, Some(-1)), TrackPick::Unset);
    // An unknown stream, or one of the other kind, keeps only its index.
    assert_eq!(new(TrackKind::Audio, Some(3)), index_only(3));

    // A downloaded subtitle that is no stream of its file is found by what it was.
    let downloaded = TrackPick::Track(PickedTrack {
        language: "en".into(),
        ..PickedTrack::default()
    });
    let streams: Vec<_> = source.subtitle_streams().collect();
    assert_eq!(
        downloaded.find_stream(&streams, TrackKind::Subtitle),
        Some(3)
    );
    let nothing = TrackPick::Track(PickedTrack::default());
    assert_eq!(nothing.find_stream(&streams, TrackKind::Subtitle), None);

    let previous = picks_on(&source, 2, Some(4));
    let own = TrackPicks {
        audio: TrackPick::Unset,
        subtitle: TrackPick::Off,
    };
    let carried = own.with_carried(&previous);
    assert_eq!(carried.audio, previous.audio);
    assert_eq!(carried.subtitle, TrackPick::Off);
}

#[test]
fn server_language_prefers_full_dialogue() {
    let mut source = file(vec![
        is_default(audio(0, "ja")),
        forced(subtitle(1, "en")),
        titled(subtitle(2, "en"), "Signs/Songs", "", 0),
        subtitle(3, "fr"),
    ]);
    let request = || defaults(DefaultTrack::Server, DefaultTrack::Language("fre"));
    for mode in [ServerSubtitleMode::Always, ServerSubtitleMode::Auto] {
        source.server_track_preferences = server(mode, "en");
        assert_eq!(resolve(&source, request())[1], (3, "global-language"));
        let mut with_dialogue = source.clone();
        with_dialogue.media_streams.push(subtitle(4, "en"));
        assert_eq!(
            resolve(&with_dialogue, request())[1],
            (4, "server-language")
        );
    }
}

#[test]
fn server_forced_mode_prefers_subtitle_language() {
    let mut source = file(vec![
        is_default(audio(0, "ja")),
        forced(subtitle(1, "ja")),
        forced(subtitle(2, "fr")),
        forced(subtitle(3, "und")),
        forced(subtitle(4, "en")),
    ]);
    source.server_track_preferences = server(ServerSubtitleMode::Forced, "eng");
    // Then the one in no named language, then the audio's own language.
    for expected in [4, 3, 1] {
        let [_, subtitle] = resolve(&source, TrackRequest::default());
        assert_eq!(subtitle, (expected, "server-forced"));
        source.media_streams.pop();
    }
}

#[test]
fn server_preferences_beat_global_defaults() {
    let japanese = DefaultTrack::Language("jpn");
    let english = DefaultTrack::Language("eng");

    // Silo: a resolved audio track. Off still shows forced subtitles in the audio's language.
    let mut silo = server_audio(1, ServerSubtitleMode::Off, "");
    let request = || defaults(japanese, japanese);
    let source = episode(silo.clone());
    assert_eq!(
        resolve(&source, request()),
        [(1, "server"), (3, "server-forced")]
    );
    silo.show_forced_subtitles = Some(false);
    let source = episode(silo);
    assert_eq!(
        resolve(&source, request()),
        [(1, "server"), (-1, "server-off")]
    );
    // A request override still beats the server.
    let overridden = TrackRequest {
        audio_override: TrackOverride::Stream(0),
        subtitle_override: TrackOverride::Stream(4),
        ..TrackRequest::default()
    };
    assert_eq!(
        resolve(&source, overridden),
        [(0, "override"), (4, "override")]
    );

    // Jellyfin: account languages. English audio needs only forced English subtitles.
    let mut jellyfin = ServerTrackPreferences {
        audio_language: "eng".into(),
        play_default_audio_track: false,
        ..server(ServerSubtitleMode::Auto, "eng")
    };
    let source = episode(jellyfin.clone());
    let resolved = resolve(&source, defaults(japanese, DefaultTrack::Off));
    assert_eq!(resolved, [(1, "server-language"), (3, "server-forced")]);
    // "Play default audio track regardless of language".
    jellyfin.play_default_audio_track = true;
    let source = episode(jellyfin);
    let resolved = resolve(&source, defaults(english, DefaultTrack::Off));
    assert_eq!(
        resolved,
        [(0, "server-default-track"), (2, "server-language")]
    );

    // A preference the file cannot meet leaves Bloom's defaults in charge.
    let french = ServerTrackPreferences {
        audio_language: "fr".into(),
        ..server(ServerSubtitleMode::Always, "fr")
    };
    let resolved = resolve(&episode(french), defaults(english, japanese));
    assert_eq!(resolved, [(1, "global-language"), (4, "global-language")]);

    let source = episode(ServerTrackPreferences::default());
    let resolved = resolve(&source, defaults(english, DefaultTrack::Off));
    assert_eq!(resolved, [(1, "global-language"), (-1, "global-off")]);
}

#[test]
fn server_preferences_can_be_ignored() {
    let request = TrackRequest {
        ignore_server_preferences: true,
        ..defaults(DefaultTrack::Language("jpn"), DefaultTrack::Off)
    };
    let source = episode(server_audio(1, ServerSubtitleMode::Always, "en"));
    assert_eq!(
        resolve(&source, request),
        [(0, "global-language"), (-1, "global-off")]
    );
}

#[test]
fn server_subtitle_modes() {
    use ServerSubtitleMode::{Always, Auto, Forced, Off};
    // Audio 0 is Japanese, audio 1 English.
    for (mode, language, audio, expected) in [
        (Always, "en", 0, (2, "server-language")),
        (Always, "en-US", 0, (2, "server-language")),
        (Auto, "en", 0, (2, "server-language")),
        (Auto, "en", 1, (3, "server-forced")),
        (Auto, "", 1, (3, "server-forced")),
        (Forced, "", 0, (3, "server-forced")),
        (Off, "", 0, (-1, "server-off")),
    ] {
        let request = TrackRequest {
            audio_override: TrackOverride::Stream(audio),
            ..TrackRequest::default()
        };
        let [_, subtitle] = resolve(&episode(server(mode, language)), request);
        assert_eq!(subtitle, expected, "{mode:?} {language}");
    }
}
