//! Ports the provider cases of `tests/ArtworkRefreshTest.cpp`, the artwork refreshes of
//! `tests/SiloCatalogServiceTest.cpp` and `pooledMemberArtworkUsesOwnServerAndToken`.

mod support;

use bloom_models::provider::{ArtworkProvider, ProviderDetailMapping, ProviderKind};
use bloom_models::{ArtworkKind, ArtworkRef, MediaItem, hero_backdrops};
use bloom_services::artwork_provider;
use bloom_services::auth::SignIn;
use serde_json::{Value, json};
use support::servers::{Servers, account};
use support::*;

#[test]
fn artwork_uses_its_own_connections_server_and_token() {
    let servers = Servers::new();
    let app = App::new(&servers.http);
    for (id, host) in [("alice", "media.test"), ("carol", "other.test"), ("dave", "third.test")] {
        let user = format!("u-{id}");
        app.save(&connection(ProviderKind::Jellyfin, id, host, &user), &format!("token-{id}"), "", id == "alice");
        servers.add(&format!("token-{id}"), account(&user, host));
    }
    assert_eq!(app.auth.restore(), Ok(Some(SignIn::Done)));
    app.auth.track(&["alice".into(), "carol".into()]);
    let artwork = artwork_provider(&app.auth);
    let poster = |connection: &str| ArtworkRef::new(connection, "item-1", ArtworkKind::Primary, "").with_width(400);
    let request = artwork.resolve_artwork(&poster("carol")).unwrap();
    assert_eq!(request.url.host_str(), Some("other.test"));
    assert!(request.headers.get("Authorization").unwrap().contains("Token=\"token-carol\""));
    // A connection not in use has no session.
    assert_eq!(artwork.resolve_artwork(&poster("dave")), None);
    // Nor does one that moved to another server since its session was opened.
    app.config.upsert_connection(connection(ProviderKind::Jellyfin, "carol", "new.test", "u-carol"), false).unwrap();
    assert_eq!(artwork.resolve_artwork(&poster("carol")), None);
}

#[test]
fn jellyfin_refreshes_to_the_same_request() {
    let (_queue, app) = jellyfin_app();
    let artwork = artwork_provider(&app.auth);
    let poster = ArtworkRef::new("connection-jellyfin", "item-1", ArtworkKind::Primary, "stable-tag").with_width(640);
    let resolved = artwork.resolve_artwork(&poster).unwrap();
    assert_eq!(resolved.url.path(), "/Items/item-1/Images/Primary");
    let query: Vec<_> = resolved.url.query_pairs().collect();
    for (name, value) in [("fillWidth", "640"), ("quality", "95"), ("tag", "stable-tag")] {
        assert!(query.contains(&(name.into(), value.into())), "{name}");
    }
    assert!(resolved.headers.get("Authorization").unwrap().contains("Token=\"token-1\""));
    assert_eq!(artwork.refresh_artwork(&poster), Some(resolved));
}

/// Refreshes `artwork` while the server answers `detail`.
fn refresh(queue: &Queue, app: &App, artwork: &ArtworkRef, detail: &Value) -> Option<String> {
    let sent = queue.requests().len();
    queue.reply(200, detail.to_string());
    let request = artwork_provider(&app.auth).refresh_artwork(artwork);
    assert_eq!(queue.paths(sent), [format!("/api/v2/catalog/items/{}", artwork.item_id)]);
    request.map(|request| request.url.into())
}

fn map(app: &App, detail: &Value) -> MediaItem {
    let session = app.auth.active().unwrap();
    let mapping = ProviderDetailMapping { extended_artwork: true };
    session.adapter().map_media_detail(detail, session.id(), mapping).unwrap()
}

#[test]
fn a_season_poster_refreshes_from_its_own_field() {
    let (queue, app) = silo_app();
    let episode = |still: &str, season: &str| {
        json!({"content_id": "episode-1", "type": "episode", "series_id": "series-1",
               "poster_url": format!("https://silo.example.test/img/still.webp?sig={still}"),
               "season_poster_url": format!("https://silo.example.test/img/season.webp?sig={season}")})
    };
    let session = app.auth.active().unwrap();
    let item = session.adapter().map_media_item(&episode("a", "b"), session.id()).unwrap();
    // Both are the episode's primary artwork.
    let renewed = episode("c", "d");
    let season = item.artwork.parent_primary.unwrap();
    let still = item.artwork.primary.unwrap();
    let url = |name: &str| Some(format!("https://silo.example.test/img/{name}"));
    assert_eq!(refresh(&queue, &app, &season, &renewed), url("season.webp?sig=d"));
    assert_eq!(refresh(&queue, &app, &still, &renewed), url("still.webp?sig=c"));
}

#[test]
fn an_extended_backdrop_refreshes_to_the_same_image() {
    let (queue, app) = silo_app();
    let old = map(&app, &extended_movie("old"));
    let backdrops = hero_backdrops::refs(&old.artwork, usize::MAX);
    assert_eq!(backdrops.len(), 3);
    let renewed = |name: &str| format!("https://silo.example.test/api/v2/artwork/{name}.webp?sig=new");
    let new = extended_movie("new");
    let after = |artwork: &ArtworkRef, detail: &Value| refresh(&queue, &app, artwork, detail);
    assert_eq!(after(&backdrops[0], &new), Some(renewed("backdrop-0")));
    assert_eq!(after(&backdrops[2], &new), Some(renewed("backdrop-2")));
    assert_eq!(after(old.artwork.thumb.as_ref().unwrap(), &new), Some(renewed("thumb")));

    let with_backdrops = |names: &[&str]| {
        let mut detail = new.clone();
        detail["backdrop_urls"] = names.iter().map(|name| renewed(name)).collect();
        detail
    };
    // Reordered on the server: the path still finds it.
    let reordered = with_backdrops(&["backdrop-0", "backdrop-2", "backdrop-1"]);
    assert_eq!(after(&backdrops[2], &reordered), Some(renewed("backdrop-2")));
    // Removed or replaced artwork resolves nothing, never the image now at its position.
    let removed = with_backdrops(&["backdrop-0", "backdrop-2"]);
    assert_eq!(after(&backdrops[1], &removed), None);
    assert_eq!(after(&backdrops[2], &removed), Some(renewed("backdrop-2")));
    assert_eq!(after(&backdrops[1], &with_backdrops(&["backdrop-0", "fresh-1"])), None);
    // The main backdrop follows backdrop_url even when it is replaced.
    let mut replaced = with_backdrops(&["fresh-0", "fresh-1"]);
    replaced["backdrop_url"] = renewed("fresh-0").into();
    assert_eq!(after(&backdrops[0], &replaced), Some(renewed("fresh-0")));
}

/// Home rows kept across restarts hold references without addresses. The live rows supply those, for as
/// long as the session that signed them.
#[test]
fn signed_addresses_end_with_the_session() {
    let (_queue, app) = silo_app();
    let session = app.auth.active().unwrap();
    let card = json!({"content_id": "movie-1", "type": "movie", "title": "Movie",
        "poster_url": "https://silo.example.test/img/p.webp?sig=a"});
    let poster = session.adapter().map_media_item(&card, session.id()).unwrap().artwork.primary.unwrap();
    let stored: ArtworkRef = serde_json::from_value(serde_json::to_value(&poster).unwrap()).unwrap();
    let request = artwork_provider(&app.auth).resolve_artwork(&stored).unwrap();
    assert_eq!(request.url.query(), Some("sig=a"));

    app.auth.discard();
    assert_eq!(session.adapter().artwork_sources().unwrap().url_of(&stored), None);
}
