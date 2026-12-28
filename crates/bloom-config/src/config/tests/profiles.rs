use super::*;

fn has(args: &[String], arg: &str) -> bool { args.iter().any(|other| other == arg) }
fn index(args: &[String], arg: &str) -> usize { args.iter().position(|other| other == arg).unwrap_or_else(|| panic!("{arg} is missing from {args:?}")) }

#[test]
fn built_in_profiles_are_listed() {
    let home = Home::new();
    let config = home.open();
    assert_eq!(config.default_mpv_profile(), "Medium Quality");
    let names = config.mpv_profile_names();
    for name in BUILT_IN_PROFILES { assert!(names.iter().any(|other| other == name), "{name}"); }
    assert!(!names.contains(&"Default".to_owned()));
}

#[test]
fn hdr_args_follow_the_output_mode() {
    let home = Home::new();
    let config = home.open();
    let args = |is_hdr, tone_map| config.mpv_args_for_profile("Medium Quality", is_hdr, tone_map);
    let assert_tone_mapped = |args: Vec<String>| {
        for arg in ["--target-colorspace-hint=no", "--tone-mapping=auto", "--hdr-compute-peak=auto"] { assert!(has(&args, arg), "{arg}"); }
        assert!(!args.iter().any(|arg| arg.starts_with("--target-colorspace-hint-mode=")));
    };
    assert_tone_mapped(args(true, false));

    config.set_hdr_enabled(true);
    assert!(!has(&args(false, false), "--target-colorspace-hint=auto"));
    let hdr = args(true, false);
    for arg in ["--vo=gpu-next", "--target-colorspace-hint=auto", "--target-colorspace-hint-mode=target"] { assert!(has(&hdr, arg), "{arg}"); }
    for arg in ["--gpu-api=d3d11", "--gpu-context=d3d11"] { assert!(!has(&hdr, arg), "{arg}"); }
    assert_tone_mapped(args(true, true));

    config.set_hdr_output_mode(HdrOutputMode::ToneMapToSdr);
    assert_tone_mapped(args(true, false));
}

#[test]
fn hdr_args_use_the_profiles_metadata_mode() {
    let home = Home::new();
    let config = home.open();
    config.set_hdr_enabled(true);
    config.set_mpv_profile(&MpvProfile { hdr_metadata: HdrMetadata::SourceDynamic, ..config.mpv_profile("Medium Quality") });
    let args = config.mpv_args_for_profile("Medium Quality", true, false);
    assert!(has(&args, "--target-colorspace-hint=auto") && has(&args, "--target-colorspace-hint-mode=source-dynamic"));
    let args = config.mpv_args_for_profile("Medium Quality", true, true);
    assert!(has(&args, "--target-colorspace-hint=no") && !has(&args, "--target-colorspace-hint-mode=source-dynamic"));
}

/// The part of `dolbyVisionArgsComposeWithHdrOutputModes` this crate decides. bloom-policy
/// appends its filter to these.
#[test]
fn a_deinterlacing_profile_keeps_its_filter_in_hdr() {
    let home = Home::new();
    let config = home.open();
    config.set_hdr_enabled(true);
    config.set_mpv_profile(&MpvProfile { deinterlace: true, deinterlace_method: "bwdif".into(), ..config.mpv_profile("Medium Quality") });
    assert!(has(&config.mpv_args_for_profile("Medium Quality", true, false), "--vf=lavfi=[bwdif]"));
}

#[test]
fn quality_profiles_emit_their_options_in_order() {
    let home = Home::new();
    let config = home.open();
    let args = |name| config.mpv_args_for_profile(name, false, false);
    assert!(has(&args("Low Quality"), "--profile=fast"));
    assert!(has(&args("Medium Quality"), "--profile=high-quality"));
    let high = args("High Quality");
    for arg in ["--profile=high-quality", "--linear-downscaling=no", "--correct-downscaling=yes"] { assert!(has(&high, arg), "{arg}"); }
    let order = [
        "--glsl-shaders-clr", "--glsl-shaders-append=~~/shaders/FSRCNNX_x2_8-0-4-1.glsl", "--scale=ewa_lanczos",
        "--glsl-shaders-append=~~/shaders/KrigBilateral.glsl", "--cscale=ewa_lanczos", "--glsl-shaders-append=~~/shaders/SSimDownscaler.glsl", "--dscale=mitchell",
    ].map(|arg| index(&high, arg));
    assert!(order.is_sorted(), "{order:?}");
}

