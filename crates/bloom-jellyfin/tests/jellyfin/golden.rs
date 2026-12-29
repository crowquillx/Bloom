//! Replays answers recorded from the C++ provider (Qt 6.12) through this crate.
//!
//! Each line of `tests/golden/*.jsonl` is one call with the C++ result under `expect`. Set
//! `BLOOM_JELLYFIN_GOLDEN_DIR` to replay another recording.

use std::path::PathBuf;

use bloom_jellyfin::{
    JellyfinAdapter, JellyfinArtwork, JellyfinAuthenticator, JellyfinCatalog, JellyfinPlayback,
    JellyfinRequestFactory,
};
use bloom_models::artwork::ArtworkRef;
use bloom_models::collection::CollectionKind;
use bloom_models::http::Headers;
use bloom_models::library::{LibrarySort, SortOrder};
use bloom_models::media::MediaRef;
use bloom_models::playback::{PlaybackDescriptor, PlaybackMethod, PlaybackTrack};
use bloom_models::provider::*;
use bloom_models::requests::{
    BrowseKind, BrowseSort, DiscoveryItem, RequestBackend, RequestMediaType, RequestTitle,
};
use bloom_models::secret::Secret;
use bloom_models::segments::MediaSegment;
use bloom_models::shuffle::ShuffleScopeKind;
use bloom_models::streams::MediaSource;
use bloom_models::subtitle_appearance::SubtitleAppearance;
use bloom_models::subtitle_search::SubtitleSearchResult;
use serde::Serialize;
use serde_json::{Map, Value, json};
use url::Url;

const CONNECTION: &str = "conn";

#[test]
fn catalog_requests_match() {
    replay("requests");
}

#[test]
fn catalog_responses_match() {
    replay("responses");
}

#[test]
fn mapping_matches() {
    replay("mapping");
}

#[test]
fn playback_matches() {
    replay("playback");
}

#[test]
fn sign_in_and_transport_match() {
    replay("sign_in");
}

fn replay(name: &str) {
    let dir = std::env::var_os("BLOOM_JELLYFIN_GOLDEN_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/golden"));
    let recording = std::fs::read_to_string(dir.join(format!("{name}.jsonl"))).unwrap();
    let mut failures = Vec::new();
    let mut count = 0;
    for (line, text) in recording.lines().enumerate() {
        let mut case: Value = serde_json::from_str(text).unwrap();
        let recorded = case["expect"].take();
        if case["op"].is_string() && operation(&case).is_none() {
            // The C++ refused at run time what the types here cannot say.
            assert!(recorded["unsupported"].is_string(), "{case}");
            continue;
        }
        let expect = expected(&case["fn"], recorded);
        let mut found = Vec::new();
        compare(&run(&case), &expect, "", &mut found);
        if !found.is_empty() {
            failures.push(format!(
                "{}:{} {}\n    {}",
                name,
                line + 1,
                case["fn"],
                found.join("\n    ")
            ));
        }
        count += 1;
    }
    assert!(count > 0);
    let shown = failures
        .iter()
        .take(25)
        .cloned()
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        failures.is_empty(),
        "{} of {count} differ:\n{shown}",
        failures.len()
    );
}

/// The C++ answer without its known, intended differences.
fn expected(function: &Value, mut expect: Value) -> Value {
    match function.as_str().unwrap() {
        // Without an ID nothing can be opened or drawn, so the item is dropped.
        "item" if expect["itemId"] == "" => Value::Null,
        "person" if expect == json!({}) => Value::Null,
        "sessions" => in_milliseconds(expect, &["lastActivityDate", "lastPlaybackCheckIn"]),
        "subtitle_results" => in_milliseconds(expect, &["uploadedAt"]),
        "catalog_parse" => {
            // Nothing reads it.
            if holds_recommendations(&expect) {
                for row in expect["raw_items"].as_array_mut().unwrap() {
                    row.as_object_mut().unwrap().remove("categoryId");
                }
            }
            // The parser's own words follow the message.
            if let Some(error) = expect["error"].as_str().map(without_detail) {
                expect["error"] = error.into();
            }
            expect
        }
        _ => expect,
    }
}

/// Movie recommendations, whose rows the C++ answered as items.
fn holds_recommendations(expect: &Value) -> bool {
    let rows = expect["raw_items"].as_array();
    rows.is_some_and(|rows| {
        rows.iter()
            .any(|row| row.get("recommendationType").is_some())
    })
}

