//! Ports of the artwork refresh cases of `tests/SiloCatalogServiceTest.cpp` and
//! `tests/ArtworkRefreshTest.cpp`, against scripted sessions.

mod common;

use std::sync::{Arc, Mutex};

use bloom_models::artwork::{ArtworkKind, ArtworkOwnerKind, ArtworkRef};
use bloom_models::hero_backdrops::{self, MAX_BACKDROPS};
use bloom_models::http::ProviderHttpRequest;
use bloom_models::provider::{
    ArtworkProvider, ProviderAdapter, ProviderDetailMapping, ProviderRequestContext,
};
use bloom_silo::{SiloArtworkProvider, SiloArtworkSessions, SiloProviderAdapter};
use common::item;
use serde_json::{Value, json};

/// One signed-in connection that answers every read with `answer`.
#[derive(Default)]
struct Session {
    answer: Value,
    reads: Mutex<Vec<String>>,
}

impl SiloArtworkSessions for &Session {
    fn context(&self, connection_id: &str) -> Option<ProviderRequestContext> {
        (connection_id == "silo").then(|| ProviderRequestContext {
            base_url: "https://silo.example.test".into(),
            access_token: "access-1".into(),
            profile_id: "profile-1".into(),
            ..ProviderRequestContext::default()
        })
    }

    fn read(&self, _connection_id: &str, request: ProviderHttpRequest) -> Option<Vec<u8>> {
        self.reads
            .lock()
            .unwrap()
            .push(request.url.path().to_owned());
        (!self.answer.is_null()).then(|| self.answer.to_string().into_bytes())
    }
}

/// The URL `reference` refreshes to, after one read of `route`.
#[track_caller]
fn refreshed(reference: &ArtworkRef, route: &str, answer: Value) -> Option<String> {
    let session = Session {
        answer,
        ..Session::default()
    };
    let request = SiloArtworkProvider::new(&session, Arc::default()).refresh_artwork(reference);
    assert_eq!(*session.reads.lock().unwrap(), [route]);
    request.map(|request| request.url.to_string())
}

// seasonPosterRefreshReadsItsOwnField
#[test]
fn season_poster_refresh_reads_its_own_field() {
    let artwork = item(&json!({
        "content_id": "episode-1", "type": "episode", "series_id": "series-1",
        "poster_url": "https://silo.example.test/img/still.webp?sig=a",
        "season_poster_url": "https://silo.example.test/img/season.webp?sig=b",
    }))
    .artwork;
    let episode = json!({
        "content_id": "episode-1", "type": "episode",
        "poster_url": "https://silo.example.test/img/still.webp?sig=c",
        "season_poster_url": "https://silo.example.test/img/season.webp?sig=d",
    });
    // Both are the episode's primary artwork; each refreshes to its own field.
    for (reference, expected) in [
        (artwork.parent_primary, "season.webp?sig=d"),
        (artwork.primary, "still.webp?sig=c"),
    ] {
        assert_eq!(
            refreshed(
                &reference.unwrap(),
                "/api/v2/catalog/items/episode-1",
                episode.clone()
            ),
            Some(format!("https://silo.example.test/img/{expected}"))
        );
    }
}

fn signed(name: &str, signature: &str) -> String {
    format!("https://silo.example.test/api/v2/artwork/{name}.webp?sig={signature}")
}

fn movie(signature: &str) -> Value {
    let url = |name| signed(name, signature);
    json!({
        "content_id": "movie-1", "type": "movie", "title": "Heat",
        "backdrop_url": url("backdrop-0"),
        "backdrop_urls": [url("backdrop-0"), url("backdrop-1"), url("backdrop-2")],
        "thumb_url": url("thumb"),
    })
}

