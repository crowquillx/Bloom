use bloom_models::{
    SubtitleAppearance, SubtitleBackground, SubtitleColor, SubtitleFont, SubtitleOutline,
    SubtitleShadow,
};
use bloom_policy::subtitle_style::{
    MpvProperty, changed_properties, lifted, mpv_arguments, mpv_properties, preview_properties,
};

fn with(change: impl FnOnce(&mut SubtitleAppearance)) -> SubtitleAppearance {
    let mut appearance = SubtitleAppearance::default();
    change(&mut appearance);
    appearance
}

fn args(args: &[&str]) -> Vec<String> {
    args.iter().map(|arg| (*arg).to_owned()).collect()
}

fn color(text: &str) -> SubtitleColor {
    SubtitleColor::parse(text).expect("a colour")
}

#[track_caller]
fn assert_values(properties: &[MpvProperty], expected: &[(&str, &str)]) {
    for (name, value) in expected {
        let found = properties.iter().find(|(property, _)| property == name);
        assert_eq!(found.map(|(_, value)| &**value), Some(*value), "{name}");
    }
}

#[test]
fn defaults_leave_mpv_styling_alone() {
    let appearance = SubtitleAppearance::default();
    assert!(mpv_arguments(&appearance).is_empty());
    let expected = [
        ("sub-scale", "1"),
        ("sub-font", "sans-serif"),
        ("sub-color", "#FFFFFFFF"),
        ("sub-border-style", "outline-and-shadow"),
        ("sub-border-color", "#FF000000"),
        ("sub-border-size", "1.65"),
        ("sub-shadow-offset", "0"),
        ("sub-shadow-color", "#AF000000"),
        ("sub-pos", "100"),
        ("sub-ass-override", "scale"),
    ];
    let expected = expected.map(|(name, value)| (name, value.to_owned()));
    assert_eq!(mpv_properties(&appearance, &[]), expected);
}

#[test]
fn each_field_maps_to_mpv_options() {
    let shadow = &["--sub-shadow-offset=1.5", "--sub-shadow-color=#C0000000"][..];
    for (appearance, expected) in [
        (with(|a| a.size_percent = 150), &["--sub-scale=1.50"][..]),
        (with(|a| a.size_percent = 75), &["--sub-scale=0.75"]),
        (
            with(|a| a.font = SubtitleFont::GandhiSansBold),
            &["--sub-font=Gandhi Sans Bold"],
        ),
        (
            with(|a| a.font = SubtitleFont::Serif),
            &["--sub-font=serif"],
        ),
        (
            with(|a| a.text_color = color("#FACC15")),
            &["--sub-color=#FACC15"],
        ),
        (
            with(|a| a.outline_color = color("#1E3A5F")),
            &["--sub-border-color=#1E3A5F"],
        ),
        (
            with(|a| a.outline = SubtitleOutline::Off),
            &["--sub-border-size=0"],
        ),
        (
            with(|a| a.outline = SubtitleOutline::Thick),
            &["--sub-border-size=3.6"],
        ),
        (
            with(|a| a.shadow = SubtitleShadow::Off),
            &["--sub-shadow-offset=0"],
        ),
        (with(|a| a.shadow = SubtitleShadow::Medium), shadow),
        (with(|a| a.position_percent = 15), &["--sub-pos=85"]),
        (
            with(|a| a.apply_to_styled = true),
            &["--sub-ass-override=force"],
        ),
    ] {
        assert_eq!(mpv_arguments(&appearance), expected);
    }
}

#[test]
fn explicit_colours_apply_under_any_profile() {
    let profile = args(&["--sub-color=#FFFACC15", "--sub-border-color=#FF1E3A5F"]);
    let white = with(|a| {
        a.text_color = color("#FFFFFF");
        a.outline_color = color("#000000");
    });
    assert_eq!(
        mpv_arguments(&white),
        ["--sub-color=#FFFFFF", "--sub-border-color=#000000"]
    );
    assert_values(
        &mpv_properties(&white, &profile),
        &[("sub-color", "#FFFFFF"), ("sub-border-color", "#000000")],
    );
    let unset = mpv_properties(&SubtitleAppearance::default(), &profile);
    assert_values(&unset, &[("sub-color", "#FFFACC15")]);
}