/// Rust times keep more digits than Qt's milliseconds.
fn in_milliseconds(mut list: Value, keys: &[&str]) -> Value {
    for item in list.as_array_mut().into_iter().flatten() {
        for key in keys {
            let time = item[key]
                .as_str()
                .and_then(|time| time.parse::<jiff::Timestamp>().ok());
            item[key] = time
                .map(|time| time.as_millisecond().into())
                .unwrap_or_default();
        }
    }
    list
}

fn without_detail(error: &str) -> String {
    match error.split_once(" response: ") {
        Some((message, _)) => format!("{message} response"),
        None => error.to_owned(),
    }
}

/// Values the C++ maps repeat (or keep for QML) and the Rust models hold once.
const REPEATED: &[&str] = &["cacheKey", "connectionId", "itemId", "media"];

/// Addresses that carry the token. Rust keeps them out of JSON; they are compared on their own.
const SECRET: &[&str] = &["directStreamUrl", "transcodingUrl"];

/// Every Rust value must equal the C++ one. A C++ map also spells out empty values, which Rust
/// leaves out; any other key that only C++ has is a difference.
fn compare(rust: &Value, cpp: &Value, path: &str, found: &mut Vec<String>) {
    match (rust, cpp) {
        (Value::Object(rust), Value::Object(cpp)) => {
            for (key, value) in rust {
                let path = format!("{path}.{key}");
                match cpp.get(key) {
                    Some(expected) => compare(value, expected, &path, found),
                    None if is_empty(value) => {}
                    None => found.push(format!("{path}: only in Rust: {value}")),
                }
            }
            for (key, value) in cpp {
                if !rust.contains_key(key)
                    && !is_empty(value)
                    && !REPEATED.contains(&key.as_str())
                    && !SECRET.contains(&key.as_str())
                {
                    found.push(format!("{path}.{key}: only in C++: {value}"));
                }
            }
        }
        (Value::Array(rust), Value::Array(cpp)) if rust.len() == cpp.len() => {
            for (index, (rust, cpp)) in rust.iter().zip(cpp).enumerate() {
                compare(rust, cpp, &format!("{path}[{index}]"), found);
            }
        }
        (Value::Number(a), Value::Number(b)) if a.as_f64() == b.as_f64() => {}
        _ if rust == cpp => {}
        _ => found.push(format!("{path}: {rust} instead of {cpp}")),
    }
}

fn is_empty(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::Bool(flag) => !flag,
        Value::Number(number) => matches!(number.as_f64(), Some(n) if n == 0.0 || n == -1.0),
        Value::String(text) => text.is_empty(),
        Value::Array(list) => list.iter().all(is_empty),
        Value::Object(map) => map.values().all(is_empty),
    }
}

fn run(case: &Value) -> Value {
    let adapter = JellyfinAdapter;
    let text = |key: &str| text(case, key);
    let body = text("body");
    let body = body.as_bytes();
    let wire = &case["wire"];
    let list = wire.as_array().map(Vec::as_slice).unwrap_or_default();
    match case["fn"].as_str().unwrap() {
        "catalog_request" => catalog_request(case),
        "catalog_parse" => catalog_parse(case),
        "item" => adapter
            .map_media_item(wire, CONNECTION)
            .map(encode)
            .unwrap_or_default(),
        "person" => adapter
            .map_person(wire, CONNECTION)
            .map(encode)
            .unwrap_or_default(),
        "collections" => encode(adapter.map_collections(list, CONNECTION)),
        "airings" => encode(adapter.map_airings(list, CONNECTION)),
        "extras" => encode(adapter.map_extras(list, CONNECTION, "parent")),
        "chapters" => encode(adapter.map_chapters_from_item(wire, CONNECTION, "item")),
        "sessions" => in_milliseconds(
            encode(adapter.map_remote_sessions(list, CONNECTION)),
            &["lastActivityDate", "lastPlaybackCheckIn"],
        ),
        "ancestors" => adapter
            .map_library_id_from_ancestors(list)
            .unwrap_or_default()
            .into(),
        "filters" => encode(adapter.map_filter_options(wire)),
        "named" => encode(adapter.map_named_items(wire)),
        "segments" => segments(adapter.map_media_segments("item", wire).unwrap()),
        "intro" => segments(adapter.map_intro_skipper_segments("item", wire)),
        "trickplay" => encode(adapter.map_trickplay_info(wire)),
        "playback_info" => {
            let info = adapter.map_playback_info(wire);
            let urls = info
                .media_sources
                .iter()
                .map(|s| json!([s.direct_stream_url, s.transcoding_url]));
            json!({
                "playSessionId": info.play_session_id,
                "urls": urls.collect::<Vec<_>>(),
                "mediaSources": info.media_sources,
            })
        }
        "items_response" => match adapter.parse_items_response(body) {
            Some(parsed) => json!({"items": parsed.items, "total": parsed.total_record_count}),
            None => Value::Null,
        },
        "artwork" => artwork(&case["artwork"]),
        "descriptor" => descriptor(case),
        "tile_url" => {
            let (width, tile) = (number(case, "width"), number(case, "tile"));
            JellyfinPlayback
                .create_trickplay_tile_url(&context(case), &text("item_id"), width, tile)
                .map(String::from)
                .unwrap_or_default()
                .into()
        }
        "info_request" => {
            let media = MediaRef::new(CONNECTION, text("item_id"));
            match JellyfinPlayback.create_playback_info_request(&context(case), &media, None) {
                Some(request) => {
                    assert!(!request.replay_safe);
                    json!({"endpoint": request.endpoint, "method": request.method, "body": request.body})
                }
                None => Value::Null,
            }
        }
        "report" => report(&case["report"]),
        "subtitle_search" => playback_request(JellyfinPlayback.create_subtitle_search_request(
            &context(&Value::Null),
            &target(case),
            &text("language"),
        )),
        "subtitle_download" => {
            let result = SubtitleSearchResult {
                id: text("result_id"),
                ..Default::default()
            };
            let context = context(&Value::Null);
            playback_request(JellyfinPlayback.create_subtitle_download_request(
                &context,
                &target(case),
                &result,
            ))
        }
        "subtitle_results" => match JellyfinPlayback.parse_subtitle_search_response(body) {
            Ok(found) => in_milliseconds(encode(found.results), &["uploadedAt"]),
            Err(error) => json!({"error": error.0}),
        },
        "http_request" => http_request(case),
        "redact" => JellyfinRequestFactory
            .redacted_url(&Url::parse(&text("url")).unwrap())
            .into(),
        name => sign_in(name, case, body),
    }
}

