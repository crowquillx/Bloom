//! Reads a real server through this crate: sign in, views, resume list, a library page, a series
//! with its seasons and episodes, an image, sign out. It writes nothing but the session it ends.
//!
//! Needs three files, and prints none of their contents, no token and no title:
//!
//! ```text
//! BLOOM_LIVE_ADDRESS_FILE=... BLOOM_LIVE_USERNAME_FILE=... BLOOM_LIVE_PASSWORD_FILE=... \
//!     cargo test -p bloom-jellyfin --test live -- --ignored
//! ```

use bloom_http::{HttpTransport, Method, Request, RequestOptions, Response};
use bloom_jellyfin::{JellyfinAdapter, JellyfinArtwork};
use bloom_models::http::{HttpMethod, ProviderHttpRequest};
use bloom_models::library::LibrarySort;
use bloom_models::media::{MediaItem, MediaType};
use bloom_models::provider::ProviderCatalogOperation as Op;
use bloom_models::provider::*;

const CONNECTION: &str = "live";

fn from_file(variable: &str) -> String {
    let path = std::env::var_os(variable).unwrap_or_else(|| panic!("{variable} is not set"));
    // The path stays out of the message too.
    let text = std::fs::read_to_string(path)
        .unwrap_or_else(|_| panic!("{variable} names no readable file"));
    text.trim().to_owned()
}

struct Server {
    transport: HttpTransport,
    context: ProviderRequestContext,
    user_id: String,
}

impl Server {
    /// `step` is all a failure shows, with the status.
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
        let answer = self.transport.send(&RequestOptions::default(), sent);
        answer.unwrap_or_else(|error| {
            panic!(
                "{step} failed: {:?}, status {:?}",
                error.network, error.status
            )
        })
    }

    fn endpoint(&self, step: &str, method: HttpMethod, endpoint: &str, body: Vec<u8>) -> Response {
        let request = JellyfinAdapter
            .request_factory()
            .create_request(&self.context, endpoint);
        self.send(
            step,
            method,
            request.unwrap_or_else(|| panic!("{step}: the address is unusable")),
            body,
        )
    }

    fn catalog(&self, operation: Op, query: ProviderCatalogQuery) -> ProviderCatalogResponse {
        let step = format!("{operation:?}");
        let query = ProviderCatalogQuery {
            user_id: self.user_id.clone(),
            ..query
        };
        let catalog = JellyfinAdapter.catalog_provider();
        let request = catalog.create_request(operation, &query).unwrap();
        assert_eq!(request.method, HttpMethod::Get, "{step} must only read");
        let answer = self.endpoint(
            &step,
            request.method,
            &request.relative_endpoint,
            request.body,
        );
        let parsed = catalog.parse_response(operation, &answer.body, &Default::default());
        // The error's own text could quote the body.
        parsed
            .unwrap_or_else(|_| panic!("{step}: unexpected answer of {} bytes", answer.body.len()))
    }

    fn items(&self, operation: Op, query: ProviderCatalogQuery) -> Vec<MediaItem> {
        let answer = self.catalog(operation, query);
        let items: Vec<_> = answer
            .raw_items
            .iter()
            .filter_map(|item| JellyfinAdapter.map_media_item(item, CONNECTION))
            .collect();
        assert_eq!(
            items.len(),
            answer.raw_items.len(),
            "{operation:?}: an item was dropped"
        );
        eprintln!("{operation:?}: {} items", items.len());
        items
    }
}

#[test]
#[ignore = "needs a server"]
fn a_real_server_can_be_read() {
    let mut server = Server {
        transport: HttpTransport::system(),
        context: ProviderRequestContext {
            base_url: from_file("BLOOM_LIVE_ADDRESS_FILE"),
            device_id: "bloom-live-test".into(),
            device_name: "Bloom live test".into(),
            ..Default::default()
        },
        user_id: String::new(),
    };
    let (username, password) = (
        from_file("BLOOM_LIVE_USERNAME_FILE"),
        from_file("BLOOM_LIVE_PASSWORD_FILE"),
    );
    let authenticator = JellyfinAdapter.authenticator();
    let login = authenticator.create_login_request(&username, &password, "");
    let answer = server.endpoint("sign-in", login.method, &login.endpoint, login.body);
    let account = authenticator
        .parse_login_response(&answer.body)
        .expect("sign-in: unexpected answer");
    assert!(account.is_valid(), "sign-in: no token or no account");
    server.context.access_token = account.access_token;
    server.user_id = account.account_id;

    // A failed read must still end the session.
    let read = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| read_library(&server)));
    let logout = JellyfinAdapter
        .endpoint_for(ProviderRoute::CallerLogout, ProviderRouteContext::default())
        .unwrap();
    server.endpoint("sign-out", HttpMethod::Post, &logout, Vec::new());
    if let Err(failure) = read {
        std::panic::resume_unwind(failure);
    }
}

fn read_library(server: &Server) {
    let answer = server.endpoint(
        "validation",
        HttpMethod::Get,
        &JellyfinAdapter
            .authenticator()
            .session_validation_endpoint(&server.user_id),
        Vec::new(),
    );
    let account = JellyfinAdapter
        .authenticator()
        .parse_session_validation_response(&answer.body);
    assert!(
        account.is_some_and(|account| account.account_id == server.user_id),
        "validation: another account"
    );

    let views = server.catalog(Op::Views, ProviderCatalogQuery::default());
    let views = JellyfinAdapter.map_libraries(&views.raw_items, CONNECTION);
    assert!(!views.is_empty(), "no libraries");
    server.items(
        Op::ResumeItems,
        ProviderCatalogQuery {
            limit: 20,
            ..Default::default()
        },
    );

    let page = |parent_id: &str, kind: &str, recursive| ProviderCatalogQuery {
        parent_id: parent_id.into(),
        include_item_types: vec![kind.into()],
        recursive,
        limit: 20,
        sort_by: LibrarySort::Title,
        ..Default::default()
    };
    let shelves: Vec<_> = views
        .iter()
        .map(|view| server.items(Op::Items, page(&view.media.item_id, "Series", true)))
        .collect();
    let series = shelves
        .iter()
        .flatten()
        .find(|item| item.child_count != Some(0))
        .expect("no series");
    assert_eq!(series.media_type, MediaType::Series);
    let seasons = server.items(Op::Items, page(&series.media.item_id, "Season", false));
    let season = seasons.first().expect("a series without seasons");
    let episodes = server.items(Op::Items, page(&season.media.item_id, "Episode", false));
    assert!(
        episodes
            .iter()
            .all(|episode| episode.media_type == MediaType::Episode)
    );
    assert!(!episodes.is_empty(), "a season without episodes");

    let poster = shelves
        .iter()
        .flatten()
        .find_map(|item| item.artwork.primary.clone())
        .expect("no poster");
    let context = server.context.clone();
    let artwork = JellyfinArtwork::new(move |_| Some(context.clone()));
    let request = artwork.resolve_artwork(&poster.with_width(200)).unwrap();
    let image = server.send("image", HttpMethod::Get, request, Vec::new());
    let kind = image.header("Content-Type").unwrap_or_default().to_owned();
    assert!(
        kind.starts_with("image/") && !image.body.is_empty(),
        "image: {kind}"
    );
    eprintln!("image: {} bytes", image.body.len());
}
