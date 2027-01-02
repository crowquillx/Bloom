use bloom_models::MediaStream;
use bloom_policy::dolby_vision::{
    Capability, DolbyVisionSource, EnhancementLayer, FelCapability, FormatFilterSupport,
    MpvRuntime, RendererKind, ffmpeg_release, libplacebo_api, stripping_filter_args,
    with_dolby_vision_filter,
};
use bloom_policy::hdr::HdrKind;

use crate::{dolby_vision, source, video};

const BOTH: FormatFilterSupport = FormatFilterSupport::DolbyVisionAndEnhancementLayer;
const BOTH_FILTER: &str = "--vf-append=@bloom-dovi:format=dolbyvision=yes:enhancement-layer=yes";

fn strings(args: &[&str]) -> Vec<String> {
    args.iter().map(|arg| (*arg).to_owned()).collect()
}

#[test]
fn describes_dolby_vision_profiles() {
    let describe = |source| DolbyVisionSource::of(&source).expect("Dolby Vision");
    let p5 = describe(dolby_vision(5, 0, "DOVI", ""));
    assert_eq!(
        (p5.profile, p5.compatibility_id, p5.dual_layer),
        (Some(5), 0, false)
    );

    // Provider metadata cannot tell MEL from FEL.
    let p7 = describe(dolby_vision(7, 6, "DOVIWithHDR10", ""));
    assert_eq!(
        (p7.profile, p7.dual_layer, p7.layer_hint),
        (Some(7), true, None)
    );
    assert_eq!(
        p7.summary(),
        "profile=7 compatibility=6 dual-layer(el=mel-or-fel;rpu-decides)"
    );
    let title = "Movie (2024) BluRay Remux DV P7 FEL";
    let fel = describe(dolby_vision(7, 6, "DOVIWithEL", title));
    assert_eq!(
        (fel.dual_layer, fel.layer_hint),
        (true, Some(EnhancementLayer::Full))
    );

    let p8 = describe(dolby_vision(8, 1, "DOVIWithHDR10", ""));
    assert_eq!(
        (p8.profile, p8.compatibility_id, p8.dual_layer),
        (Some(8), 1, false)
    );

    let codec_only = MediaStream {
        codec_tag: "dvhe.08.06".into(),
        ..video("HDR")
    };
    assert_eq!(
        describe(source("c", "", "", vec![codec_only])).profile,
        Some(8)
    );

    for range in ["HDR10", "SDR"] {
        assert_eq!(
            DolbyVisionSource::of(&source("s", "", "", vec![video(range)])),
            None
        );
    }
}

#[test]
fn filter_follows_source_type() {
    let base = strings(&["--vo=gpu-next", "--hwdec=auto-safe"]);
    let hlg = MediaStream {
        video_range_type: "HLG".into(),
        ..video("HDR")
    };
    for (stream, name) in [
        (video("SDR"), "SDR"),
        (video("HDR10"), "HDR10"),
        (hlg, "HLG"),
    ] {
        let kind = HdrKind::of(&source("s", "", "", vec![stream]));
        assert_eq!(
            with_dolby_vision_filter(base.clone(), kind, BOTH),
            base,
            "{name}"
        );
    }
    let with_filter = [base.clone(), strings(&[BOTH_FILTER])].concat();
    for (profile, compatibility_id, range) in [
        (5, 0, "DOVI"),
        (7, 6, "DOVIWithHDR10"),
        (8, 1, "DOVIWithHDR10"),
        (8, 4, "DOVIWithHLG"),
    ] {
        let kind = HdrKind::of(&dolby_vision(profile, compatibility_id, range, ""));
        assert_eq!(
            with_dolby_vision_filter(base.clone(), kind, BOTH),
            with_filter
        );
    }
}

#[test]
fn filter_preserves_existing_filters() {
    let base = strings(&[
        "--vf=lavfi=[bwdif]",
        "--vf-append=@user:format=colorlevels=limited",
        "--glsl-shaders-append=~~/shaders/ArtCNN_C4F16.glsl",
        "--target-colorspace-hint=auto",
    ]);
    let add = |args| with_dolby_vision_filter(args, HdrKind::DolbyVisionCompatible, BOTH);
    let once = add(base.clone());
    assert_eq!(once, [base, strings(&[BOTH_FILTER])].concat());
    // A replacement or recovery adds it again.
    assert_eq!(add(once.clone()), once);
}