fn sign_in(name: &str, case: &Value, body: &[u8]) -> Value {
    let authenticator = JellyfinAuthenticator;
    let code = Secret::new(text(case, "code"));
    let request = |request: Option<ProviderAuthenticationRequest>| match request {
        Some(request) => json!({
            "endpoint": request.endpoint,
            "body": serde_json::from_slice::<Value>(&request.body).unwrap_or(json!({})),
            "get": request.method == bloom_models::http::HttpMethod::Get,
        }),
        None => Value::Null,
    };
    let result = |result: Option<ProviderAuthenticationResult>| {
        let result = result.unwrap_or_default();
        json!({
            "access_token": result.access_token.expose(),
            "account_id": result.account_id,
            "username": result.username,
            "is_administrator": result.is_administrator,
            "can_manage_subtitles": result.can_manage_subtitles,
            "playback_defaults": result.playback_defaults,
        })
    };
    match name {
        "login_request" => {
            let (username, password) = (text(case, "username"), text(case, "password"));
            request(Some(
                authenticator.create_login_request(&username, &password, ""),
            ))
        }
        "login" => result(authenticator.parse_login_response(body)),
        "validation" => result(authenticator.parse_session_validation_response(body)),
        "qc_enabled" => match authenticator.parse_device_authorization_capability(body) {
            Some(capability) => {
                json!({"available": capability.available, "cancel": capability.cancel})
            }
            None => Value::Null,
        },
        "qc_start" => match authenticator.parse_device_authorization_response(body) {
            Some(started) => json!({
                "device_code": started.device_code.expose(),
                "user_code": started.user_code,
                "expires": started.expires_in_seconds,
                "interval": started.interval_seconds,
                "uri": started.verification_uri,
            }),
            None => Value::Null,
        },
        "qc_poll" => request(authenticator.create_device_authorization_poll_request(&code)),
        "qc_exchange" => request(authenticator.create_device_authorization_exchange_request(&code)),
        "qc_status" => match authenticator
            .parse_device_authorization_poll_response(body)
            .status
        {
            ProviderDeviceAuthorizationStatus::Invalid => 0.into(),
            ProviderDeviceAuthorizationStatus::Pending => 1.into(),
            // The C++ enum: Invalid, Pending, Approved, Authorized, Denied, Expired, ...
            ProviderDeviceAuthorizationStatus::Authorized => 3.into(),
            ProviderDeviceAuthorizationStatus::Expired => 5.into(),
            other => panic!("Quick Connect never answers {other:?}"),
        },
        "identity" => match JellyfinAdapter.map_server_identity(&case["wire"]) {
            Some(identity) => json!({"id": identity.server_id, "name": identity.server_name}),
            None => Value::Null,
        },
        other => panic!("no replay for {other}"),
    }
}

