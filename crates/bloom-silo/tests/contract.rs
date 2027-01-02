//! Checks every route the catalog and the adapter build against the pinned OpenAPI manifest: the
//! method, the path and each query parameter. Silo answers 422 to a parameter a route does not
//! declare.

mod common;

use std::collections::HashSet;

use bloom_models::HttpMethod;
use bloom_models::collection::CollectionKind;
use bloom_models::library::LibrarySort;
use bloom_models::provider::{
    CatalogPage, FilterFacet, HomeCard, ProviderAdapter, ProviderCollectionScope, ProviderRoute,
    ProviderRouteContext,
};
use bloom_models::requests::{
    BrowseKind, BrowseSort, DiscoveryItem, RequestBackend, RequestMediaType, RequestTitle,
};
use bloom_models::shuffle::ShuffleScopeKind;
use bloom_models::subtitle_appearance::SubtitleAppearance;
use bloom_silo::SiloProviderAdapter;
use common::{Op, Query, items, request};
use jiff::civil::date;
use serde_json::Value;

fn operations() -> Vec<Value> {
    let manifest: Value = serde_json::from_str(include_str!(
        "../../../tests/contracts/silo-v2-openapi-manifest.json"
    ))
    .unwrap();
    manifest["operations"].as_array().unwrap().clone()
}

/// The contract operation for a request, a literal path before a templated one.
fn find<'a>(operations: &'a [Value], method: HttpMethod, path: &str) -> Option<&'a Value> {
    let segments: Vec<_> = path.split('/').collect();
    operations
        .iter()
        .filter(|operation| operation["method"] == method.as_str())
        .filter(|operation| {
            let template: Vec<_> = operation["path"].as_str().unwrap().split('/').collect();
            template.len() == segments.len()
                && template
                    .iter()
                    .zip(&segments)
                    .all(|(template, segment)| template.starts_with('{') || template == segment)
        })
        .min_by_key(|operation| operation["path"].as_str().unwrap().matches('{').count())
}

#[track_caller]
fn check(operations: &[Value], method: HttpMethod, endpoint: &str) {
    let (path, query) = endpoint.split_once('?').unwrap_or((endpoint, ""));
    let operation = find(operations, method, path)
        .unwrap_or_else(|| panic!("{} {path} is not in the contract", method.as_str()));
    let declared: HashSet<_> = operation["parameters"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|parameter| parameter["in"] == "query")
        .map(|parameter| parameter["name"].as_str().unwrap())
        .collect();
    for (name, _) in url::form_urlencoded::parse(query.as_bytes()) {
        assert!(declared.contains(&*name), "{path} does not take {name}");
    }
}

