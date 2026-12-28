//! Checks every route the catalog and the adapter build against the pinned OpenAPI manifest: the
//! method, the path and each query parameter. Silo answers 422 to a parameter a route does not
//! declare.

mod common;

use std::collections::HashSet;

use bloom_models::HttpMethod;
use bloom_models::collection::CollectionKind;
use bloom_models::provider::{HomeSurface, ProviderAdapter, ProviderRoute, ProviderRouteContext};
use bloom_models::requests::{BrowseKind, DiscoveryItem, RequestBackend, RequestMediaType};
use bloom_models::shuffle::ShuffleScopeKind;
use bloom_models::subtitle_appearance::SubtitleAppearance;
use bloom_silo::SiloProviderAdapter;
use common::{Op, Query, request};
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
    let item = Query {
        item_id: "item/1".into(),
        ..Query::default()
    };
    let library = Query {
        parent_id: "library-1".into(),
        ..Query::default()
    };
    let on = Query {
        state_value: true,
        ..item.clone()
    };
    let title = Query {
        request_media_type: Some(RequestMediaType::Tv),
        tmdb_id: 1399,
        ..Query::default()
    };
    let shuffle = Query {
        shuffle_id: "shuffle-1".into(),
        shuffle_content_id: "episode-1".into(),
        ..Query::default()
    };
    let paged = Query {
        limit: 20,
        cursor: "next".into(),
        ..Query::default()
    };
    let cases = [
        (Op::Views, Query::default()),
        (
            Op::Views,
            Query {
                parent_id: "home".into(),
                ..Query::default()
            },
        ),
        (Op::Views, library.clone()),
        (Op::Items, paged.clone()),
        (
            Op::Items,
            Query {
                genres: vec!["Drama".into()],
                ..library.clone()
            },
        ),
        (
            Op::Items,
            Query {
                item_id: "section-1".into(),
                ..library.clone()
            },
        ),
        (
            Op::Items,
            Query {
                series_id: "series-1".into(),
                ..Query::default()
            },
        ),
        (
            Op::Items,
            Query {
                series_id: "series-1".into(),
                parent_id: "2".into(),
                ..Query::default()
            },
        ),
        (
            Op::Items,
            Query {
                series_id: "series-1".into(),
                parent_id: "2".into(),
                include_item_types: vec!["Episode".into()],
                ..Query::default()
            },
        ),
        (Op::FilterOptions, library.clone()),
        (
            Op::FilterOptions,
            Query {
                filter_facet: "genre".into(),
                search_term: "dra".into(),
                ..library.clone()
            },
        ),
        (Op::NextUp, Query::default()),
        (Op::LatestMedia, library.clone()),
        (Op::Item, item.clone()),
        (Op::Chapters, item.clone()),
        (
            Op::SimilarItems,
            Query {
                limit: 12,
                ..item.clone()
            },
        ),
        (Op::SetWatched, on.clone()),
        (Op::SetWatched, item.clone()),
        (Op::SetFavorite, on.clone()),
        (Op::SetFavorite, item.clone()),
        (
            Op::Search,
            Query {
                search_term: "heat".into(),
                limit: 20,
                ..library.clone()
            },
        ),
        (Op::Versions, item.clone()),
        (Op::ThemeSongs, item.clone()),
        (Op::ThemeSongsCapability, Query::default()),
        (
            Op::ThemeSongPlayback,
            Query {
                theme_id: "theme-1".into(),
                ..item.clone()
            },
        ),
        (Op::PosterBadgeSettings, Query::default()),
        (Op::PosterBadgeDefaults, Query::default()),
        (
            Op::HomeSections,
            Query {
                limit: 10,
                ..Query::default()
            },
        ),
        (Op::HomeCapabilities, Query::default()),
        (Op::Watchlist, paged.clone()),
        (Op::SetWatchlist, on.clone()),
        (Op::SetWatchlist, item.clone()),
        (Op::NotInterestedCapability, Query::default()),
        (Op::SetNotInterested, on.clone()),
        (Op::SetNotInterested, item.clone()),
        (
            Op::UpcomingAirings,
            Query {
                calendar_start: Some(date(2026, 11, 1)),
                calendar_filter: "following".into(),
                time_zone_id: "Europe/Berlin".into(),
                ..Query::default()
            },
        ),
        (Op::MediaRequestStatus, Query::default()),
        (
            Op::MediaRequestSearch,
            Query {
                search_term: "heat".into(),
                page: 2,
                ..Query::default()
            },
        ),
        (Op::MediaRequestDetail, title.clone()),
        (
            Op::CreateMediaRequest,
            Query {
                request_media: Some(DiscoveryItem {
                    name: "Show".into(),
                    ..DiscoveryItem::new(RequestBackend::Silo, RequestMediaType::Tv, 1399)
                }),
                ..title.clone()
            },
        ),
        (Op::MediaRequestDiscover, Query::default()),
        (
            Op::MediaRequestDiscoverSection,
            Query {
                section_key: "trending_series".into(),
                page: 3,
                ..Query::default()
            },
        ),
        (
            Op::MediaRequestDiscoverSection,
            Query {
                section_key: "r_k3x9".into(),
                page: 3,
                ..Query::default()
            },
        ),
        (Op::MediaRequestList, paged.clone()),
        (Op::CancelMediaRequest, item.clone()),
        (Op::SetMediaRequestFollow, title.clone()),
        (
            Op::SetMediaRequestFollow,
            Query {
                state_value: true,
                ..title.clone()
            },
        ),
        (Op::SetWatchlistTitle, title.clone()),
        (
            Op::SetWatchlistTitle,
            Query {
                state_value: true,
                ..title
            },
        ),
        (Op::Person, item.clone()),
        (
            Op::PersonItems,
            Query {
                item_id: "7".into(),
                ..paged.clone()
            },
        ),
        (
            Op::PersonSearch,
            Query {
                search_term: "al pacino".into(),
                limit: 20,
                ..Query::default()
            },
        ),
        (
            Op::LibrarySections,
            Query {
                limit: 20,
                ..library.clone()
            },
        ),
        (
            Op::LibrarySectionItems,
            Query {
                item_id: "section-1".into(),
                ..library.clone()
            },
        ),
        (Op::CatalogSearchCapabilities, Query::default()),
        (
            Op::LibraryLetters,
            Query {
                sort_by: bloom_models::library::LibrarySort::Title,
                ..library.clone()
            },
        ),
        (
            Op::SetHomeDismissal,
            Query {
                home_surface: Some(HomeSurface::ContinueWatching),
                progress_updated_at: "2026-10-30T20:15:00.000Z".into(),
                ..on
            },
        ),
        (
            Op::SetHomeDismissal,
            Query {
                home_surface: Some(HomeSurface::NextUp),
                ..item.clone()
            },
        ),
        (Op::SubtitleAppearance, Query::default()),
        (Op::SetSubtitleAppearance, Query::default()),
        (
            Op::SetSubtitleAppearance,
            Query {
                state_value: true,
                subtitle_appearance: Some(SubtitleAppearance::default()),
                ..Query::default()
            },
        ),
        (Op::BecauseWatched, item.clone()),
        (Op::SetUserRating, item.clone()),
        (
            Op::SetUserRating,
            Query {
                rating_value: 4,
                ..item.clone()
            },
        ),
        (Op::WatchHistory, paged.clone()),
        (Op::RemoveFromWatchHistory, item.clone()),
        (Op::WatchTonight, Query::default()),
        (Op::ShuffleCapability, Query::default()),
        (
            Op::CreateShuffle,
            Query {
                shuffle_scope: Some(ShuffleScopeKind::Library),
                ..library.clone()
            },
        ),
        (Op::GetShuffle, shuffle.clone()),
        (Op::AdvanceShuffle, shuffle.clone()),
        (Op::SkipShuffleItem, shuffle.clone()),
        (Op::DeleteShuffle, shuffle),
        (Op::LibraryCollections, library),
        (
            Op::CollectionItems,
            Query {
                collection_kind: Some(CollectionKind::User),
                item_id: "c1".into(),
                ..paged.clone()
            },
        ),
        (Op::ItemCollections, item),
        (Op::ImageCapabilities, Query::default()),
        (Op::TasteSeedFavorites, Query::default()),
        (Op::TasteSeedItems, paged),
        (
            Op::SubmitTasteSeed,
            Query {
                item_ids: vec!["movie-1".into()],
                ..Query::default()
            },
        ),
    ];
    for (operation, query) in cases {
        let request = request(operation, &query);
        check(&operations, request.method, &request.relative_endpoint);
    }

    for kind in BrowseKind::ALL {
        let query = Query {
            browse_kind: Some(*kind),
            browse_id: "a24".into(),
            request_media_type: Some(RequestMediaType::Movie),
            page: 2,
            ..Query::default()
        };
        for operation in [Op::MediaRequestBrowseCategories, Op::MediaRequestBrowse] {
            let request = request(operation, &query);
            check(&operations, request.method, &request.relative_endpoint);
        }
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