fn catalog_request(case: &Value) -> Value {
    match JellyfinCatalog.create_request(operation(case).unwrap(), &catalog_context(case)) {
        Ok(request) => json!({
            "method": request.method,
            "idempotent": request.retry_safety == ProviderCatalogRetrySafety::Idempotent,
            "endpoint": request.relative_endpoint,
            "body": String::from_utf8(request.body).unwrap(),
            "headers": object(&request.extra_headers),
        }),
        Err(UnsupportedOperation(reason)) => json!({"unsupported": reason}),
    }
}

fn catalog_parse(case: &Value) -> Value {
    let mut headers = Headers::new();
    for (name, value) in case["headers"].as_object().unwrap() {
        headers.insert(name, value.as_str().unwrap());
    }
    let response = match JellyfinCatalog.parse_response(
        operation(case).unwrap(),
        text(case, "body").as_bytes(),
        &headers,
    ) {
        Ok(response) => response,
        Err(CatalogParseError(error)) => return json!({"error": without_detail(&error)}),
    };
    // The C++ answered these as items.
    let raw_items = match &response.metadata {
        CatalogMetadata::MovieRecommendations(rows) => rows
            .iter()
            .map(|row| {
                json!({
                    "recommendationType": row.recommendation_type,
                    "baselineItemName": row.baseline_item_name,
                    "items": row.items,
                })
            })
            .collect(),
        CatalogMetadata::LibraryMembership(ids) => {
            ids.iter().map(|id| json!({"itemId": id})).collect()
        }
        _ => response.raw_items,
    };
    let listed = matches!(
        response.metadata,
        CatalogMetadata::MovieRecommendations(_) | CatalogMetadata::LibraryMembership(_)
    );
    json!({
        "total": if listed { raw_items.len() as i32 } else { response.total },
        "raw_items": raw_items,
        "raw_item": response.raw_item,
        "has_more": response.has_more,
        "snapshot": {"etag": response.snapshot.etag, "lastModified": response.snapshot.last_modified},
        "metadata": match response.metadata {
            CatalogMetadata::None
            | CatalogMetadata::MovieRecommendations(_)
            | CatalogMetadata::LibraryMembership(_) => json!({}),
            // The C++ did not report whose songs they are.
            CatalogMetadata::ThemeSongs { .. } => json!({}),
            CatalogMetadata::Letters(letters) => encode(letters),
            CatalogMetadata::UpcomingAirings { filterable, paged } => {
                json!({"filterable": filterable, "paged": paged})
            }
            CatalogMetadata::ServerInfo { version, product_name } => {
                json!({"version": version, "productName": product_name})
            }
            other => panic!("Jellyfin never answers {other:?}"),
        },
        "filters": response.filters.map(encode).unwrap_or(json!({})),
    })
}

fn catalog_context(case: &Value) -> ProviderCatalogContext {
    let query = &case["query"];
    // The C++ left the validators off a list unless told otherwise.
    let validated = case["op"] != "Items" || query["use_cache_validation"] == true;
    let validator = |key| {
        if validated {
            text(query, key)
        } else {
            String::new()
        }
    };
    ProviderCatalogContext {
        user_id: text(query, "user_id"),
        etag: validator("etag"),
        last_modified: validator("last_modified"),
    }
}

