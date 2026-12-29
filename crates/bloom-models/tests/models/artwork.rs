use bloom_models::hero_backdrops::{MAX_BACKDROPS, refs};
use bloom_models::{
    ArtworkKind, ArtworkOwnerKind, ArtworkRef, ArtworkSet, ArtworkSources, Thumbhashes,
};

/// Keys printed by the C++ `ArtworkRef::cacheKey` under Qt 6.12. Existing image caches use them.
#[test]
fn cache_keys_match_the_existing_cache() {
    let cases = [
        (
            ArtworkRef::new("connection-1", "movie-1", ArtworkKind::Backdrop, "tag-1")
                .with_index(2)
                .with_width(1920),
            "artwork:eyJjb25uZWN0aW9uSWQiOiJjb25uZWN0aW9uLTEiLCJpbmRleCI6MiwiaXRlbUlkIjoibW92aWUtMSIsImtpbmQiOiJiYWNrZHJvcCIsIm93bmVyS2luZCI6Im1lZGlhSXRlbSIsInJlcXVlc3RlZFdpZHRoIjoxOTIwLCJ0YWciOiJ0YWctMSJ9",
        ),
        (
            ArtworkRef::new(
                "c\"\\/ü",
                "東京\n\t\u{1}\u{1f}\u{7f}😀",
                ArtworkKind::ClearArt,
                "",
            )
            .with_owner(ArtworkOwnerKind::Extra),
            "artwork:eyJjb25uZWN0aW9uSWQiOiJjXCJcXC_DvCIsImluZGV4IjowLCJpdGVtSWQiOiLmnbHkuqxcblx0XHUwMDAxXHUwMDFmf_CfmIAiLCJraW5kIjoiY2xlYXJBcnQiLCJvd25lcktpbmQiOiJleHRyYSIsInJlcXVlc3RlZFdpZHRoIjowLCJ0YWciOiIifQ",
        ),
        (
            ArtworkRef::new("a", "b?>", ArtworkKind::Unknown, "~~~???>>>")
                .with_owner(ArtworkOwnerKind::Collection)
                .with_index(-1)
                .with_width(7),
            "artwork:eyJjb25uZWN0aW9uSWQiOiJhIiwiaW5kZXgiOi0xLCJpdGVtSWQiOiJiPz4iLCJraW5kIjoidW5rbm93biIsIm93bmVyS2luZCI6ImNvbGxlY3Rpb24iLCJyZXF1ZXN0ZWRXaWR0aCI6NywidGFnIjoifn5-Pz8_Pj4-In0",
        ),
    ];
    for (artwork, key) in cases {
        assert_eq!(artwork.cache_key(), key);
        assert_eq!(ArtworkRef::from_cache_key(key), Some(artwork));
    }
}

#[test]
fn cache_key_is_token_free_and_round_trips() {
    let artwork = ArtworkRef::new("connection-1", "movie-1", ArtworkKind::Backdrop, "tag-1")
        .with_index(2)
        .with_width(1920);
    let signed = artwork
        .clone()
        .with_source_url("https://images.test/a?api_key=secret-token");
    assert_eq!(signed, artwork);
    assert_eq!(signed.cache_key(), artwork.cache_key());
    let decoded = ArtworkRef::from_cache_key(&signed.cache_key()).unwrap();
    assert_eq!(decoded, artwork);
    assert!(decoded.is_valid());

    for shown in [
        format!("{signed:?}"),
        serde_json::to_string(&signed).unwrap(),
        signed.cache_key(),
    ] {
        assert!(
            !shown.contains("secret-token") && !shown.contains("api_key"),
            "{shown}"
        );
    }
    for broken in ["", "artwork:", "artwork:%%%", "artwork:e30x", "image:e30"] {
        assert!(
            ArtworkRef::from_cache_key(broken).is_none_or(|artwork| !artwork.is_valid()),
            "{broken}"
        );
    }
}

