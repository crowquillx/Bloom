//! Uses a real server through the services as the app does: sign in, libraries, Home, a series
//! with its episodes, playback info, sign out. It starts no playback and changes nothing but the
//! session it opens and ends.
//!
//! Prints counts and pass or fail only: never the address, a name, a title, a token or an error's
//! text.
//!
//! ```text
//! BLOOM_LIVE_KIND=jellyfin BLOOM_LIVE_ADDRESS_FILE=... BLOOM_LIVE_USERNAME_FILE=... \
//!     BLOOM_LIVE_PASSWORD_FILE=... cargo test -p bloom-services --test live -- --ignored --nocapture
//! ```

mod support;

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::time::Duration;

use bloom_config::security::CredentialStore;
use bloom_config::{Config, Paths};
use bloom_http::HttpTransport;
use bloom_models::provider::ProviderKind;
use bloom_models::{LibraryKind, MediaItem};
use bloom_rt::{Executor, Timers};
use bloom_services::auth::SignIn;
use bloom_services::library::{HomeRequest, ItemQuery};
use bloom_services::{Auth, AuthOptions, DeviceInfo, Library, LibraryService, PlaybackService, ServiceError, adapters};
use support::Keyring;

/// What the file named by a variable holds, without its line end. A failure shows neither.
fn from_file(variable: &str) -> String {
    let path = std::env::var_os(variable).unwrap_or_else(|| panic!("{variable} is not set"));
    let text = std::fs::read_to_string(path).unwrap_or_else(|_| panic!("{variable} names no readable file"));
    text.trim_end_matches(['\r', '\n']).to_owned()
}

/// Reports one step. Of an error only its kind is safe to show.
#[track_caller]
fn step<T>(name: &str, result: Result<T, ServiceError>, count: impl FnOnce(&T) -> usize) -> T {
    match result {
        Ok(value) => {
            println!("{name}: ok, {}", count(&value));
            value
        }
        Err(error) => {
            let kind = match &error {
                ServiceError::Request(network) => format!("{:?} {:?}", network.kind, network.http_status),
                ServiceError::NotSignedIn => "not signed in".into(),
                ServiceError::UnknownConnection => "unknown connection".into(),
                ServiceError::Unsupported(_) => "unsupported".into(),
                ServiceError::SessionChanged => "session changed".into(),
                ServiceError::InvalidResponse(_) => "invalid response".into(),
                ServiceError::Refused(_) => "refused".into(),
            };
            panic!("{name}: failed ({kind})");
        }
    }
}

#[test]
#[ignore = "needs a real server and an account"]
fn a_real_server_answers_what_the_app_asks() {
    let kind = match std::env::var("BLOOM_LIVE_KIND").as_deref() {
        Ok("jellyfin") => ProviderKind::Jellyfin,
        Ok("silo") => ProviderKind::Silo,
        _ => panic!("BLOOM_LIVE_KIND must be jellyfin or silo"),
    };
    let address: String = from_file("BLOOM_LIVE_ADDRESS_FILE").split_whitespace().collect();
    let (username, password) = (from_file("BLOOM_LIVE_USERNAME_FILE"), from_file("BLOOM_LIVE_PASSWORD_FILE"));

    let dir = tempfile::tempdir().expect("a temporary directory");
    let timers = Timers::new();
    let config = Config::open(Paths::under(dir.path()), timers.clone());
    let auth = Auth::new(AuthOptions {
        credentials: CredentialStore::new(Some(Arc::new(Keyring::default()))),
        adapters: adapters(),
        transports: Arc::new(HttpTransport::system),
        device: DeviceInfo {
            client_version: env!("CARGO_PKG_VERSION").into(),
            device_id: config.device_id(),
            name: "Bloom live test".into(),
            platform: "linux".into(),
        },
        timers,
        executor: Executor::new("live", 4),
        config,
    });
    auth.set_provider_choice(Some(kind));
    let mut signed_in = step("sign in", auth.sign_in(&address, &username, &password.as_str().into()), |_| 1);
    if signed_in == SignIn::ChooseProfile {
        let profiles = auth.profiles();
        let open = profiles.iter().find(|profile| !profile.has_pin).expect("a profile without a PIN");
        signed_in = step("choose a profile", auth.select_profile(&open.id), |_| profiles.len());
    }
    // Sign out whatever happens in between, so that no session is left on the server.
    let outcome = catch_unwind(AssertUnwindSafe(|| {
        assert!(signed_in == SignIn::Done, "the sign-in needs a PIN");
        browse(&auth);
    }));
    auth.sign_out();
    assert!(!auth.is_authenticated());
    // The server is told in the background.
    std::thread::sleep(Duration::from_secs(2));
    println!("sign out: ok");
    assert!(outcome.is_ok(), "a step failed");
}

fn browse(auth: &Auth) {
    let library = step("library", LibraryService::new(auth.clone()).active(), |_| 1);
    let libraries = step("libraries", library.libraries(), Vec::len);
    let movies = libraries.iter().filter(|view| view.library_kind == Some(LibraryKind::Movies));
    let request = HomeRequest {
        movie_library_ids: movies.map(|view| view.media.item_id.clone()).collect(),
        ..HomeRequest::default()
    };
    let mut rows = Vec::new();
    let home = library.home_rows(&request, |update| rows = update);
    step("home rows", home, |()| rows.len());
    println!("home cards: {}", rows.iter().map(|row| row.items.len()).sum::<usize>());

    let shows = libraries.iter().find(|view| view.library_kind == Some(LibraryKind::Series)).expect("a series library");
    let query = ItemQuery {
        parent_id: shows.media.item_id.clone(),
        include_item_types: vec!["Series".into()],
        recursive: true,
        limit: 10,
        ..ItemQuery::default()
    };
    let series = step("series page", library.items(&query), |_| 1).changed().expect("a first page").items;
    println!("series: {}", series.len());
    let episode = series.iter().find_map(|series| first_episode(&library, series)).expect("a series with episodes");

    let playback = step("playback", PlaybackService::new(auth.clone()).active(), |_| 1);
    let info = step("playback info", playback.info(episode.item_id()), |info| info.media_sources.len());
    println!("streams: {}", info.media_sources.iter().map(|source| source.media_streams.len()).sum::<usize>());
}

fn first_episode(library: &Library, series: &MediaItem) -> Option<MediaItem> {
    let seasons = step("seasons", library.seasons(series.item_id(), false), |_| 1).changed()?.items;
    println!("season count: {}", seasons.len());
    seasons.iter().find_map(|season| {
        let episodes = step("episodes", library.season_episodes(season.item_id(), false), |_| 1).changed()?.items;
        println!("episode count: {}", episodes.len());
        episodes.into_iter().next()
    })
}