/// The recorded operation with those of the recorded query's fields that it reads. The C++ gave
/// every operation the same bag of fields, and the recording fills them at random. `None` for what
/// an operation cannot say here.
fn operation(case: &Value) -> Option<ProviderCatalogOperation> {
    use ProviderCatalogOperation as Op;
    let query = &case["query"];
    let list = |key: &str| -> Vec<String> {
        query[key]
            .as_array()
            .into_iter()
            .flatten()
            .map(|v| v.as_str().unwrap().into())
            .collect()
    };
    let date = |key: &str| query[key].as_str().map(|date| date.parse().unwrap());
    let tri = |key: &str| match query[key].as_str() {
        Some("yes") => ProviderCatalogTriState::Yes,
        Some("no") => ProviderCatalogTriState::No,
        _ => ProviderCatalogTriState::Any,
    };
    let flag = |key: &str| query[key].as_bool().unwrap_or_default();
    let text = |key: &str| text(query, key);
    let number = |key: &str| query[key].as_i64().unwrap_or_default() as i32;
    let sort_by = || LibrarySort::from_name(&text("sort_by")).unwrap();
    let item_id = || text("item_id");
    let library_id = || text("parent_id");
    let (start_index, limit) = (number("start_index"), number("limit"));
    let page = || CatalogPage {
        start_index,
        cursor: text("cursor"),
        limit,
    };
    // A series or a library, alone or as the only one of a list.
    let one_of = |one: &str, several: &str| match (text(one), list(several)) {
        (id, _) if !id.is_empty() => Some(id),
        (_, ids) if ids.len() < 2 => Some(ids.into_iter().next().unwrap_or_default()),
        _ => None,
    };
    let library_query = || {
        Box::new(LibraryQuery {
            library_id: library_id(),
            start_index,
            limit,
            search_term: text("search_term"),
            genres: list("genres"),
            tags: list("tags"),
            studios: list("studios"),
            min_premiere_date: date("min_premiere_date"),
            max_premiere_date: date("max_premiere_date"),
            min_date_last_saved: date("min_date_last_saved"),
            min_community_rating: query["min_community_rating"].as_f64().unwrap_or_default(),
            years: query["years"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|v| v.as_i64().unwrap() as i32)
                .collect(),
            series_status: SeriesStatusFilter::from_name(&text("series_status")),
            resolution: ResolutionFilter::from_name(&text("resolution")),
            watched: match tri("watched") {
                ProviderCatalogTriState::Any if flag("unwatched_only") => {
                    ProviderCatalogTriState::No
                }
                watched => watched,
            },
            favorite: tri("favorite"),
            sort_by: sort_by(),
            sort_order: SortOrder::from_name(&text("sort_order")).unwrap(),
            include_item_types: list("include_item_types"),
            recursive: flag("recursive"),
            fields: list("fields"),
            include_heavy_fields: query["include_heavy_fields"].as_bool().unwrap_or(true),
            ..LibraryQuery::default()
        })
    };
    let title = RequestTitle {
        media_type: RequestMediaType::Movie,
        tmdb_id: 1,
    };
    Some(match self::text(case, "op").as_str() {
        "Views" => Op::Views,
        "Items" => Op::Items(library_query()),
        "FilterOptions" => Op::FilterOptions {
            library_id: library_id(),
            item_types: list("include_item_types"),
            recursive: flag("recursive"),
            facet: match text("filter_facet").trim().to_lowercase().as_str() {
                "" | "filters" => FilterFacet::All,
                "genres" => FilterFacet::Genres,
                "studios" => FilterFacet::Studios,
                _ => return None,
            },
        },
        "NextUp" => Op::NextUp {
            rewatching: flag("next_up_rewatching"),
            cutoff: date("next_up_cutoff"),
        },
        "ResumeItems" => Op::ResumeItems { limit },
        "LatestMedia" => Op::LatestMedia {
            library_id: library_id(),
        },
        "HomeBackdrops" => Op::HomeBackdrops(if limit > 0 {
            BackdropPage::Random { limit }
        } else {
            BackdropPage::From { start_index }
        }),
        "ScreensaverItems" => Op::ScreensaverItems { limit },
        "Item" => Op::Item {
            item_id: item_id(),
            fields: list("fields"),
        },
        "Chapters" => Op::Chapters { item_id: item_id() },
        "ResolveLibrary" => Op::ResolveLibrary { item_id: item_id() },
        "SimilarItems" => Op::SimilarItems {
            item_id: item_id(),
            limit,
        },
        "NextUnplayedEpisode" => Op::NextUnplayedEpisode {
            series_id: match text("series_id") {
                id if id.is_empty() => library_id(),
                id => id,
            },
        },
        "SetWatched" => Op::SetWatched {
            item_id: item_id(),
            watched: flag("state_value"),
        },
        "SetFavorite" => Op::SetFavorite {
            item_id: item_id(),
            favorite: flag("state_value"),
        },
        "Search" => Op::Search {
            term: text("search_term"),
            library_id: library_id(),
            limit,
        },
        "RandomItems" => Op::RandomItems { limit },
        "HeroItems" => Op::HeroItems {
            library_id: one_of("parent_id", "parent_ids")?,
            limit,
            unwatched_only: flag("unwatched_only"),
        },
        "HeroOverviews" => Op::HeroOverviews {
            series_id: one_of("series_id", "series_ids")?,
        },
        "Versions" => Op::Versions { item_id: item_id() },
        "ThemeSongs" => Op::ThemeSongs { item_id: item_id() },
        "ThemeSongsCapability" => Op::ThemeSongsCapability,
        "ThemeSongPlayback" => Op::ThemeSongPlayback {
            owner_id: item_id(),
            theme_id: "theme".into(),
        },
        "PosterBadgeSettings" => Op::PosterBadgeSettings,
        "PosterBadgeDefaults" => Op::PosterBadgeDefaults,
        "HomeSections" => Op::HomeSections { card_limit: None },
        "HomeCapabilities" => Op::HomeCapabilities,
        "Watchlist" => Op::Watchlist {
            cursor: String::new(),
            limit,
        },
        "SetWatchlist" => Op::SetWatchlist {
            item_id: item_id(),
            in_watchlist: flag("state_value"),
        },
        "NotInterestedCapability" => Op::NotInterestedCapability,
        "SetNotInterested" => Op::SetNotInterested {
            item_id: item_id(),
            not_interested: flag("state_value"),
        },
        "UpcomingAirings" => Op::UpcomingAirings {
            start: jiff::civil::date(2026, 11, 1),
            time_zone_id: String::new(),
            filter: String::new(),
            start_index,
            limit,
        },
        "MediaRequestStatus" => Op::MediaRequestStatus,
        "MediaRequestSearch" => Op::MediaRequestSearch {
            term: text("search_term"),
            page: 1,
        },
        "MediaRequestDetail" => Op::MediaRequestDetail(title),
        "CreateMediaRequest" => Op::CreateMediaRequest {
            title: Box::new(DiscoveryItem::new(
                RequestBackend::Silo,
                title.media_type,
                title.tmdb_id,
            )),
            seasons: Vec::new(),
        },
        "MediaRequestDiscover" => Op::MediaRequestDiscover,
        "MediaRequestDiscoverSection" => Op::MediaRequestDiscoverSection {
            key: "row".into(),
            page: 1,
        },
        "MediaRequestList" => Op::MediaRequestList {
            cursor: String::new(),
            limit,
        },
        "CancelMediaRequest" => Op::CancelMediaRequest {
            request_id: item_id(),
        },
        "SetMediaRequestFollow" => Op::SetMediaRequestFollow {
            title,
            following: flag("state_value"),
        },
        "SetWatchlistTitle" => Op::SetWatchlistTitle {
            title,
            listed: flag("state_value"),
        },
        "MediaRequestBrowseCategories" => Op::MediaRequestBrowseCategories(BrowseKind::Genre),
        "MediaRequestBrowse" => Op::MediaRequestBrowse {
            kind: BrowseKind::Genre,
            id: "drama".into(),
            media_type: title.media_type,
            sort: BrowseSort::default(),
            page: 1,
        },
        "SpecialFeatures" => Op::SpecialFeatures { item_id: item_id() },
        "LocalTrailers" => Op::LocalTrailers { item_id: item_id() },
        "Person" => Op::Person {
            person_id: item_id(),
        },
        "PersonItems" => Op::PersonItems {
            person_id: item_id(),
            page: page(),
        },
        "PersonSearch" => Op::PersonSearch {
            term: text("search_term"),
            limit,
        },
        "LibrarySections" => Op::LibrarySections {
            library_id: library_id(),
            card_limit: None,
        },
        "LibrarySectionItems" => Op::LibrarySectionItems {
            library_id: library_id(),
            section_id: item_id(),
        },
        "CatalogSearchCapabilities" => Op::CatalogSearchCapabilities,
        "LibraryLetters" => Op::LibraryLetters(library_query()),
        "LibraryLetterCount" => Op::LibraryLetterCount(library_query()),
        "MovieRecommendations" => Op::MovieRecommendations {
            library_id: library_id(),
            rows: limit,
            cards_per_row: number("recommendation_item_limit"),
        },
        "LibraryMembership" => Op::LibraryMembership {
            library_id: library_id(),
            item_ids: list("item_ids"),
        },
        "ServerInfo" => Op::ServerInfo,
        "SetHomeDismissal" => Op::SetHomeDismissal {
            item_id: item_id(),
            card: HomeCard::NextUp {
                series_id: text("series_id"),
            },
            dismissed: flag("state_value"),
        },
        "ClearResumePosition" => Op::ClearResumePosition { item_id: item_id() },
        "SubtitleAppearance" => Op::SubtitleAppearance,
        "SetSubtitleAppearance" => Op::SetSubtitleAppearance {
            appearance: SubtitleAppearance::default(),
            document: String::new(),
        },
        "BecauseWatched" => Op::BecauseWatched {
            item_id: item_id(),
            limit,
        },
        "SetUserRating" => Op::SetUserRating {
            item_id: item_id(),
            rating: number("rating_value"),
        },
        "WatchHistory" => Op::WatchHistory {
            library_id: library_id(),
            page: page(),
        },
        "RemoveFromWatchHistory" => Op::RemoveFromWatchHistory { item_id: item_id() },
        "WatchTonight" => Op::WatchTonight { limit },
        "ShuffleCapability" => Op::ShuffleCapability,
        "CreateShuffle" => Op::CreateShuffle {
            scope: ShuffleScopeKind::Library,
            scope_id: library_id(),
        },
        "GetShuffle" => Op::GetShuffle {
            shuffle_id: item_id(),
        },
        "AdvanceShuffle" => Op::AdvanceShuffle {
            shuffle_id: item_id(),
            finished_id: "item".into(),
        },
        "SkipShuffleItem" => Op::SkipShuffleItem {
            shuffle_id: item_id(),
            next_id: "item".into(),
        },
        "DeleteShuffle" => Op::DeleteShuffle {
            shuffle_id: item_id(),
        },
        "ShuffleItems" => Op::ShuffleItems {
            scope: match text("shuffle_scope").as_str() {
                "series" => ShuffleScopeKind::Series,
                "season" => ShuffleScopeKind::Season,
                "collection" => ShuffleScopeKind::Collection(
                    CollectionKind::from_name(&text("shuffle_collection_kind")).unwrap(),
                ),
                _ => ShuffleScopeKind::Library,
            },
            scope_id: library_id(),
            limit,
        },
        "LibraryCollections" => Op::LibraryCollections {
            scope: match text("collection_scope").as_str() {
                "scan" => ProviderCollectionScope::LibraryScan(library_id()),
                "ids" => ProviderCollectionScope::Ids(list("item_ids")),
                "server" => ProviderCollectionScope::Server,
                _ => ProviderCollectionScope::Library(library_id()),
            },
            start_index,
            limit,
        },
        "CollectionItems" => Op::CollectionItems {
            collection_id: item_id(),
            kind: CollectionKind::BoxSet,
            sort_by: sort_by(),
            page: page(),
        },
        "ItemCollections" => Op::ItemCollections {
            item_id: item_id(),
            limit,
        },
        "ImageCapabilities" => Op::ImageCapabilities,
        "TasteSeedFavorites" => Op::TasteSeedFavorites,
        "TasteSeedItems" => Op::TasteSeedItems {
            cursor: String::new(),
            limit,
        },
        "SubmitTasteSeed" => Op::SubmitTasteSeed {
            item_ids: list("item_ids"),
        },
        name => panic!("{name}"),
    })
}