#[test]
fn sources_follow_the_image_until_cleared() {
    let sources = ArtworkSources::default();
    let artwork = |index: usize| {
        ArtworkRef::new(
            "sources",
            format!("item-{index}"),
            ArtworkKind::Primary,
            "t",
        )
    };
    let url = |index: usize| {
        format!("https://images.example.test/item-{index}.webp?X-Amz-Signature=transient")
    };
    let first = artwork(0)
        .with_owner(ArtworkOwnerKind::Person)
        .with_source_url(url(0));
    sources.remember([&first]);
    for index in 1..ArtworkSources::REMEMBERED {
        sources.remember([&artwork(index).with_source_url(url(index))]);
    }
    // Read back from a cache key at another width, the reference still finds its URL.
    let adjusted = ArtworkRef::from_cache_key(&first.clone().with_width(640).cache_key()).unwrap();
    assert_eq!(adjusted.requested_width, 640);
    assert_eq!(adjusted.owner_kind, ArtworkOwnerKind::Person);
    assert_eq!(sources.url_of(&adjusted), Some(url(0)));
    // Another owner or tag is another image.
    assert_eq!(sources.url_of(&artwork(0)), None);
    // Its own URL comes first, and a later one replaces the remembered one.
    assert_eq!(
        sources.url_of(&first.clone().with_source_url("own")),
        Some("own".into())
    );
    sources.remember([&artwork(1).with_source_url("later")]);
    assert_eq!(sources.url_of(&artwork(1)), Some("later".into()));
    assert!(!format!("{sources:?}").contains("Signature"));

    // The oldest go when many more follow.
    for index in 0..2 * ArtworkSources::REMEMBERED {
        sources.remember([&artwork(10_000 + index).with_source_url(url(index))]);
    }
    assert_eq!(sources.url_of(&adjusted), None);
    assert!(
        sources
            .url_of(&artwork(10_000 + ArtworkSources::REMEMBERED))
            .is_some()
    );

    sources.clear();
    assert_eq!(
        sources.url_of(&artwork(10_000 + ArtworkSources::REMEMBERED)),
        None
    );
}

fn backdrop(item: &str, index: i32, tag: &str) -> ArtworkRef {
    ArtworkRef::new("connection-1", item, ArtworkKind::Backdrop, tag).with_index(index)
}

fn set(main: Option<ArtworkRef>, all: Vec<ArtworkRef>) -> ArtworkSet {
    ArtworkSet {
        backdrop: main,
        all,
        ..ArtworkSet::default()
    }
}

fn tags(refs: &[ArtworkRef]) -> Vec<&str> {
    refs.iter().map(|artwork| artwork.tag.as_str()).collect()
}

#[test]
fn main_backdrop_first_then_the_others_by_index() {
    let main = backdrop("movie-1", 0, "b0");
    let several = set(
        Some(main.clone()),
        vec![
            backdrop("movie-1", 2, "b2"),
            main.clone(),
            backdrop("movie-1", 1, "b1"),
        ],
    );
    assert_eq!(tags(&refs(&several, MAX_BACKDROPS)), ["b0", "b1", "b2"]);
    assert_eq!(
        tags(&refs(&set(Some(main.clone()), vec![main]), MAX_BACKDROPS)),
        ["b0"]
    );
}

#[test]
fn other_owners_kinds_and_repeats_are_left_out() {
    let main = backdrop("movie-1", 0, "b0");
    let artwork = set(
        Some(main.clone()),
        vec![
            main.clone(),
            // An episode's series backdrop.
            backdrop("series-1", 1, "series"),
            backdrop("movie-1", 1, "owned").with_owner(ArtworkOwnerKind::Collection),
            ArtworkRef::new("connection-1", "movie-1", ArtworkKind::Thumb, "thumb"),
            // The same image at a second position.
            backdrop("movie-1", 1, "b0"),
            backdrop("movie-1", 2, "b2"),
            backdrop("movie-1", 2, "b2"),
        ],
    );
    assert_eq!(tags(&refs(&artwork, MAX_BACKDROPS)), ["b0", "b2"]);
}

#[test]
fn limit_and_missing_main_backdrop() {
    let all: Vec<_> = (0..12)
        .map(|index| backdrop("movie-1", index, &format!("b{index}")))
        .collect();
    let artwork = set(Some(all[0].clone()), all.clone());
    assert_eq!(refs(&artwork, MAX_BACKDROPS).len(), 8);
    assert_eq!(tags(&refs(&artwork, 3)), ["b0", "b1", "b2"]);
    assert!(refs(&artwork, 0).is_empty());
    assert!(refs(&set(None, all), MAX_BACKDROPS).is_empty());
}

#[test]
fn artwork_of_a_remap_keeps_images_it_lacks() {
    let main = backdrop("movie-1", 0, "a");
    let logo = ArtworkRef::new("connection-1", "movie-1", ArtworkKind::Logo, "logo");
    let thumb = ArtworkRef::new("connection-1", "movie-1", ArtworkKind::Thumb, "thumb");
    let mut shown = ArtworkSet {
        logo: Some(logo.clone()),
        ..set(Some(main.clone()), vec![main.clone()])
    };
    shown.update_from(&ArtworkSet {
        thumb: Some(thumb),
        thumbhashes: Thumbhashes {
            thumb: "hash".into(),
            ..Thumbhashes::default()
        },
        ..set(Some(main.clone()), vec![main, backdrop("movie-1", 1, "b")])
    });
    assert_eq!(tags(&refs(&shown, MAX_BACKDROPS)), ["a", "b"]);
    assert_eq!(shown.thumb.unwrap().tag, "thumb");
    assert_eq!(shown.thumbhashes.thumb, "hash");
    assert_eq!(shown.logo, Some(logo));
}
