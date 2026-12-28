use bloom_models::MediaStream;
use bloom_policy::frame_rate::{display_sync_args, frame_rate};
use bloom_policy::hdr::{HdrInput, HdrKind, HdrOutput};

use crate::{dolby_vision, source, video};

#[test]
fn classifies_hdr_and_dolby_vision() {
    use HdrKind::{DolbyVisionCompatible, DolbyVisionUnsupported, Hdr, Sdr};
    let with_video = |stream| HdrKind::of(&source("s", "", "", vec![stream]));
    let layered = |profile, compatibility_id| {
        with_video(MediaStream {
            dolby_vision_profile: profile,
            dolby_vision_bl_signal_compatibility_id: compatibility_id,
            ..video("")
        })
    };
    assert_eq!(with_video(video("SDR")), Sdr);
    assert_eq!(with_video(video("HDR10")), Hdr);
    assert_eq!(layered(5, 0), DolbyVisionUnsupported);
    assert_eq!(layered(7, 0), DolbyVisionCompatible);
    assert_eq!(layered(5, 1), DolbyVisionCompatible);
    let named = source(
        "m",
        "Dolby Vision HDR10",
        "/media/episode.mkv",
        vec![video("")],
    );
    assert_eq!(HdrKind::of(&named), DolbyVisionCompatible);
    // Jellyfin's numbers for unknown and SDR.
    assert_eq!(with_video(video("0")), Sdr);
    assert_eq!(with_video(video("1")), Sdr);
    assert_eq!(HdrKind::of(&source("s", "", "", vec![])), Sdr);

    // One unsupported stream decides, wherever it is.
    let mut mixed = dolby_vision(7, 6, "", "");
    mixed.media_streams.push(MediaStream {
        dolby_vision_profile: 5,
        ..video("")
    });
    assert_eq!(HdrKind::of(&mixed), DolbyVisionUnsupported);

    assert!(DolbyVisionUnsupported.is_hdr());
    assert!(!Sdr.is_hdr());
    assert!(DolbyVisionUnsupported.must_tone_map(false));
    assert!(!DolbyVisionUnsupported.must_tone_map(true));
    assert!(!DolbyVisionCompatible.must_tone_map(false));
    assert_eq!(DolbyVisionCompatible.as_str(), "dolby-vision-compatible");
}

#[test]
fn evaluates_hdr_output() {
    let hdr = HdrInput {
        content_is_hdr: true,
        hdr_enabled: true,
        ..HdrInput::default()
    };
    let output = |input: HdrInput| input.output();
    assert_eq!(output(hdr), HdrOutput::Hdr);
    let sdr = HdrInput {
        content_is_hdr: false,
        ..hdr
    };
    assert_eq!(output(sdr), HdrOutput::Untouched);
    let disabled = HdrInput {
        hdr_enabled: false,
        ..hdr
    };
    assert_eq!(output(disabled), HdrOutput::ToneMapToSdr);
    let unsupported = HdrInput {
        content_must_tone_map: true,
        ..hdr
    };
    assert_eq!(output(unsupported), HdrOutput::ToneMapToSdr);
    let tone_mapped = HdrInput {
        output_tone_maps: true,
        ..hdr
    };
    assert_eq!(output(tone_mapped), HdrOutput::ToneMapToSdr);
}

#[test]
fn reads_the_frame_rate() {
    let rated = |real, average| MediaStream {
        real_frame_rate: real,
        average_frame_rate: average,
        ..video("")
    };
    let rate = |streams| frame_rate(&source("s", "", "", streams));
    assert_eq!(rate(vec![rated(23.976, 24.0)]), Some(23.976));
    assert_eq!(rate(vec![rated(0.0, 25.0)]), Some(25.0));
    assert_eq!(rate(vec![rated(0.0, 0.0), rated(50.0, 0.0)]), Some(50.0));
    assert_eq!(rate(vec![rated(0.0, 0.0)]), None);
}

#[test]
fn tells_mpv_the_matched_rate() {
    let args = |rate: &str| {
        let rate = format!("--display-fps={rate}");
        vec!["--video-sync=display-resample".to_owned(), rate]
    };
    assert_eq!(display_sync_args(23.976, 23.976, false), args("23.976"));
    assert_eq!(
        display_sync_args(24000.0 / 1001.0, 23.976, false),
        args("23.976024")
    );
    assert_eq!(display_sync_args(60.0, 60.0, false), args("60"));
    assert!(display_sync_args(23.976, 24.0, false).is_empty());
    assert!(display_sync_args(24.0, 120.0, true).is_empty());
}
