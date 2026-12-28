//! Reads a real server through this crate: sign in, profiles, views, Home, a library page, a
//! movie, a series with its seasons and episodes, an image, sign out. It writes nothing but the
//! session it ends.
//!
//! Needs three files, and prints none of their contents, no token, no name and no title:
//!
//! ```text
//! BLOOM_LIVE_ADDRESS_FILE=... BLOOM_LIVE_USERNAME_FILE=... BLOOM_LIVE_PASSWORD_FILE=... \
//!     cargo test -p bloom-silo --test live -- --ignored --nocapture
//! ```

use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::time::Duration;

use bloom_http::{HttpTransport, Method, Request, RequestOptions, Response};
use bloom_models::HttpMethod;
use bloom_models::artwork::ArtworkRef;
use bloom_models::http::ProviderHttpRequest;
use bloom_models::media::{MediaItem, MediaType};
use bloom_models::provider::{
    ArtworkProvider, ProviderAdapter, ProviderCatalogOperation as Op, ProviderCatalogQuery,
    ProviderCatalogResponse, ProviderCatalogRetrySafety, ProviderRequestContext, ProviderRoute,
    ProviderRouteContext,
};
use bloom_silo::{SiloArtworkProvider, SiloArtworkSessions, SiloProviderAdapter};

const CONNECTION: &str = "live";

/// The trimmed contents of the file `variable` names. Failures show neither path nor contents.
fn from_file(variable: &str) -> String {
    let path = std::env::var_os(variable).unwrap_or_else(|| panic!("{variable} is not set"));
    let text = std::fs::read_to_string(path)
        .unwrap_or_else(|_| panic!("{variable} names no readable file"));
    text.trim().to_owned()
}

struct Session(ProviderRequestContext);

impl SiloArtworkSessions for Session {
    fn context(&self, connection_id: &str) -> Option<ProviderRequestContext> {
        (connection_id == CONNECTION).then(|| self.0.clone())
    }

    fn read(&self, _connection_id: &str, _request: ProviderHttpRequest) -> Option<Vec<u8>> {
        None
    }
}

struct Server {
    transport: HttpTransport,
    adapter: SiloProviderAdapter,
    context: ProviderRequestContext,
}

impl Server {
    /// Sends once. `step` and the kind of failure are all a failure shows.
    fn send(
        &self,
        step: &str,
        method: HttpMethod,
        request: ProviderHttpRequest,
        body: Vec<u8>,
    ) -> Response {
        let method = match method {
            HttpMethod::Get => Method::Get,
            HttpMethod::Post => Method::Post,
            HttpMethod::Put => Method::Put,
            HttpMethod::Delete => Method::Delete,
        };
        let mut sent = Request::new(method, String::from(request.url));
        for (name, value) in request.headers.iter() {
            sent = sent.header(name, value);
        }
        if method == Method::Post {
            sent = sent.body(body);
        }
        let options = RequestOptions::default().attempt_timeout(Duration::from_secs(30));
        self.transport.send(&options, sent).unwrap_or_else(|error| {
            panic!(
                "{step} failed: {:?}, status {:?}",
                error.network, error.status
            )
        })
    }

    fn endpoint(&self, step: &str, method: HttpMethod, endpoint: &str, body: Vec<u8>) -> Response {
        let request = self
            .adapter
            .request_factory()
            .create_request(&self.context, endpoint)
            .unwrap_or_else(|| panic!("{step}: the address is unusable"));
        self.send(step, method, request, body)
    }

    fn route(&self, step: &str, method: HttpMethod, route: ProviderRoute) -> Response {
        let endpoint = self
            .adapter
            .endpoint_for(route, ProviderRouteContext::default())
            .unwrap();
        self.endpoint(step, method, &endpoint, Vec::new())
    }

    fn catalog(&self, operation: Op, query: &ProviderCatalogQuery) -> ProviderCatalogResponse {
        let step = format!("{operation:?}");
        let catalog = self.adapter.catalog_provider();
        let request = catalog.create_request(operation, query).unwrap();
        // A filtered page is a query in a body: a POST that only reads.
        let path = request.relative_endpoint.split('?').next();
        assert!(
            request.method == HttpMethod::Get
                || (request.method == HttpMethod::Post && path == Some("/api/v2/catalog/query")),
            "{step} must only read"
        );
        assert_eq!(
            request.retry_safety,
            ProviderCatalogRetrySafety::Idempotent,
            "{step} must only read"
        );
        let answer = self.endpoint(
            &step,
            request.method,
            &request.relative_endpoint,
            request.body,
        );
        catalog
            .parse_response(operation, &answer.body, &Default::default())
            // The error's own text could quote the body.
            .unwrap_or_else(|_| panic!("{step}: unexpected answer of {} bytes", answer.body.len()))
    }

    /// One page of cards of a single type.
    fn items(&self, query: &ProviderCatalogQuery, expected: &MediaType) -> Vec<MediaItem> {
        let answer = self.catalog(Op::Items, query);
        let items = self.adapter.map_media_items(&answer.raw_items, CONNECTION);
        assert_eq!(
            items.len(),
            answer.raw_items.len(),
            "{expected:?} page: a card was dropped"
        );
        assert!(
            items.iter().all(|item| item.media_type == *expected),
            "{expected:?} page: a card of another type"
        );
        eprintln!("{expected:?} page: {} items", items.len());
        items
    }

    fn detail(&self, card: &MediaItem) -> MediaItem {
        let query = ProviderCatalogQuery {
            item_id: card.media.item_id.clone(),
            ..Default::default()
        };
        let answer = self.catalog(Op::Item, &query);
        let detail = self
            .adapter
            .map_media_item(&answer.raw_item.into(), CONNECTION)
            .expect("detail: the item does not map");
        // Not `assert_eq!`, which would print both.
        assert!(detail.media == card.media, "detail: another item");
        assert!(detail.media_type == card.media_type, "detail: another type");
        assert!(!detail.name.is_empty(), "detail: no name");
        detail
    }
}