#[test]
fn art_profiles_emit_their_shader_and_deband_options() {
    let home = Home::new();
    let config = home.open();
    const ART: &str = "--glsl-shaders-append=~~/shaders/ArtCNN_C4F16.glsl";
    const NNEDI: &str = "--glsl-shaders-append=~~/shaders/nnedi3-nns32-win8x6.hook";
    const DEBAND: [&str; 5] = ["--deband=yes", "--deband-iterations=4", "--deband-threshold=48", "--deband-range=64", "--deband-grain=12"];
    for (name, shader, deband) in [("ArtCNN", ART, false), ("ArtCNN-Deband", ART, true), ("nnedi3", NNEDI, false), ("nnedi3-deband", NNEDI, true)] {
        let args = config.mpv_args_for_profile(name, false, false);
        assert_eq!(config.mpv_profile(name).windows_render_api, RenderApi::Vulkan);
        assert_eq!(args.iter().filter(|arg| *arg == shader).count(), 1, "{name}");
        for arg in ["--vo=gpu-next", "--hwdec=no", "--profile=high-quality", "--sub-fonts-dir=~~/fonts", "--sub-ass-override=no",
            "--sub-font=Gandhi Sans Bold", "--blend-subtitles=video", "--secondary-sub-ass-override=yes"] { assert!(has(&args, arg), "{name} {arg}"); }
        for arg in DEBAND { assert_eq!(has(&args, arg), deband, "{name} {arg}"); }
        assert_eq!(has(&args, "--deband=no"), !deband, "{name}");
    }
}

#[test]
fn profile_fields_persist() {
    let home = Home::new();
    let config = home.open();
    let medium = config.mpv_profile("Medium Quality");
    assert_eq!((medium.hdr_metadata, medium.windows_10bit_output), (HdrMetadata::Target, false));
    let mut profiles = vec![MpvProfile {
        hdr_metadata: HdrMetadata::SourceDynamic, windows_10bit_output: true, windows_render_api: RenderApi::D3d11, hwdec_enabled: false, hwdec_method: "no".into(),
        deinterlace: true, deinterlace_method: "bwdif".into(), video_output: "gpu".into(), interpolation: true, extra_args: vec!["--sub-auto=fuzzy".into()], name: "HDR Test".into(),
    }];
    profiles.extend(RenderApi::ALL.iter().map(|api| MpvProfile { windows_render_api: *api, ..MpvProfile::new(format!("Render API {api}")) }));
    for profile in &profiles { config.set_mpv_profile(profile); }
    let reloaded = home.open();
    for profile in &profiles { assert_eq!(&reloaded.mpv_profile(&profile.name), profile); }
}

#[test]
fn a_missing_or_unknown_render_api_is_auto() {
    let home = Home::new();
    drop(home.open());
    home.edit(|settings| {
        settings["mpv_profiles"]["Missing"] = json!({ "hwdec_enabled": true, "extra_args": [] });
        settings["mpv_profiles"]["Invalid"] = json!({ "hwdec_enabled": true, "extra_args": [], "windows_render_api": "metal" });
    });
    let config = home.open();
    for name in ["Missing", "Invalid"] { assert_eq!(config.mpv_profile(name).windows_render_api, RenderApi::Auto); }
}

#[test]
fn bundled_shaders_and_fonts_are_copied() {
    let home = Home::new();
    drop(home.open());
    for file in ["shaders/FSRCNNX_x2_8-0-4-1.glsl", "shaders/KrigBilateral.glsl", "shaders/SSimDownscaler.glsl", "shaders/ArtCNN_C4F16.glsl",
        "shaders/nnedi3-nns32-win8x6.hook", "fonts/GandhiSans-Regular.otf", "fonts/GandhiSans-Bold.otf", "fonts/GandhiSans-Italic.otf",
        "fonts/GandhiSans-BoldItalic.otf", "fonts/LICENSE-GandhiSans.txt"] {
        assert!(std::fs::metadata(home.paths().mpv_dir().join(file)).is_ok_and(|info| info.len() > 0), "{file}");
    }
}

#[test]
fn an_mpv_conf_becomes_a_profile() {
    let home = Home::new();
    let config = home.open();
    let conf = home.file("mpv.conf", "# global options\nprofile-cond=p[\"video-params/primaries\"] == \"bt.2020\"\n--save-position-on-quit\nsub-font=\"Noto Sans\"\n");
    assert_eq!(config.import_mpv_conf(&conf, "Imported").unwrap().imported_count, 3);
    assert_eq!(config.mpv_profile("Imported").extra_args,
        ["--profile-cond=p[\"video-params/primaries\"] == \"bt.2020\"", "--save-position-on-quit", "--sub-font=Noto Sans"]);
}