fn artwork(wire: &Value) -> Value {
    let artwork: ArtworkRef = serde_json::from_value(wire.clone()).unwrap();
    let provider = JellyfinArtwork::new(|_| {
        Some(ProviderRequestContext {
            base_url: "http://h".into(),
            ..Default::default()
        })
    });
    let request = provider.resolve_artwork(&artwork);
    request
        .map(|request| String::from(request.url).replacen("http://h", "", 1))
        .unwrap_or_default()
        .into()
}

fn descriptor(case: &Value) -> Value {
    let info = JellyfinAdapter.map_playback_info(&json!({"MediaSources": [case["source"]]}));
    let index = |key: &str| {
        case[key]
            .as_i64()
            .and_then(|index| i32::try_from(index).ok())
            .filter(|i| *i >= 0)
    };
    let selection = PlaybackSelection {
        audio_track: index("audio"),
        subtitle_track: index("subtitle"),
        start_position_ms: case["start_ms"].as_i64().unwrap(),
    };
    let created = JellyfinPlayback.create_descriptor(
        &context(case),
        &MediaRef::new(CONNECTION, text(case, "item_id")),
        info.media_sources
            .first()
            .unwrap_or(&MediaSource::default()),
        selection,
        &text(case, "session"),
    );
    created
        .map(|descriptor| with_urls(&descriptor))
        .unwrap_or_default()
}

