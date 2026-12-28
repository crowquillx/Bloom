use bloom_policy::Properties;
use bloom_policy::diagnostics::PlaybackDiagnostics;
use bloom_policy::dolby_vision::DolbyVisionSource;
use serde_json::{Value, json};

use crate::dolby_vision;

fn read(properties: &Value) -> PlaybackDiagnostics {
    let properties: &Properties = properties.as_object().expect("an object");
    PlaybackDiagnostics::read(properties)
}

fn profile_7() -> Option<DolbyVisionSource> {
    DolbyVisionSource::of(&dolby_vision(7, 6, "DOVIWithHDR10", ""))
}

#[test]
fn evaluates_playback_diagnostics() {
    let d = read(&json!({
        "current-vo": "gpu-next",
        "current-gpu-context": "d3d11",
        "options/hwdec": "auto-safe",
        "hwdec-current": "no",
        "options/target-colorspace-hint": "auto",
        "options/target-colorspace-hint-mode": "target",
        "vf": [
            {"name": "lavfi", "enabled": true, "params": {"graph": "[bwdif]"}},
            {"name": "format", "label": "bloom-dovi", "enabled": true,
             "params": {"dolbyvision": "yes", "enhancement-layer": "yes"}},
        ],
        "track-list": [
            {"type": "video", "selected": true, "codec": "hevc", "decoder": "hevc",
             "dolby-vision-profile": 7},
            {"type": "video", "dependent": true, "dolby-vision-profile": 7},
        ],
        "options/show-dependent-tracks": true,
        "video-dec-params": {"pixelformat": "yuv420p10", "gamma": "pq", "primaries": "bt.2020",
                             "colormatrix": "dolbyvision"},
        "video-out-params": {"colormatrix": "dolbyvision"},
        "video-target-params": {"gamma": "pq", "primaries": "bt.2020", "sig-peak": 10.0},
        "vo-passes": {"fresh": [
            {"desc": "decoding (dovi) + enhancement layer + tone mapping"},
        ]},
        "frame-drop-count": 0,
        "decoder-frame-drop-count": 3,
    }));
    assert_eq!(d.vo, "gpu-next");
    assert!(d.is_software_decoding());
    assert!(d.fell_back_to_software());
    assert_eq!(d.target_colorspace_hint_mode, "target");
    assert_eq!(
        d.video_filters.as_deref(),
        Some("lavfi=graph=[bwdif],@bloom-dovi:format=dolbyvision=yes:enhancement-layer=yes")
    );
    assert_eq!(d.dolby_vision_profile, 7);
    assert_eq!(d.bit_depth, Some(10));
    assert_eq!(d.dolby_vision_applied, Some(true));
    assert!(!d.dolby_vision_stripped);
    assert_eq!(d.enhancement_layer_track, Some(true));
    assert_eq!(d.enhancement_layer_enabled, Some(true));
    assert_eq!(d.enhancement_layer_rendered, Some(true));
    assert_eq!(d.output_transfer, "pq");
    assert_eq!(d.dropped_frames, Some(0));
    assert_eq!(d.decoder_dropped_frames, Some(3));
    assert_eq!(d.delayed_frames, None);
    // Written out from the C++ format, so that logs of both versions compare.
    assert_eq!(
        d.summary(profile_7().as_ref()),
        "vo=gpu-next gpu-context=d3d11 gpu-api=unavailable hwdec=auto-safe->software(fallback) \
         target-colorspace-hint=auto/target \
         vf=[lavfi=graph=[bwdif],@bloom-dovi:format=dolbyvision=yes:enhancement-layer=yes] \
         codec=hevc decoder=hevc depth=10 pixfmt=yuv420p10 source=pq/bt.2020/dolbyvision \
         output=pq/bt.2020 peak=10.00 drops=0 decoder-drops=3 delayed=-1 \
         dv-source=[profile=7 compatibility=6 dual-layer(el=mel-or-fel;rpu-decides)] \
         mpv-dv-profile=7 dv-metadata-applied=yes el-track=detected el-enabled=yes \
         el-rendered=yes el-decoder=not-exposed-by-mpv"
    );
}

#[test]
fn does_not_claim_fel_without_evidence() {
    let mut properties = json!({
        "current-vo": "gpu-next",
        "hwdec-current": "d3d11va",
        "vf": "format=dolbyvision=no:enhancement-layer=no",
        "video-out-params": {"colormatrix": "bt.2020-ncl"},
        "vo-passes": {"fresh": [{"desc": "decoding + tone mapping"}]},
        "track-list": [{"type": "video", "selected": true, "dolby-vision-profile": 7}],
    });
    let d = read(&properties);
    assert!(!d.is_software_decoding());
    assert!(d.dolby_vision_stripped);
    assert_eq!(d.dolby_vision_applied, Some(false));
    assert_eq!(d.enhancement_layer_enabled, Some(false));
    assert_eq!(d.enhancement_layer_rendered, Some(false));
    assert_eq!(d.enhancement_layer_track, None);
    let summary = d.summary(None);
    for part in [
        "el-rendered=no",
        "el-track=unobservable",
        "(stripped-by-filter)",
    ] {
        assert!(summary.contains(part), "{part} in {summary}");
    }

    // Without passes the evidence is unobservable, not "no".
    properties.as_object_mut().unwrap().remove("vo-passes");
    let summary = read(&properties).summary(None);
    assert!(summary.contains("el-rendered=unobservable"), "{summary}");
}

#[test]
fn keeps_missing_evidence_unavailable() {
    let source = profile_7();
    let decoded = json!({"colormatrix": "dolbyvision"});
    let absent = json!({"options/hwdec": "auto-safe", "video-dec-params": decoded});
    let null = json!({
        "options/hwdec": "auto-safe", "video-dec-params": decoded,
        "hwdec-current": null, "vf": null, "video-out-params": null,
    });
    let empty = json!({
        "options/hwdec": "auto-safe", "video-dec-params": decoded,
        "hwdec-current": "", "vf": null, "video-out-params": {},
    });
    for properties in [absent, null, empty] {
        let d = read(&properties);
        assert!(!d.is_software_decoding());
        assert!(!d.fell_back_to_software());
        assert_eq!(d.video_filters, None);
        assert_eq!(d.enhancement_layer_enabled, None);
        assert_eq!(d.dolby_vision_applied, None);
        let summary = d.summary(source.as_ref());
        assert!(!summary.contains("(fallback)"));
        for part in [
            "hwdec=auto-safe->unavailable",
            "vf=[unavailable]",
            "el-enabled=unavailable",
            "dv-metadata-applied=unavailable",
        ] {
            assert!(summary.contains(part), "{part} in {summary}");
        }
    }

    let observed = read(&json!({
        "options/hwdec": "auto-safe", "video-dec-params": decoded,
        "hwdec-current": "no", "vf": [], "video-out-params": {"colormatrix": "bt.2020-ncl"},
    }));
    assert!(observed.fell_back_to_software());
    assert_eq!(observed.video_filters.as_deref(), Some(""));
    assert_eq!(observed.enhancement_layer_enabled, Some(true));
    assert_eq!(observed.dolby_vision_applied, Some(false));
}