#[test]
fn box_replaces_outline_and_shadow() {
    let appearance = with(|a| {
        a.background = SubtitleBackground::Box;
        a.background_color = color("#1E3A5F");
        a.background_opacity = 50;
        a.outline = SubtitleOutline::Thick;
        a.shadow = SubtitleShadow::Strong;
        a.outline_color = color("#FFFFFF");
    });
    assert_eq!(
        mpv_arguments(&appearance),
        [
            "--sub-border-style=opaque-box",
            "--sub-border-color=#801E3A5F",
            "--sub-border-size=4",
            "--sub-shadow-offset=0",
        ]
    );
}

#[test]
fn default_fields_resolve_to_profile_then_mpv() {
    let profile = args(&[
        "--sub-font=Gandhi Sans Bold",
        "--sub-border-size=1",
        "--sub-border-size=2.4",
        "--sub-outline-color=#FF112233",
        "--sub-shadow-offset=0.75",
        "--sub-ass-override=no",
        "--fullscreen",
    ]);
    assert_values(
        &mpv_properties(&SubtitleAppearance::default(), &profile),
        &[
            ("sub-font", "Gandhi Sans Bold"),
            ("sub-border-size", "2.4"),
            ("sub-border-color", "#FF112233"),
            ("sub-ass-override", "no"),
            ("sub-scale", "1"),
        ],
    );
    let own = with(|a| {
        a.font = SubtitleFont::Verdana;
        a.apply_to_styled = true;
    });
    assert_values(
        &mpv_properties(&own, &profile),
        &[
            ("sub-font", "Verdana"),
            ("sub-ass-override", "force"),
            ("sub-border-size", "2.4"),
        ],
    );
}

#[test]
fn changes_set_only_differences() {
    let profile = args(&["--sub-border-size=2.4"]);
    let properties = |appearance: &SubtitleAppearance| mpv_properties(appearance, &profile);
    let from = properties(&SubtitleAppearance::default());
    let to = properties(&with(|a| a.size_percent = 125));
    let larger = [("sub-scale", "1.25".to_owned())];
    assert_eq!(changed_properties(&from, &to), larger);
    assert!(changed_properties(&to, &to).is_empty());

    // A `sub-ass-override` changed with mpv's own keys is not sent back.
    let styled = with(|a| a.apply_to_styled = true);
    let styled_larger = SubtitleAppearance {
        size_percent: 125,
        ..styled.clone()
    };
    let changed = changed_properties(&properties(&styled), &properties(&styled_larger));
    assert_eq!(changed, larger);

    // Turning the box off restores the profile's outline, not mpv's.
    let boxed = properties(&with(|a| a.background = SubtitleBackground::Box));
    assert_values(
        &changed_properties(&boxed, &from),
        &[
            ("sub-border-size", "2.4"),
            ("sub-border-style", "outline-and-shadow"),
            ("sub-border-color", "#FF000000"),
        ],
    );
}

#[test]
fn preview_follows_the_profile() {
    let profile = args(&["--sub-font-size=48", "--sub-border-size=2.4"]);
    assert_values(
        &preview_properties(&SubtitleAppearance::default(), &profile),
        &[("sub-font-size", "48"), ("sub-border-size", "2.4")],
    );
    assert_values(
        &preview_properties(&with(|a| a.outline = SubtitleOutline::Thin), &[]),
        &[("sub-font-size", "38"), ("sub-border-size", "1.2")],
    );
}

#[test]
fn lifting_never_lowers_subtitles() {
    let place = |own: i32, covered: i32| {
        let properties = lifted(mpv_properties(&with(|a| a.position_percent = own), &[]), covered);
        properties.into_iter().find(|(name, _)| *name == "sub-pos").unwrap().1
    };
    assert_eq!([place(0, 0), place(0, 25), place(15, 25), place(30, 25)], ["100", "75", "75", "70"]);
}