/// The JSON of a descriptor leaves its addresses out, because they carry the token.
fn with_urls(descriptor: &PlaybackDescriptor) -> Value {
    let mut out = encode(descriptor);
    out.as_object_mut().unwrap().remove("audioOutputPlan");
    out["stream"]["url"] = descriptor.stream.url.as_ref().unwrap().as_str().into();
    out["stream"]["headers"] = object(&descriptor.stream.headers);
    let tracks = |tracks: &[PlaybackTrack]| -> Vec<String> {
        tracks
            .iter()
            .map(|t| t.external_url.clone().map(String::from).unwrap_or_default())
            .collect()
    };
    let lists = [
        ("audioTracks", &descriptor.audio_tracks),
        ("subtitleTracks", &descriptor.subtitle_tracks),
    ];
    for (key, list) in lists {
        for (index, url) in tracks(list).into_iter().enumerate() {
            out[key][index]["externalUrl"] = url.into();
        }
    }
    out
}

fn report(wire: &Value) -> Value {
    let flag = |key: &str, default| wire[key].as_bool().unwrap_or(default);
    let report = PlaybackReport {
        event: match wire["event"].as_str().unwrap() {
            "Start" => PlaybackReportEvent::Start,
            "Progress" => PlaybackReportEvent::Progress,
            "Pause" => PlaybackReportEvent::Pause,
            "Resume" => PlaybackReportEvent::Resume,
            _ => PlaybackReportEvent::Stop,
        },
        media: MediaRef::new(CONNECTION, text(wire, "item_id")),
        position_ms: wire["position_ms"].as_i64().filter(|ms| *ms >= 0),
        media_version_id: text(wire, "media_version_id"),
        audio_track_id: text(wire, "audio_track_id"),
        subtitle_track_id: text(wire, "subtitle_track_id"),
        playback_session_id: text(wire, "playback_session_id"),
        can_seek: flag("can_seek", true),
        is_paused: flag("is_paused", false),
        is_muted: flag("is_muted", false),
        method: match text(wire, "playback_method").trim().to_lowercase().as_str() {
            "directplay" => PlaybackMethod::DirectPlay,
            "directstream" => PlaybackMethod::DirectStream,
            "transcode" => PlaybackMethod::Transcode,
            _ => PlaybackMethod::Unknown,
        },
    };
    let mut sent = JellyfinPlayback.create_report_request(&report).unwrap();
    // The C++ could be told these; Bloom never sets them, so a report no longer carries them.
    for (told, sends) in [
        ("repeat_mode", "RepeatMode"),
        ("playback_order", "PlaybackOrder"),
    ] {
        let body = sent.request.body.as_mut().unwrap();
        if !text(wire, told).is_empty() && body.get(sends).is_some() {
            body[sends] = wire[told].clone();
        }
    }
    json!({
        "method": sent.request.method,
        "endpoint": sent.request.endpoint,
        "body": sent.request.body,
        "defer": sent.defer_session_expiry,
        "replay_safe": sent.request.replay_safe,
    })
}