#[test]
fn filter_degrades_with_runtime_support() {
    let base = strings(&["--vo=gpu-next"]);
    let with = |kind, support| with_dolby_vision_filter(base.clone(), kind, support);
    let compatible = HdrKind::DolbyVisionCompatible;
    assert_eq!(
        with(compatible, FormatFilterSupport::DolbyVisionOnly),
        strings(&[
            "--vo=gpu-next",
            "--vf-append=@bloom-dovi:format=dolbyvision=yes"
        ])
    );
    // An option mpv does not know would keep it from starting.
    assert_eq!(with(compatible, FormatFilterSupport::Unknown), base);
    let unsupported = HdrKind::DolbyVisionUnsupported;
    assert_eq!(with(unsupported, FormatFilterSupport::Unsupported), base);
}

#[test]
fn detects_filters_that_strip_dolby_vision() {
    let args = strings(&[
        "--vf=lavfi=[bwdif]",
        "--vf-append=format=dolbyvision=no",
        "--vf-add=format=enhancement-layer=no:hdr10plus=yes",
        BOTH_FILTER,
        "--sub-filter-regex-append=dolbyvision=no",
    ]);
    assert_eq!(stripping_filter_args(&args), [&args[1], &args[2]]);
}

#[test]
fn reads_library_versions() {
    assert_eq!(libplacebo_api("v7.360.1"), Some(360));
    assert_eq!(
        libplacebo_api("v7.414.0 (v7.387.0-254-gbd81996-dirty)"),
        Some(414)
    );
    assert_eq!(ffmpeg_release("N-129782-ga08586ab6"), None);
    assert_eq!(ffmpeg_release("n9.0.2"), Some((9, 0, 2)));
}

#[test]
fn evaluates_fel_capability_by_component() {
    use Capability::{Supported, Unknown, Unsupported};
    let gpu_next = |runtime: MpvRuntime| FelCapability::evaluate(&runtime, RendererKind::GpuNext);
    let pinned = MpvRuntime {
        ffmpeg_version: Some("9.0.2"),
        libplacebo_version: Some("v7.414.0"),
        libavcodec_version: Some((63, 1, 102)),
        format_filter: BOTH,
        matches_packaged_stack: true,
    };
    let supported = gpu_next(pinned);
    assert_eq!(supported.overall, Supported);
    assert_eq!(
        supported.summary(),
        "fel=yes (mpv-el=yes ffmpeg-dovi_split=yes libplacebo=yes renderer=yes)"
    );

    let render_api = FelCapability::evaluate(&pinned, RendererKind::LibmpvRenderApi);
    assert_eq!(
        (render_api.overall, render_api.renderer),
        (Unsupported, Unsupported)
    );

    let old_placebo = gpu_next(MpvRuntime {
        libplacebo_version: Some("v7.360.1"),
        ..pinned
    });
    assert_eq!(old_placebo.overall, Unsupported);
    assert_eq!(
        (old_placebo.libplacebo, old_placebo.mpv),
        (Unsupported, Supported)
    );

    // FFmpeg without `dovi_split` cannot split the layer.
    for (version, expected) in [((62, 35, 100), Unsupported), ((62, 36, 100), Supported)] {
        let runtime = MpvRuntime {
            libavcodec_version: Some(version),
            ..pinned
        };
        assert_eq!(gpu_next(runtime).ffmpeg, expected);
    }

    // Embedded libmpv with a git FFmpeg reports no numbers: only the packaged pin is known.
    for (packaged, expected) in [(false, Unknown), (true, Supported)] {
        let runtime = MpvRuntime {
            libavcodec_version: None,
            ffmpeg_version: Some("N-129782-ga08586ab6"),
            matches_packaged_stack: packaged,
            ..pinned
        };
        assert_eq!(gpu_next(runtime).overall, expected);
    }
    let unverified = MpvRuntime {
        matches_packaged_stack: false,
        ..pinned
    };
    assert_eq!(gpu_next(unverified).overall, Unknown);

    let old_mpv = MpvRuntime {
        format_filter: FormatFilterSupport::DolbyVisionOnly,
        ..pinned
    };
    assert_eq!(gpu_next(old_mpv).overall, Unsupported);
}
