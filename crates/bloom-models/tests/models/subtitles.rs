use bloom_models::subtitle_search::sort_search_results;
use bloom_models::{
    SubtitleAppearance, SubtitleAppearancePatch, SubtitleBackground, SubtitleColor, SubtitleFont,
    SubtitleOutline, SubtitleSearchResult, SubtitleTiming,
};
use serde_json::{Value, json};

fn with(base: &SubtitleAppearance, values: Value) -> SubtitleAppearance {
    base.with(&SubtitleAppearancePatch::from_values(
        values.as_object().unwrap(),
    ))
}

#[test]
fn normalizes_and_validates_values() {
    let defaults = SubtitleAppearance::default();
    let set = |values| with(&defaults, values);
    for (value, size) in [
        (json!(10), 75),
        (json!(999), 200),
        (json!(112), 110),
        (json!(127.6), 130),
        (json!("150"), 100),
    ] {
        assert_eq!(
            set(json!({ "sizePercent": value })).size_percent,
            size,
            "{value}"
        );
    }
    let color = |text: &str| set(json!({ "textColor": text })).text_color;
    assert_eq!(color("#abcdef").to_string(), "#ABCDEF");
    assert_eq!(color("red"), SubtitleColor::Profile);
    assert_eq!(color("#12345"), SubtitleColor::Profile);
    // The profile's colour and an explicit white are different values.
    assert_eq!(defaults.text_color.to_string(), "default");
    assert_eq!(color("#FFFFFF").to_string(), "#FFFFFF");
    let white = set(json!({ "textColor": "#FFFFFF" }));
    assert_eq!(
        with(&white, json!({ "textColor": "Default" })).text_color,
        SubtitleColor::Profile
    );
    assert_eq!(
        set(json!({ "backgroundColor": "default" }))
            .background_color
            .to_string(),
        "#000000"
    );
    assert_eq!(
        set(json!({ "font": "Comic Sans" })).font,
        SubtitleFont::Default
    );
    assert_eq!(
        set(json!({ "outline": "huge" })).outline,
        SubtitleOutline::Default
    );
    assert_eq!(
        set(json!({ "background": "BOX" })).background,
        SubtitleBackground::Box
    );
    assert_eq!(
        set(json!({ "backgroundOpacity": 3 })).background_opacity,
        25
    );
    assert_eq!(
        set(json!({ "backgroundOpacity": 101 })).background_opacity,
        100
    );
    assert_eq!(set(json!({ "positionPercent": -5 })).position_percent, 0);
    assert_eq!(set(json!({ "positionPercent": 90 })).position_percent, 40);
    assert!(!set(json!({ "applyToStyled": 1 })).apply_to_styled);
    assert_eq!(set(json!({ "unknown": 5 })), defaults);
}

#[test]
fn json_round_trip() {
    let appearance = with(
        &SubtitleAppearance::default(),
        json!({
            "sizePercent": 140, "font": "monospace", "textColor": "#22C55E", "outline": "thin",
            "shadow": "soft", "positionPercent": 10, "applyToStyled": true,
        }),
    );
    assert_eq!(
        SubtitleAppearance::from_config(&appearance.to_config()),
        appearance
    );
    assert_eq!(appearance.to_config()["size_percent"], 140);
    assert_eq!(
        SubtitleAppearance::from_config(&json!({ "size_percent": "big" })),
        SubtitleAppearance::default()
    );
}

/// The keys and values `app.json` already holds.
#[test]
fn config_keeps_its_saved_shape() {
    assert_eq!(
        SubtitleAppearance::default().to_config(),
        json!({
            "size_percent": 100, "font": "default", "text_color": "default", "outline_color": "default",
            "outline": "default", "shadow": "default", "background": "off", "background_color": "#000000",
            "background_opacity": 75, "position_percent": 0, "apply_to_styled": false,
        })
    );
}

#[test]
fn results_sort_best_first() {
    let result = |id: &str, score, downloads, hash_match| SubtitleSearchResult {
        id: id.into(),
        score,
        downloads,
        hash_match,
        ..SubtitleSearchResult::default()
    };
    let mut results = [
        result("a", 5.0, 10, false),
        result("b", 9.0, 1, false),
        result("c", 1.0, 0, true),
        result("d", 9.0, 50, false),
        result("e", 5.0, 10, false),
    ];
    sort_search_results(&mut results);
    let ids: Vec<_> = results.iter().map(|result| result.id.as_str()).collect();
    assert_eq!(ids, ["c", "d", "b", "a", "e"]);
}

#[test]
fn timing_ignores_rounding_noise() {
    assert!(
        SubtitleTiming {
            offset_ms: 0,
            scale: 1.0 + 1e-12
        }
        .is_identity()
    );
    assert!(
        !SubtitleTiming {
            offset_ms: 1,
            scale: 1.0
        }
        .is_identity()
    );
    assert!(
        !SubtitleTiming {
            offset_ms: 0,
            scale: 1.001
        }
        .is_identity()
    );
}
