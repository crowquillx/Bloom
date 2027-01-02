use bloom_models::extras::preferred_trailer;
use bloom_models::language::english_name;
use bloom_models::text::case_fold;
use bloom_models::*;

fn classify(codec: &str) -> AudioFidelity {
    AudioSourceMetadata::classify(&AudioSourceInput {
        codec,
        ..AudioSourceInput::default()
    })
    .fidelity
}

#[test]
fn audio_source_metadata_uses_structured_provider_evidence() {
    let master = AudioSourceMetadata::classify(&AudioSourceInput {
        codec: "dts",
        profile: "DTS-HD MA",
        title: "DTS:X",
        ..AudioSourceInput::default()
    });
    assert_eq!(master.fidelity, AudioFidelity::Lossless);
    assert!(master.dts_x);

    let high_resolution = AudioSourceInput {
        codec: "dts-hd",
        profile: "DTS-HD HRA",
        ..AudioSourceInput::default()
    };
    assert_eq!(
        AudioSourceMetadata::classify(&high_resolution).fidelity,
        AudioFidelity::Lossy
    );

    // A file name is no evidence of Atmos.
    let stream = MediaStream {
        codec: "truehd".into(),
        path: "/library/Dolby.Atmos/title.mkv".into(),
        ..MediaStream::default()
    };
    let file_name_only = AudioSourceMetadata::from_stream(&stream);
    assert!(!file_name_only.atmos);
    assert_eq!(file_name_only.fidelity, AudioFidelity::Lossless);

    let atmos = AudioSourceInput {
        codec: "eac3",
        spatial_format: "DolbyAtmos",
        ..AudioSourceInput::default()
    };
    assert!(AudioSourceMetadata::classify(&atmos).atmos);
}

#[test]
fn decode_formats_keep_accurate_fidelity() {
    for codec in ["wmalossless", "pcm_s24le", "flac"] {
        assert_eq!(classify(codec), AudioFidelity::Lossless, "{codec}");
    }
    for codec in ["wmapro", "pcm_alaw", "pcm_mulaw", "aac"] {
        assert_eq!(classify(codec), AudioFidelity::Lossy, "{codec}");
    }
    assert_eq!(classify("made-up-codec"), AudioFidelity::Unknown);
}

fn layout(slots: &[(PosterBadgeKind, PosterBadgeCorner, bool)]) -> PosterBadgeLayout {
    let badges = slots
        .iter()
        .map(|&(kind, corner, show_icon)| PosterBadgeSlot {
            kind,
            corner,
            show_icon,
        })
        .collect();
    PosterBadgeLayout {
        enabled: true,
        badges,
    }
}

fn texts(badges: &[PosterBadge]) -> Vec<String> {
    badges
        .iter()
        .map(|badge| format!("{}:{}", badge.corner, badge.text))
        .collect()
}

#[test]
fn resolves_and_formats_badges() {
    use PosterBadgeCorner::*;
    use PosterBadgeKind as Kind;
    let mut layout = layout(&[
        (Kind::Resolution, TopLeft, true),
        (Kind::ResolutionHdr, TopLeft, false),
        (Kind::RatingImdb, TopRight, false),
        (Kind::RatingRtCritic, TopRight, false),
        (Kind::Runtime, BottomLeft, true),
        (Kind::OriginalLanguage, BottomLeft, false),
        (Kind::AdvisoryAge, BottomLeft, false),
        (Kind::ShowStatus, BottomRight, false),
        (Kind::MultiSub, BottomRight, false),
        (Kind::Studio, BottomRight, false),
    ]);
    let item = MediaItem {
        media_summary: MediaSummary {
            resolution: "2160p".into(),
            hdr: "DV Profile 8".into(),
            multi_sub: true,
            ..MediaSummary::default()
        },
        ratings: Ratings {
            imdb: 8.46,
            rotten_tomatoes_critic: 93.0,
            ..Ratings::default()
        },
        runtime_minutes: 125,
        original_language: "ja".into(),
        advisory_age: Some(13),
        show_status: "in_production".into(),
        studios: vec![" ".into(), "Studio Ghibli".into()],
        ..MediaItem::default()
    };
    let badges = layout.resolve(&item);
    assert_eq!(
        texts(&badges),
        [
            "topLeft:4K",
            "topLeft:4K DV",
            "topRight:IMDb 8.5",
            "topRight:RT 93%",
            "bottomLeft:2h 5m",
            "bottomLeft:Japanese",
            "bottomLeft:13+",
            "bottomRight:Returning",
            "bottomRight:CC",
            "bottomRight:Studio Ghibli",
        ]
    );
    assert_eq!(
        (badges[0].kind, badges[0].icon),
        (Kind::Resolution, Some("monitor"))
    );
    assert_eq!(badges[1].icon, None);
    assert_eq!(
        (badges[2].rating_source, badges[2].score.as_deref()),
        (Some("imdb"), Some("8.5"))
    );
    assert_eq!(badges[3].rating_source, Some("tomatoes"));

    layout.enabled = false;
    assert!(layout.resolve(&item).is_empty());
}