fn http_request(case: &Value) -> Value {
    let context = ProviderRequestContext {
        base_url: text(case, "base_url"),
        access_token: Secret::new(text(case, "access_token")),
        device_name: text(case, "device_name"),
        device_id: text(case, "device_id"),
        ..Default::default()
    };
    let request = JellyfinRequestFactory
        .create_request(&context, &text(case, "endpoint"))
        .unwrap();
    let headers: Map<_, _> = request
        .headers
        .iter()
        .map(|(name, value)| (name.to_lowercase(), value.into()))
        .collect();
    json!({"url": request.url.as_str(), "headers": headers})
}

fn context(case: &Value) -> PlaybackProviderContext {
    let context = &case["context"];
    PlaybackProviderContext {
        server_url: Url::parse(context["server_url"].as_str().unwrap_or("http://h")).unwrap(),
        access_token: Secret::new(text(context, "access_token")),
        account_id: String::new(),
        profile_id: text(context, "profile_id"),
        profile_token: Secret::default(),
        client_name: String::new(),
        client_version: String::new(),
        device_id: String::new(),
        device_name: String::new(),
        device_platform: String::new(),
        playback_attempt_id: String::new(),
    }
}

fn target(case: &Value) -> SubtitleSearchTarget {
    SubtitleSearchTarget {
        media: MediaRef::new(CONNECTION, text(case, "item_id")),
        ..Default::default()
    }
}

fn playback_request(request: Option<PlaybackRequest>) -> Value {
    match request {
        Some(r) => {
            json!({"method": r.method, "endpoint": r.endpoint, "replay_safe": r.replay_safe})
        }
        None => Value::Null,
    }
}

fn segments(segments: Vec<MediaSegment>) -> Value {
    encode(segments)
}

fn object(headers: &Headers) -> Value {
    Value::Object(
        headers
            .iter()
            .map(|(name, value)| (name.to_owned(), value.into()))
            .collect(),
    )
}

fn encode(value: impl Serialize) -> Value {
    serde_json::to_value(value).unwrap()
}

fn text(value: &Value, key: &str) -> String {
    value[key].as_str().unwrap_or_default().to_owned()
}

fn number(value: &Value, key: &str) -> i32 {
    value[key].as_i64().unwrap() as i32
}