#[test]
fn imported_shader_options_are_normalized() {
    let home = Home::new();
    let config = home.open();
    let conf = home.file("mpv.conf", "glsl-shader=\"C:\\path with spaces\\ArtCNN.glsl\"\nglsl-shader-append='C:\\filters\\Other.glsl'\n\
        glsl-shaders-append=\"C:\\filters\\Third.glsl\"\nglsl-shaders-clr\nsub-font=\"Noto Sans\"\n");
    assert_eq!(config.import_mpv_conf(&conf, "Shaders").unwrap().imported_count, 4);
    let shaders = ["--glsl-shaders-append=C:\\path with spaces\\ArtCNN.glsl", "--glsl-shaders-append=C:\\filters\\Other.glsl", "--glsl-shaders-append=C:\\filters\\Third.glsl"];
    let extra = config.mpv_profile("Shaders").extra_args;
    assert_eq!(extra[..3], shaders);
    assert_eq!(extra[3..], ["--sub-font=Noto Sans"]);
    let args = config.mpv_args_for_profile("Shaders", false, false);
    for arg in shaders.iter().chain(&["--glsl-shaders-clr"]) { assert!(has(&args, arg), "{arg}"); }
}

#[test]
fn saved_options_are_sanitized_when_read() {
    let home = Home::new();
    drop(home.open());
    home.edit(|settings| settings["mpv_profiles"]["artcnn"] = json!({
        "hwdec_enabled": true, "hwdec_method": "auto", "deinterlace": false, "deinterlace_method": "", "video_output": "gpu-next", "interpolation": false,
        "extra_args": ["--glsl-shader=\"C:\\path with spaces\\ArtCNN.glsl\"", "--glsl-shaders=C:\\filters\\KrigBilateral.glsl",
            "--glsl-shaders-append=C:\\filters\\SSimDownscaler.glsl", "--glsl-shaders-clr"],
    }));
    let config = home.open();
    let shaders = ["--glsl-shaders-append=C:\\path with spaces\\ArtCNN.glsl", "--glsl-shaders-append=C:\\filters\\KrigBilateral.glsl", "--glsl-shaders-append=C:\\filters\\SSimDownscaler.glsl"];
    assert_eq!(config.mpv_profile("artcnn").extra_args, shaders);
    let args = config.mpv_args_for_profile("artcnn", false, false);
    let order: Vec<_> = ["--glsl-shaders-clr"].iter().chain(&shaders).map(|arg| index(&args, arg)).collect();
    assert!(order.is_sorted(), "{order:?}");
}

#[test]
fn edited_options_are_normalized() {
    let home = Home::new();
    let config = home.open();
    let extra_args = ["--glsl-shader=\"C:\\shader dir\\ArtCNN.glsl\"", "--gpu-api=vulkan", "--gpu-context=winvk", "--profile=fast", "--profile=custom", "--sub-font=\"Noto Sans\""];
    config.set_mpv_profile(&MpvProfile { extra_args: extra_args.map(str::to_owned).to_vec(), windows_render_api: RenderApi::Vulkan, ..MpvProfile::new("Edited") });
    assert_eq!(config.mpv_profile("Edited").extra_args, ["--glsl-shaders-append=C:\\shader dir\\ArtCNN.glsl", "--profile=fast", "--sub-font=Noto Sans"]);
}

#[test]
fn renaming_keeps_the_profile_and_who_uses_it() {
    let home = Home::new();
    let config = home.open();
    let old = MpvProfile {
        hwdec_enabled: false, hwdec_method: "no".into(), deinterlace: true, deinterlace_method: "bwdif".into(), video_output: "gpu".into(),
        interpolation: true, windows_render_api: RenderApi::Vulkan, extra_args: vec!["--sub-auto=fuzzy".into()], ..MpvProfile::new("Old Name")
    };
    config.set_mpv_profile(&old);
    config.set_default_mpv_profile("Old Name");
    config.set_library_mpv_profile("library-1", Some("Old Name"));
    config.set_series_mpv_profile("series-1", Some("Old Name"));

    let seen = Seen::on(config.changes());
    assert!(config.rename_mpv_profile("Old Name", "New Name"));
    assert_eq!(seen.take(), [Setting::MpvProfiles, Setting::DefaultMpvProfile, Setting::LibraryProfiles, Setting::SeriesProfiles]);
    let names = config.mpv_profile_names();
    assert!(!names.contains(&"Old Name".to_owned()) && names.contains(&"New Name".to_owned()));
    assert_eq!(config.default_mpv_profile(), "New Name");
    assert_eq!(config.mpv_profile_for("library-1", ""), "New Name");
    assert_eq!(config.mpv_profile_for("", "series-1"), "New Name");
    assert_eq!(config.mpv_profile("New Name"), MpvProfile { name: "New Name".into(), ..old });

    assert!(config.delete_mpv_profile("New Name"));
    assert_eq!(config.default_mpv_profile(), "Medium Quality");
    assert_eq!((config.library_mpv_profile("library-1"), config.series_mpv_profile("series-1")), (None, None));
}