#[test]
fn skips_missing_values_before_corner_limit() {
    use PosterBadgeCorner::*;
    use PosterBadgeKind as Kind;
    let layout = layout(&[
        (Kind::Resolution, TopLeft, false),
        (Kind::Edition, TopLeft, false),
        (Kind::Hdr, TopLeft, false),
        (Kind::Audio, TopLeft, false),
        (Kind::VideoCodec, TopLeft, false),
        // A zero rating is no rating.
        (Kind::RatingTmdb, TopRight, false),
    ]);
    let item = MediaItem {
        media_summary: MediaSummary {
            resolution: "1080P".into(),
            hdr: "HDR10".into(),
            audio: "TrueHD".into(),
            video_codec: "H.265".into(),
            ..MediaSummary::default()
        },
        ..MediaItem::default()
    };
    assert_eq!(
        texts(&layout.resolve(&item)),
        ["topLeft:1080p", "topLeft:HDR10", "topLeft:TrueHD"]
    );
    assert_eq!(PosterBadgeKind::from_name("unknownKind"), None);
    assert_eq!(PosterBadgeKind::ALL.len(), 24);
}

/// Names Qt 6.12 gave these tags.
#[test]
fn language_names_match_qt() {
    for (tag, name) in [
        ("jpn", "Japanese"),
        ("ger", "German"),
        ("deu", "German"),
        ("fre", "French"),
        ("zh-Hans", "Chinese"),
        ("pt_BR", "Portuguese"),
        ("en-US", "English"),
        ("EN", "English"),
        ("iw", "Hebrew"),
        ("no", "Norwegian Bokmål"),
    ] {
        assert_eq!(english_name(tag), Some(name), "{tag}");
    }
    for tag in ["xx", "english", "und", "mul", "cn", ""] {
        assert_eq!(english_name(tag), None, "{tag}");
    }
}

/// Qt's `toCaseFolded`, which saved Home row IDs come from.
#[test]
fn case_folding_matches_qt() {
    assert_eq!(case_fold("Straße ΣΑΣ İ ǅ"), "straße σασ İ ǆ");
    assert_eq!(case_fold("ς É ı"), "σ é ı");
}

#[test]
fn trailers_come_before_teasers() {
    let extra = |id: &str, extra_kind| Extra {
        media: MediaRef::new("c", id),
        extra_kind,
        ..Extra::default()
    };
    let extras = [
        extra("clip", ExtraKind::Clip),
        extra("teaser", ExtraKind::Teaser),
        extra("", ExtraKind::Trailer),
        extra("trailer", ExtraKind::Trailer),
    ];
    assert_eq!(preferred_trailer(&extras).unwrap().media.item_id, "trailer");
    assert_eq!(
        preferred_trailer(&extras[..3]).unwrap().media.item_id,
        "teaser"
    );
    assert!(preferred_trailer(&extras[..1]).is_none());
    assert_eq!(
        serde_json::from_str::<ExtraKind>("\"making_of\"").unwrap(),
        ExtraKind::Other
    );
    assert_eq!(
        serde_json::from_str::<ExtraKind>("\"deletedScene\"").unwrap(),
        ExtraKind::DeletedScene
    );
}

#[test]
fn shuffle_scopes_have_capability_keys() {
    let collection = ShuffleScopeKind::from_names("collection", "user").unwrap();
    assert_eq!(collection.capability_key(), "collection:user");
    assert_eq!(collection.collection_kind(), Some(CollectionKind::User));
    assert_eq!(
        ShuffleScopeKind::from_names("season", "")
            .unwrap()
            .capability_key(),
        "season"
    );
    // A collection without a known kind cannot be read.
    assert_eq!(ShuffleScopeKind::from_names("collection", ""), None);
    assert_eq!(ShuffleScopeKind::from_names("playlist", ""), None);
}

#[test]
fn thumbnails_find_their_sheet() {
    let sheet = TrickplayTileInfo {
        tile_width: 10,
        tile_height: 10,
        ..TrickplayTileInfo::default()
    };
    assert_eq!(
        (sheet.tile_index(101), sheet.offset_in_tile(101)),
        (Some(1), Some(1))
    );
    assert_eq!(TrickplayTileInfo::default().tile_index(3), None);
}