// extendedBackdropRefreshFindsItsPosition
#[test]
fn extended_backdrop_refresh_finds_its_position() {
    let artwork = SiloProviderAdapter::new()
        .map_media_detail(
            &movie("old"),
            "silo",
            ProviderDetailMapping {
                extended_artwork: true,
            },
        )
        .unwrap()
        .artwork;
    let backdrops = hero_backdrops::refs(&artwork, MAX_BACKDROPS);
    assert_eq!(backdrops.len(), 3);
    let refresh = |reference: &ArtworkRef, detail: &Value| {
        refreshed(reference, "/api/v2/catalog/items/movie-1", detail.clone())
    };
    let renewed = |name| Some(signed(name, "new"));

    // Each image renews to itself under its new signature.
    let new = movie("new");
    assert_eq!(refresh(&backdrops[0], &new), renewed("backdrop-0"));
    assert_eq!(refresh(&backdrops[2], &new), renewed("backdrop-2"));
    assert_eq!(refresh(&artwork.thumb.unwrap(), &new), renewed("thumb"));

    // Reordered on the server: the path still finds it.
    let with_backdrops = |names: &[&str]| {
        let mut detail = movie("new");
        detail["backdrop_urls"] = names.iter().map(|name| signed(name, "new")).collect();
        detail
    };
    let reordered = with_backdrops(&["backdrop-0", "backdrop-2", "backdrop-1"]);
    assert_eq!(refresh(&backdrops[2], &reordered), renewed("backdrop-2"));

    // Removed or replaced artwork resolves nothing, never the image now at its position.
    let removed = with_backdrops(&["backdrop-0", "backdrop-2"]);
    assert_eq!(refresh(&backdrops[1], &removed), None);
    assert_eq!(refresh(&backdrops[2], &removed), renewed("backdrop-2"));
    let replaced = with_backdrops(&["backdrop-0", "fresh-1"]);
    assert_eq!(refresh(&backdrops[1], &replaced), None);
    // The main backdrop follows `backdrop_url` even when it is replaced.
    let mut replaced = with_backdrops(&["fresh-0", "fresh-1"]);
    replaced["backdrop_url"] = signed("fresh-0", "new").into();
    assert_eq!(refresh(&backdrops[0], &replaced), renewed("fresh-0"));
}

/// Every owner kind renews from the read that carries its image.
#[test]
fn each_owner_refreshes_from_its_own_read() {
    let new = |name| format!("https://cdn.test/{name}.webp?sig=new");
    let reference =
        |id: &str, kind, owner_kind| ArtworkRef::new("silo", id, kind, "").with_owner(owner_kind);
    let detail = json!({
        "content_id": "movie/1",
        "extras": [{"content_id": "a", "still_url": new("a")}, {"content_id": "b", "still_url": new("b")}],
        "versions": [
            {"file_id": "file-1", "chapters": [{"index": 4, "thumbnail_url": new("wrong-file")}]},
            {"file_id": "file-2", "chapters": [{"index": 4, "thumbnail_url": new("chapter")}]}],
    });
    let mut chapter =
        reference("movie/1", ArtworkKind::Chapter, ArtworkOwnerKind::Chapter).with_index(4);
    chapter.tag = "file-2".into();
    for (reference, route, answer, expected) in [
        (
            reference("lib-2", ArtworkKind::Primary, ArtworkOwnerKind::Library),
            "/api/v2/user/libraries",
            json!([{"id": "lib-1", "poster_url": new("one")}, {"id": "lib-2", "poster_url": new("two")}]),
            "two",
        ),
        (
            reference("7", ArtworkKind::Person, ArtworkOwnerKind::Person),
            "/api/v2/catalog/people/7",
            json!({"id": "7", "photo_url": new("person")}),
            "person",
        ),
        (
            chapter,
            "/api/v2/catalog/items/movie%2F1",
            detail.clone(),
            "chapter",
        ),
        (
            reference("movie/1", ArtworkKind::Primary, ArtworkOwnerKind::Extra).with_index(1),
            "/api/v2/catalog/items/movie%2F1",
            detail,
            "b",
        ),
    ] {
        assert_eq!(refreshed(&reference, route, answer), Some(new(expected)));
    }

    // No route reads one collection.
    let session = Session::default();
    let collection = reference("c1", ArtworkKind::Primary, ArtworkOwnerKind::Collection);
    let provider = SiloArtworkProvider::new(&session, Arc::default());
    assert_eq!(provider.refresh_artwork(&collection), None);
    assert!(session.reads.lock().unwrap().is_empty());
}