#[test]
fn invalid_renames_and_deletions_change_nothing() {
    let home = Home::new();
    let config = home.open();
    config.set_mpv_profile(&MpvProfile::new("Custom"));
    let before = home.text();
    for name in BUILT_IN_PROFILES {
        assert!(!config.rename_mpv_profile(name, "Renamed"), "{name}");
        assert!(!config.delete_mpv_profile(name), "{name}");
    }
    for (old, new) in [("Custom", "Medium Quality"), ("Custom", "   "), ("Missing", "New Missing"), ("Custom", "Custom")] { assert!(!config.rename_mpv_profile(old, new)); }
    assert_eq!(home.text(), before);
}

#[test]
fn importing_leaves_out_what_bloom_manages() {
    let home = Home::new();
    let config = home.open();
    let managed = ["vo=gpu", "hwdec=vaapi", "gpu-api=vulkan", "gpu-context=winvk", "d3d11-output-format=rgba16hf", "vulkan-device=GPU-1"];
    let conf = home.file("mpv.conf", &format!("{}\naudio-file-auto=fuzzy\n= nonsense\n", managed.join("\n")));
    let result = config.import_mpv_conf(&conf, "Filtered").unwrap();
    assert_eq!(result.imported_count, 1);
    assert_eq!(result.filtered_options, managed.map(|line| format!("--{line}")));
    assert_eq!(result.skipped_lines, ["8: = nonsense"]);
    assert_eq!(config.mpv_profile("Filtered").extra_args, ["--audio-file-auto=fuzzy"]);
}

#[test]
fn importing_stops_at_the_first_section() {
    let home = Home::new();
    let config = home.open();
    let conf = home.file("mpv.conf", "sub-auto=fuzzy\n[high-quality]\nscale=ewa_lanczossharp\n");
    assert_eq!(config.import_mpv_conf(&conf, "Global Only").unwrap().imported_count, 1);
    assert_eq!(config.mpv_profile("Global Only").extra_args, ["--sub-auto=fuzzy"]);
}

#[test]
fn importing_needs_a_new_name_and_a_file() {
    let home = Home::new();
    let config = home.open();
    let conf = home.file("mpv.conf", "sub-auto=fuzzy\n");
    let before = config.mpv_profile_names();
    assert!(config.import_mpv_conf(&conf, "   ").is_err());
    assert!(config.import_mpv_conf(&conf, "Medium Quality").is_err());
    assert!(!config.import_mpv_conf(&home.dir.path().join("missing.conf"), "Missing").unwrap_err().is_empty());
    assert_eq!(config.mpv_profile_names(), before);
}

#[test]
fn base_options_name_the_users_own_files() {
    let home = Home::new();
    let config = home.open();
    let dir = home.paths().mpv_dir();
    let args = config.mpv_base_args();
    for arg in ["--no-osc", "--audio-fallback-to-null=yes", "--config=yes", "--demuxer-max-bytes=500M", "--demuxer-max-back-bytes=125M"] { assert!(has(&args, arg), "{arg}"); }
    assert!(has(&args, &format!("--config-dir={}", dir.display())));
    assert!(!args.iter().any(|arg| arg.starts_with("--include=")));
    std::fs::write(dir.join("mpv.conf"), "").unwrap();
    std::fs::create_dir_all(dir.join("scripts")).unwrap();
    std::fs::write(dir.join("scripts/a.lua"), "").unwrap();
    std::fs::write(dir.join("scripts/notes.txt"), "").unwrap();
    let args = config.mpv_base_args();
    assert!(has(&args, &format!("--include={}", dir.join("mpv.conf").display())));
    assert_eq!(args.iter().filter(|arg| arg.starts_with("--script=")).count(), 1);
}
