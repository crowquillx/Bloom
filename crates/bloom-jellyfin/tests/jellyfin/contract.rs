//! Everything sent is current in the pinned Jellyfin 12 OpenAPI document.

use std::collections::{HashMap, HashSet};

use bloom_jellyfin::{JellyfinAuthenticator, JellyfinPlayback, requests};
use bloom_models::media::MediaRef;
use bloom_models::provider::*;
use bloom_models::secret::Secret;
use bloom_models::subtitle_search::SubtitleSearchResult;
use serde_json::Value;

use crate::Endpoint;
use crate::playback::{context, target};

struct Contract {
    /// `METHOD /path/{template}` with its current query parameters in lower case.
    operations: HashMap<String, HashSet<String>>,
    schemas: Value,
}

impl Contract {
    fn load() -> Self {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/contracts/jellyfin-12-openapi-manifest.json"
        );
        let mut manifest: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        let current = |value: &&Value| value["deprecated"] == false;
        let operations = manifest["operations"]
            .as_array()
            .unwrap()
            .iter()
            .filter(current)
            .map(|operation| {
                let parameters = operation["parameters"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter(current);
                let names = parameters
                    .filter(|p| p["in"] == "query")
                    .map(|p| p["name"].as_str().unwrap().to_lowercase());
                let name = format!(
                    "{} {}",
                    operation["method"].as_str().unwrap(),
                    operation["path"].as_str().unwrap()
                );
                (name, names.collect())
            });
        Self {
            operations: operations.collect(),
            schemas: manifest["schemas"].take(),
        }
    }

    fn values(&self, schema: &str) -> HashSet<&str> {
        self.schemas[schema]["enum"]
            .as_array()
            .unwrap()
            .iter()
            .map(|value| value.as_str().unwrap())
            .collect()
    }

    /// The most literal template that fits, as the server picks it.
    fn template(&self, method: &str, path: &str) -> Option<&String> {
        let fits = |name: &&String| {
            let template = name
                .strip_prefix(method)
                .and_then(|rest| rest.strip_prefix(' '))
                .unwrap_or_default();
            template.split('/').count() == path.split('/').count()
                && template
                    .split('/')
                    .zip(path.split('/'))
                    .all(|(template, part)| matches(template, part))
        };
        self.operations
            .keys()
            .filter(fits)
            .min_by_key(|name| name.matches('{').count())
    }

    #[track_caller]
    fn check(&self, method: &str, endpoint: &str) {
        let endpoint = Endpoint::new(endpoint);
        let name = self.template(method, endpoint.path());
        let name =
            name.unwrap_or_else(|| panic!("no current operation for {method} {}", endpoint.path()));
        for (key, value) in endpoint.0.query_pairs() {
            assert!(
                self.operations[name].contains(&key.to_lowercase()),
                "{name} has no current {key}"
            );
            let schema = match key.to_lowercase().as_str() {
                "fields" => "ItemFields",
                "sortby" => "ItemSortBy",
                "sortorder" => "SortOrder",
                "seriesstatus" => "SeriesStatus",
                "includeitemtypes" => "BaseItemKind",
                "enableimagetypes" => "ImageType",
                "persontypes" => "PersonKind",
                "mediatypes" => "MediaType",
                _ => continue,
            };
            let known = self.values(schema);
            // The recording also passes empty names on.
            for value in value.split(',').filter(|value| !value.is_empty()) {
                assert!(known.contains(value), "{name}: {value} is no {schema}");
            }
        }
    }
}

fn matches(template: &str, part: &str) -> bool {
    match template.split_once('{') {
        Some((before, rest)) => {
            let after = rest.split_once('}').unwrap().1;
            let after = after.split('{').next().unwrap();
            part.len() > before.len() && part.starts_with(before) && part.ends_with(after)
        }
        None => template == part,
    }
}

/// The recorded requests cover every operation with random options, and `golden` checks that this
/// crate builds the same.
#[test]
fn catalog_requests_are_current() {
    let contract = Contract::load();
    let recording = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/golden/requests.jsonl");
    let mut operations = HashSet::new();
    for line in std::fs::read_to_string(recording).unwrap().lines() {
        let case: Value = serde_json::from_str(line).unwrap();
        if let Some(endpoint) = case["expect"]["endpoint"].as_str() {
            contract.check(case["expect"]["method"].as_str().unwrap(), endpoint);
            operations.insert(case["op"].as_str().unwrap().to_owned());
        }
    }
    assert_eq!(operations.len(), 39, "{operations:?}");
}

#[test]
fn other_requests_are_current() {
    let contract = Contract::load();
    let sent =
        |request: PlaybackRequest| contract.check(request.method.as_str(), &request.endpoint);
    sent(requests::additional_parts("i", "u"));
    sent(requests::media_segments("i"));
    sent(requests::segment_lookup("i", "u"));
    sent(requests::segment_series_lookup("s", "u"));
    sent(requests::trickplay("i", "u"));
    sent(requests::mark_played("i", "u"));
    sent(requests::sessions());
    sent(requests::remove_device("d"));

    let (context, target) = (context(), target());
    let provider = JellyfinPlayback;
    sent(
        provider
            .create_playback_info_request(&context, &MediaRef::new("c", "i"), None)
            .unwrap(),
    );
    sent(
        provider
            .create_subtitle_search_request(&context, &target, "eng")
            .unwrap(),
    );
    let result = SubtitleSearchResult {
        id: "os-1".into(),
        ..Default::default()
    };
    sent(
        provider
            .create_subtitle_download_request(&context, &target, &result)
            .unwrap(),
    );
    for event in [
        PlaybackReportEvent::Start,
        PlaybackReportEvent::Progress,
        PlaybackReportEvent::Stop,
    ] {
        sent(
            provider
                .create_report_request(&PlaybackReport {
                    event,
                    ..Default::default()
                })
                .unwrap()
                .request,
        );
    }

    let authenticator = JellyfinAuthenticator;
    let sent = |request: ProviderAuthenticationRequest| {
        contract.check(request.method.as_str(), &request.endpoint)
    };
    let code = Secret::new("code");
    sent(authenticator.create_login_request("a", "b", ""));
    sent(
        authenticator
            .create_device_authorization_request("a", "b")
            .unwrap(),
    );
    sent(
        authenticator
            .create_device_authorization_poll_request(&code)
            .unwrap(),
    );
    sent(
        authenticator
            .create_device_authorization_exchange_request(&code)
            .unwrap(),
    );
    contract.check("GET", &authenticator.session_validation_endpoint("u"));
    contract.check(
        "GET",
        &authenticator
            .device_authorization_capability_endpoint()
            .unwrap(),
    );
    let route = |route| {
        let adapter = bloom_jellyfin::JellyfinAdapter;
        adapter
            .endpoint_for(route, ProviderRouteContext::default())
            .unwrap()
    };
    contract.check("GET", &route(ProviderRoute::Health));
    contract.check("POST", &route(ProviderRoute::CallerLogout));
}

#[test]
fn recommendation_types_are_the_ones_home_words() {
    let known = Contract::load();
    let expected = [
        "SimilarToRecentlyPlayed",
        "SimilarToLikedItem",
        "HasDirectorFromRecentlyPlayed",
        "HasActorFromRecentlyPlayed",
        "HasLikedDirector",
        "HasLikedActor",
    ];
    assert_eq!(known.values("RecommendationType"), HashSet::from(expected));
}