// siloRefreshCompletesAfterAuthenticationServiceDestruction: a refresh whose session is gone
#[test]
fn artwork_without_a_session_resolves_nothing() {
    let session = Session::default();
    let provider = SiloArtworkProvider::new(&session, Arc::default());
    let elsewhere = ArtworkRef::new("other", "movie-1", ArtworkKind::Primary, "")
        .with_source_url("https://silo.example.test/p.webp");
    assert_eq!(provider.resolve_artwork(&elsewhere), None);
    assert_eq!(provider.refresh_artwork(&elsewhere), None);
    assert!(session.reads.lock().unwrap().is_empty());

    // The read fails.
    let known = ArtworkRef::new("silo", "movie-1", ArtworkKind::Primary, "");
    assert_eq!(provider.refresh_artwork(&known), None);
}

/// The account's token goes to the server only, never to the store that signed URLs point at.
#[test]
fn authorization_stays_on_the_server() {
    let session = Session::default();
    let provider = SiloArtworkProvider::new(&session, Arc::default());
    let resolve = |source: &str| {
        let reference =
            ArtworkRef::new("silo", "movie-1", ArtworkKind::Primary, "").with_source_url(source);
        provider.resolve_artwork(&reference)
    };
    let own = resolve("/images/p.jpg?sig=a").unwrap();
    assert_eq!(
        own.url.as_str(),
        "https://silo.example.test/images/p.jpg?sig=a"
    );
    assert_eq!(own.headers.get("Authorization"), Some("Bearer access-1"));
    assert_eq!(own.headers.get("Accept"), Some("image/*"));

    let store = resolve("https://s3.example/p.jpg?X-Amz-Signature=a").unwrap();
    assert_eq!(store.url.host_str(), Some("s3.example"));
    assert_eq!(store.headers.get("Authorization"), None);
    assert_eq!(store.headers.get("X-Profile-Id"), None);

    for refused in ["file:///etc/passwd", "https://user:pw@s3.example/p.jpg"] {
        assert!(resolve(refused).is_none(), "{refused}");
    }
}

/// A reference read back from a disk cache has no address of its own. The one a fresh read of the same
/// image supplied is found, until the session that signed it ends.
#[test]
fn a_stored_reference_finds_the_address_of_a_fresh_read() {
    let session = Session::default();
    let adapter = SiloProviderAdapter::new();
    let provider = SiloArtworkProvider::new(&session, adapter.artwork_sources().unwrap().clone());
    let card = json!({
        "content_id": "movie-1", "type": "movie", "title": "Movie",
        "poster_url": "https://silo.example.test/img/p.webp?sig=a",
        "cast": [{"person_id": "person-1", "name": "Someone", "photo_url": "/img/face.webp?sig=b"}],
        "versions": [{"file_id": "file-1", "chapters": [
            {"start_seconds": 0.0, "thumbnail_url": "/img/chapter.webp?sig=c"},
        ]}],
    });
    let item = adapter.map_media_item(&card, "silo").unwrap();
    let images = [
        item.artwork.primary.clone().unwrap(),
        item.people[0].artwork.clone().unwrap(),
        item.versions[0].chapters[0].artwork.clone().unwrap(),
    ];
    let stored =
        images.map(|image| ArtworkRef::from_cache_key(&image.with_width(640).cache_key()).unwrap());
    let queries = stored.each_ref().map(|image| {
        assert_eq!(image.source_url(), None);
        provider
            .resolve_artwork(image)
            .unwrap()
            .url
            .query()
            .unwrap()
            .to_owned()
    });
    assert_eq!(queries, ["sig=a", "sig=b", "sig=c"]);
    assert!(!format!("{adapter:?}").contains("sig="));

    adapter.artwork_sources().unwrap().clear();
    assert!(
        stored
            .iter()
            .all(|image| provider.resolve_artwork(image).is_none())
    );
}

/// Renewed once, the next request for the image does not read its owner again.
#[test]
fn a_renewed_address_is_remembered() {
    let session = Session {
        answer: json!({"content_id": "movie-1", "poster_url": "https://silo.example.test/img/p.webp?sig=new"}),
        ..Session::default()
    };
    let provider = SiloArtworkProvider::new(&session, Arc::default());
    let poster = ArtworkRef::new("silo", "movie-1", ArtworkKind::Primary, "t");
    assert_eq!(provider.resolve_artwork(&poster), None);
    let renewed = provider.refresh_artwork(&poster);
    assert!(renewed.is_some());
    assert_eq!(provider.resolve_artwork(&poster.with_width(320)), renewed);
}