#[test]
#[ignore = "needs a server"]
fn a_real_server_can_be_read() {
    let mut server = Server {
        transport: HttpTransport::system(),
        adapter: SiloProviderAdapter::new(),
        context: ProviderRequestContext {
            base_url: from_file("BLOOM_LIVE_ADDRESS_FILE"),
            client_name: "Bloom".into(),
            client_version: "live-test".into(),
            device_id: "bloom-live-test".into(),
            device_name: "Bloom live test".into(),
            device_platform: "linux".into(),
            ..Default::default()
        },
    };
    let username = from_file("BLOOM_LIVE_USERNAME_FILE");
    let password = from_file("BLOOM_LIVE_PASSWORD_FILE");

    let login = server
        .adapter
        .authenticator()
        .create_login_request(&username, &password, "");
    let answer = server.endpoint("sign-in", login.method, &login.endpoint, login.body);
    let account = server
        .adapter
        .authenticator()
        .parse_login_response(&answer.body)
        .expect("sign-in: unexpected answer");
    server.context.access_token = account.access_token;

    // A failed read must still end the session.
    let read = catch_unwind(AssertUnwindSafe(|| {
        choose_profile(&mut server);
        read_library(&server);
    }));
    let logout = catch_unwind(AssertUnwindSafe(|| {
        server.route("sign-out", HttpMethod::Post, ProviderRoute::CallerLogout);
    }));
    // The read's own failure says more than the sign-out's.
    for outcome in [read, logout] {
        if let Err(failure) = outcome {
            resume_unwind(failure);
        }
    }
    eprintln!("signed out");
}

/// Catalog reads need a profile. One with a PIN would need the PIN too.
fn choose_profile(server: &mut Server) {
    let answer = server.route("profiles", HttpMethod::Get, ProviderRoute::Profiles);
    let page = server
        .adapter
        .parse_items_response(&answer.body)
        .expect("profiles: unexpected answer");
    let profiles = server.adapter.map_profiles(&page.items).unwrap();
    assert_eq!(profiles.len(), page.items.len(), "a profile was dropped");
    eprintln!("profiles: {}", profiles.len());
    let open = || profiles.iter().filter(|profile| !profile.has_pin);
    let chosen = open()
        .find(|profile| profile.is_primary)
        .or_else(|| open().next())
        .expect("every profile has a PIN");
    server.context.profile_id = chosen.id.clone();
}

fn read_library(server: &Server) {
    let views = server.catalog(Op::Views, &ProviderCatalogQuery::default());
    let libraries = server.adapter.map_libraries(&views.raw_items, CONNECTION);
    assert!(!libraries.is_empty(), "no libraries");
    assert_eq!(
        libraries.len(),
        views.raw_items.len(),
        "a library was dropped"
    );
    eprintln!("libraries: {}", libraries.len());

    let home = server.catalog(Op::HomeSections, &ProviderCatalogQuery::default());
    let mut cards = 0;
    for row in &home.raw_items {
        let wire = row["items"].as_array().expect("a home row without items");
        let mapped = server.adapter.map_media_items(wire, CONNECTION);
        assert_eq!(mapped.len(), wire.len(), "home: a card was dropped");
        cards += mapped.len();
    }
    eprintln!("home: {} rows, {cards} cards", home.raw_items.len());

    // The first library that has titles of the type.
    let first_page = |kind: &str, expected: &MediaType| {
        libraries
            .iter()
            .map(|library| {
                let page = ProviderCatalogQuery {
                    parent_id: library.media.item_id.clone(),
                    include_item_types: vec![kind.into()],
                    limit: 20,
                    ..Default::default()
                };
                server.items(&page, expected)
            })
            .find(|items| !items.is_empty())
            .unwrap_or_else(|| panic!("no library has a {kind}"))
    };
    let movies = first_page("Movie", &MediaType::Movie);
    let movie = server.detail(&movies[0]);

    let shows = first_page("Series", &MediaType::Series);
    let series = server.detail(&shows[0]);
    let seasons = server.items(
        &ProviderCatalogQuery {
            parent_id: series.media.item_id.clone(),
            include_item_types: vec!["Season".into()],
            ..Default::default()
        },
        &MediaType::Season,
    );
    // A season can be announced before its episodes exist.
    let episodes = seasons.iter().map(|season| {
        let page = ProviderCatalogQuery {
            series_id: series.media.item_id.clone(),
            parent_id: season.media.item_id.clone(),
            include_item_types: vec!["Episode".into()],
            ..Default::default()
        };
        server.items(&page, &MediaType::Episode)
    });
    assert!(
        episodes.into_iter().any(|episodes| !episodes.is_empty()),
        "a series without episodes"
    );

    let poster = [&movie, &series]
        .into_iter()
        .chain(&movies)
        .chain(&shows)
        .find_map(|item| item.artwork.primary.clone())
        .expect("no poster");
    read_image(server, &poster);
}

fn read_image(server: &Server, artwork: &ArtworkRef) {
    let request = SiloArtworkProvider::new(Session(server.context.clone()))
        .resolve_artwork(artwork)
        .expect("image: no request");
    let image = server.send("image", HttpMethod::Get, request, Vec::new());
    let is_image = image
        .header("Content-Type")
        .is_some_and(|kind| kind.starts_with("image/"));
    assert!(is_image, "image: another content type");
    assert!(!image.body.is_empty(), "image: empty");
    eprintln!("image: {} bytes", image.body.len());
}