#[test]
fn catalog_requests_match_the_contract() {
    let operations = operations();
    let item_id = || "item/1".to_owned();
    let library_id = || "library-1".to_owned();
    let shuffle_id = || "shuffle-1".to_owned();
    let title = RequestTitle {
        media_type: RequestMediaType::Tv,
        tmdb_id: 1399,
    };
    let page = CatalogPage {
        cursor: "next".into(),
        limit: 20,
        ..CatalogPage::default()
    };
    let library = Query {
        library_id: library_id(),
        ..Query::default()
    };
    let filters = |facet| Op::FilterOptions {
        library_id: library_id(),
        item_types: vec!["Movie".into()],
        recursive: true,
        facet,
    };
    let mut cases = vec![
        Op::Views,
        items(&Query {
            cursor: "next".into(),
            limit: 20,
            ..Query::default()
        }),
        items(&Query {
            genres: vec!["Drama".into()],
            ..library.clone()
        }),
        Op::Seasons {
            series_id: "series-1".into(),
        },
        Op::Episodes {
            season_id: "season-1".into(),
        },
        filters(FilterFacet::All),
        filters(FilterFacet::Genres),
        filters(FilterFacet::Studios),
        Op::NextUp {
            rewatching: false,
            cutoff: None,
        },
        Op::LatestMedia {
            library_id: library_id(),
        },
        Op::Item {
            item_id: item_id(),
            fields: Vec::new(),
        },
        Op::Chapters { item_id: item_id() },
        Op::SimilarItems {
            item_id: item_id(),
            limit: 12,
        },
        Op::Search {
            term: "heat".into(),
            library_id: library_id(),
            limit: 20,
        },
        Op::Versions { item_id: item_id() },
        Op::ThemeSongs { item_id: item_id() },
        Op::ThemeSongsCapability,
        Op::ThemeSongPlayback {
            owner_id: item_id(),
            theme_id: "theme-1".into(),
        },
        Op::PosterBadgeSettings,
        Op::PosterBadgeDefaults,
        Op::HomeSections {
            card_limit: Some(10),
        },
        Op::HomeCapabilities,
        Op::Watchlist {
            cursor: "next".into(),
            limit: 20,
        },
        Op::NotInterestedCapability,
        Op::UpcomingAirings {
            start: date(2026, 11, 1),
            time_zone_id: "Europe/Berlin".into(),
            filter: "following".into(),
            start_index: 0,
            limit: 0,
        },
        Op::MediaRequestStatus,
        Op::MediaRequestSearch {
            term: "heat".into(),
            page: 2,
        },
        Op::MediaRequestDetail(title),
        Op::CreateMediaRequest {
            title: Box::new(DiscoveryItem {
                name: "Show".into(),
                ..DiscoveryItem::new(RequestBackend::Silo, RequestMediaType::Tv, 1399)
            }),
            seasons: Vec::new(),
        },
        Op::MediaRequestDiscover,
        Op::MediaRequestDiscoverSection {
            key: "trending_series".into(),
            page: 3,
        },
        Op::MediaRequestDiscoverSection {
            key: "r_k3x9".into(),
            page: 3,
        },
        Op::MediaRequestList {
            cursor: "next".into(),
            limit: 20,
        },
        Op::CancelMediaRequest {
            request_id: item_id(),
        },
        Op::Person {
            person_id: item_id(),
        },
        Op::PersonItems {
            person_id: "7".into(),
            page: page.clone(),
        },
        Op::PersonSearch {
            term: "al pacino".into(),
            limit: 20,
        },
        Op::LibrarySections {
            library_id: library_id(),
            card_limit: Some(20),
        },
        Op::LibrarySectionItems {
            library_id: library_id(),
            section_id: "section-1".into(),
        },
        Op::CatalogSearchCapabilities,
        Op::LibraryLetters(Box::new(Query {
            sort_by: LibrarySort::Title,
            ..library
        })),
        Op::SetHomeDismissal {
            item_id: item_id(),
            card: HomeCard::ContinueWatching {
                progress_updated_at: "2026-10-30T20:15:00.000Z".into(),
            },
            dismissed: true,
        },
        Op::SetHomeDismissal {
            item_id: item_id(),
            card: HomeCard::NextUp {
                series_id: String::new(),
            },
            dismissed: false,
        },
        Op::SubtitleAppearance,
        Op::ResetSubtitleAppearance,
        Op::SetSubtitleAppearance {
            appearance: SubtitleAppearance::default(),
            document: String::new(),
        },
        Op::BecauseWatched {
            item_id: item_id(),
            limit: 0,
        },
        Op::SetUserRating {
            item_id: item_id(),
            rating: 0,
        },
        Op::SetUserRating {
            item_id: item_id(),
            rating: 4,
        },
        Op::WatchHistory {
            library_id: String::new(),
            page: page.clone(),
        },
        Op::RemoveFromWatchHistory { item_id: item_id() },
        Op::WatchTonight { limit: 0 },
        Op::ShuffleCapability,
        Op::CreateShuffle {
            scope: ShuffleScopeKind::Library,
            scope_id: library_id(),
        },
        Op::GetShuffle {
            shuffle_id: shuffle_id(),
        },
        Op::AdvanceShuffle {
            shuffle_id: shuffle_id(),
            finished_id: "episode-1".into(),
        },
        Op::SkipShuffleItem {
            shuffle_id: shuffle_id(),
            next_id: "episode-1".into(),
        },
        Op::DeleteShuffle {
            shuffle_id: shuffle_id(),
        },
        Op::LibraryCollections {
            scope: ProviderCollectionScope::Library(library_id()),
            start_index: 0,
            limit: 0,
        },
        Op::CollectionItems {
            collection_id: "c1".into(),
            kind: CollectionKind::User,
            sort_by: LibrarySort::LibraryOrder,
            page,
        },
        Op::ItemCollections {
            item_id: item_id(),
            limit: 0,
        },
        Op::ImageCapabilities,
        Op::TasteSeedFavorites,
        Op::TasteSeedItems {
            cursor: "next".into(),
            limit: 20,
        },
        Op::SubmitTasteSeed {
            item_ids: vec!["movie-1".into()],
        },
    ];
    for on in [true, false] {
        cases.extend([
            Op::SetWatched {
                item_id: item_id(),
                watched: on,
            },
            Op::SetFavorite {
                item_id: item_id(),
                favorite: on,
            },
            Op::SetWatchlist {
                item_id: item_id(),
                in_watchlist: on,
            },
            Op::SetNotInterested {
                item_id: item_id(),
                not_interested: on,
            },
            Op::SetMediaRequestFollow {
                title,
                following: on,
            },
            Op::SetWatchlistTitle { title, listed: on },
        ]);
    }
    for kind in BrowseKind::ALL {
        cases.extend([
            Op::MediaRequestBrowseCategories(*kind),
            Op::MediaRequestBrowse {
                kind: *kind,
                id: "a24".into(),
                media_type: RequestMediaType::Movie,
                sort: BrowseSort::default(),
                page: 2,
            },
        ]);
    }
    for operation in cases {
        let request = request(&operation);
        check(&operations, request.method, &request.relative_endpoint);
    }
}

#[test]
fn adapter_routes_match_the_contract() {
    let operations = operations();
    let context = ProviderRouteContext {
        item_id: "item/1",
        file_id: "file/1",
        profile_id: "profile/1",
        session_id: "session/1",
        ..ProviderRouteContext::default()
    };
    let mut checked = 0;
    for (route, method) in [
        (ProviderRoute::Profiles, HttpMethod::Get),
        (ProviderRoute::VerifyProfilePin, HttpMethod::Post),
        (ProviderRoute::AuthSessions, HttpMethod::Get),
        (ProviderRoute::RevokeAuthSession, HttpMethod::Delete),
        (ProviderRoute::CallerLogout, HttpMethod::Post),
        (ProviderRoute::MediaSegments, HttpMethod::Get),
        (ProviderRoute::ServerIdentity, HttpMethod::Get),
        (ProviderRoute::ServerBranding, HttpMethod::Get),
    ] {
        let endpoint = SiloProviderAdapter::new()
            .endpoint_for(route, context)
            .unwrap_or_else(|| panic!("no {route:?} route"));
        check(&operations, method, &endpoint);
        checked += 1;
    }
    assert_eq!(checked, 8);
}
