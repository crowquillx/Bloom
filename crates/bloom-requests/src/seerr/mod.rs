//! Seerr (and Jellyseerr, Overseerr) through its REST API and an API key.
//!
//! Each call is one attempt of at most 20 seconds, as in the Qt app: a viewer who sees an error
//! tries again.

mod access;
mod address;
mod map;

use std::fmt;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use bloom_http::{CancelToken, HttpError, HttpTransport, Request, RequestOptions, Response};
use bloom_models::jiff::civil::Date;
use bloom_models::requests::{BrowseKind, BrowseSort, DiscoverRow, DiscoveryItem, RequestBackend, RequestItem, RequestMediaType};
use bloom_models::NetworkError;
use serde_json::{Value, json};

use crate::{BrowseEntry, Created, NewRequest, RequestError};

pub use access::{Permissions, Quota, Quotas, SeerrAccount};
pub use address::{AddressError, validate_address, validate_api_key};

const TIMEOUT: Duration = Duration::from_secs(20);
/// Titles of a request list read side by side.
const PARALLEL_TITLES: usize = 5;
/// The fewest votes a title in "Top Rated" has; without a floor, barely rated ones top the list.
const MIN_VOTES: &str = "200";

/// Discover's rows in page order.
pub(crate) const ROWS: [(&str, &str); 5] = [
    ("trending", "Trending"),
    ("popular_movies", "Popular Movies"),
    ("upcoming_movies", "Upcoming Movies"),
    ("popular_series", "Popular Shows"),
    ("upcoming_series", "Upcoming Shows"),
];

type Result<T> = std::result::Result<T, RequestError>;
type Query<'a> = &'a [(&'a str, &'a str)];

/// A Seerr server and the key to it.
#[derive(Clone)]
pub struct Seerr { transport: HttpTransport, address: String, key: String, cancel: CancelToken }

impl fmt::Debug for Seerr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { f.debug_struct("Seerr").field("address", &self.address).finish_non_exhaustive() }
}

/// A Radarr or Sonarr that Seerr sends requests to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SeerrServer { pub id: i32, pub name: String, pub is_4k: bool, pub is_default: bool }

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QualityProfile { pub id: i32, pub name: String }

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RootFolder { pub id: i32, pub path: String, pub free_bytes: Option<u64> }

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tag { pub id: i32, pub label: String }

/// What one server offers, and what it uses by default.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerOptions {
    pub server_id: i32,
    pub profiles: Vec<QualityProfile>,
    pub root_folders: Vec<RootFolder>,
    pub tags: Vec<Tag>,
    pub default_profile: Option<i32>,
    /// A path from `root_folders`.
    pub default_folder: Option<String>,
    pub default_tags: Vec<i32>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SeerrOptions {
    pub media_type: RequestMediaType,
    pub tmdb_id: i64,
    pub is_4k: bool,
    pub servers: Vec<SeerrServer>,
    /// For the server chosen at first; [`Seerr::server_options`] reads another's.
    pub selected: ServerOptions,
    /// 0 for movies.
    pub season_count: i32,
}

impl SeerrOptions {
    /// Whether a 4K copy can be asked for as well.
    pub fn offers_4k(&self) -> bool { self.servers.iter().any(|server| server.is_4k) }
}

impl Seerr {
    pub fn new(transport: HttpTransport, address: &str, api_key: &str) -> Result<Self> {
        Ok(Self {
            transport, address: validate_address(address).map_err(RequestError::InvalidAddress)?, key: validate_api_key(api_key)?, cancel: CancelToken::new(),
        })
    }

    /// Reads end early when `cancel` fires. Changes are seen through, so that their outcome is known.
    pub(crate) fn canceled_by(self, cancel: CancelToken) -> Self { Self { cancel, ..self } }

    /// Who the key belongs to. The way to test an address and key.
    pub fn account(&self) -> Result<SeerrAccount> {
        let user = self.get("auth/me", &[])?;
        let id = user["id"].as_i64().ok_or_else(|| invalid("a user without an id"))?;
        let name = ["displayName", "username", "plexUsername", "jellyfinUsername", "email"].iter()
            .map(|key| map::text(&user, key)).find(|name| !name.is_empty()).unwrap_or_default();
        Ok(SeerrAccount { id, name, permissions: Permissions(user["permissions"].as_u64().unwrap_or_default()) })
    }

    pub fn quotas(&self, user_id: i64) -> Result<Quotas> {
        let body = self.get(&format!("user/{user_id}/quota"), &[])?;
        let of = |key: &str| {
            let wire = &body[key];
            // Seerr writes 0 or nothing for "no limit".
            let limit = map::int(wire, "limit").filter(|limit| *limit > 0);
            Quota {
                days: map::int(wire, "days").filter(|days| *days > 0), limit, used: map::int(wire, "used").unwrap_or_default(),
                remaining: limit.and_then(|_| map::int(wire, "remaining")), restricted: wire["restricted"] == true,
            }
        };
        Ok(Quotas { movie: of("movie"), tv: of("tv") })
    }

    pub fn search(&self, term: &str, page: i32) -> Result<Vec<DiscoveryItem>> {
        let term = term.trim();
        if term.is_empty() { return Ok(Vec::new()); }
        Ok(self.page("search", &[("query", term), ("page", &page.max(1).to_string())], None)?.items)
    }

    pub fn similar(&self, media_type: RequestMediaType, tmdb_id: i64) -> Result<Vec<DiscoveryItem>> {
        valid_title(tmdb_id)?;
        Ok(self.page(&format!("{media_type}/{tmdb_id}/similar"), &[("page", "1")], Some(media_type))?.items)
    }

    /// Reads what a request for this title can choose.
    pub fn prepare(&self, media_type: RequestMediaType, tmdb_id: i64, is_4k: bool) -> Result<SeerrOptions> {
        valid_title(tmdb_id)?;
        let list = self.get(service(media_type), &[])?;
        let servers: Vec<_> = list.as_array().ok_or_else(|| invalid("the service list is not a list"))?.iter().filter_map(|server| Some(SeerrServer {
            id: map::int(server, "id").filter(|id| *id >= 0)?, name: map::text(server, "name"), is_4k: server["is4k"] == true, is_default: server["isDefault"] == true,
        })).collect();
        let selected = self.server_options(media_type, default_server(&servers, is_4k).ok_or(RequestError::NoServers)?.id)?;
        let season_count = match media_type {
            RequestMediaType::Movie => 0,
            RequestMediaType::Tv => map::int(&object(self.get(&format!("tv/{tmdb_id}"), &[])?)?, "numberOfSeasons").unwrap_or_default(),
        };
        Ok(SeerrOptions { media_type, tmdb_id, is_4k, servers, selected, season_count })
    }

    pub fn server_options(&self, media_type: RequestMediaType, server_id: i32) -> Result<ServerOptions> {
        let body = object(self.get(&format!("{}/{server_id}", service(media_type)), &[])?)?;
        let server = &body["server"];
        let root_folders: Vec<_> = map::list(&body, "rootFolders").iter().map(|folder| RootFolder {
            id: map::int(folder, "id").unwrap_or(-1), path: map::text(folder, "path"), free_bytes: folder["freeSpace"].as_u64(),
        }).filter(|folder| !folder.path.is_empty()).collect();
        let active = map::text(server, "activeDirectory");
        Ok(ServerOptions {
            server_id,
            profiles: map::list(&body, "profiles").iter()
                .filter_map(|profile| Some(QualityProfile { id: map::int(profile, "id")?, name: map::text(profile, "name") })).collect(),
            tags: map::list(&body, "tags").iter().filter_map(|tag| Some(Tag { id: map::int(tag, "id")?, label: map::text(tag, "label") })).collect(),
            default_profile: map::int(server, "activeProfileId").filter(|id| *id >= 0),
            default_folder: root_folders.iter().find(|folder| folder.path == active).or(root_folders.first()).map(|folder| folder.path.clone()),
            default_tags: map::list(server, "activeTags").iter().filter_map(|id| id.as_i64()?.try_into().ok()).collect(),
            root_folders,
        })
    }

    /// Files a request. Sent once: after a lost answer, a second try could be a second request.
    pub fn create(&self, request: &NewRequest) -> Result<Created> {
        valid_title(request.tmdb_id)?;
        let mut body = json!({ "mediaType": request.media_type.as_str(), "mediaId": request.tmdb_id });
        if request.media_type == RequestMediaType::Tv {
            body["seasons"] = match request.seasons.chosen() {
                None => "all".into(),
                Some(seasons) if seasons.is_empty() => return Err(RequestError::NoSeasonsChosen),
                Some(seasons) => seasons.into(),
            };
        }
        let choice = &request.seerr;
        if let Some(id) = choice.server_id { body["serverId"] = id.into(); }
        if let Some(id) = choice.profile_id { body["profileId"] = id.into(); }
        if let Some(folder) = choice.root_folder.as_deref().map(str::trim).filter(|folder| !folder.is_empty()) { body["rootFolder"] = folder.into(); }
        if choice.is_4k { body["is4k"] = true.into(); }
        if let Some(tags) = &choice.tags { body["tags"] = tags.as_slice().into(); }

        let answer = self.change(Request::post(self.url("request", &[]), Vec::new()).json(&body)).map_err(creation_error)?;
        let created = object(answer.json().unwrap_or_default())?;
        let id = created["id"].as_i64();
        // Seerr answers 202 with only a message when nothing was left to request.
        if id.is_none() && created["message"].is_string() { return Err(RequestError::NoSeasonsAvailable); }
        Ok(Created {
            backend: RequestBackend::Seerr,
            request_id: id.map(|id| id.to_string()).unwrap_or_default(),
            state: match map::int(&created, "status") { Some(1) => "pending", Some(2) => "approved", _ => "" }.into(),
        })
    }

    pub fn discover_row(&self, key: &str, page: i32) -> Result<DiscoverRow> {
        use RequestMediaType::{Movie, Tv};
        let (path, query, media_type): (_, Query<'_>, _) = match key {
            "trending" => ("discover/trending", &[("mediaType", "all"), ("timeWindow", "week")], None),
            "popular_movies" => ("discover/movies", &[("sortBy", "popularity.desc")], Some(Movie)),
            "upcoming_movies" => ("discover/movies/upcoming", &[], Some(Movie)),
            "popular_series" => ("discover/tv", &[("sortBy", "popularity.desc")], Some(Tv)),
            "upcoming_series" => ("discover/tv/upcoming", &[], Some(Tv)),
            _ => return Err(RequestError::InvalidTarget),
        };
        let page = page.max(1).to_string();
        let row = self.page(path, &[query, &[("page", page.as_str())]].concat(), media_type)?;
        let title = ROWS.iter().find(|(row, _)| *row == key).map_or("", |(_, title)| title);
        Ok(DiscoverRow { key: key.into(), title: title.into(), ..row })
    }

    /// Discover's first page: every row with titles.
    pub(crate) fn discover(&self) -> Result<Vec<DiscoverRow>> {
        let rows: Vec<_> = side_by_side(&ROWS, ROWS.len(), |(key, _)| self.discover_row(key, 1));
        // One bad row leaves a gap. When all fail, the first says why.
        if rows.iter().all(|row| row.is_err()) { return rows.into_iter().collect(); }
        let rows: Vec<_> = rows.into_iter().flatten().filter(|row| !row.items.is_empty()).collect();
        if rows.is_empty() { Err(RequestError::NoDiscoverRows) } else { Ok(rows) }
    }

    /// TMDB's movie and series genres by name, movie genres first. Fails only when there are none.
    pub fn genres(&self) -> Result<Vec<BrowseEntry>> {
        let mut entries: Vec<BrowseEntry> = Vec::new();
        let mut failure = None;
        for (media_type, genres) in side_by_side(RequestMediaType::ALL, 2, |media_type| (*media_type, self.get(&format!("genres/{media_type}"), &[]))) {
            let genres = genres.unwrap_or_else(|error| { failure = Some(error); Value::Null });
            for genre in genres.as_array().into_iter().flatten() {
                let (name, Some(id)) = (map::text(genre, "name"), map::int(genre, "id").filter(|id| *id >= 0)) else { continue };
                if name.is_empty() { continue; }
                let at = entries.iter().position(|entry| entry.name == name).unwrap_or_else(|| {
                    entries.push(BrowseEntry { kind: BrowseKind::Genre, id: name.clone(), name, logo_url: String::new(), movie_id: None, tv_id: None });
                    entries.len() - 1
                });
                let entry = &mut entries[at];
                *match media_type { RequestMediaType::Movie => &mut entry.movie_id, RequestMediaType::Tv => &mut entry.tv_id } = Some(id.to_string());
            }
        }
        match failure { Some(error) if entries.is_empty() => Err(error), _ => Ok(entries) }
    }

    /// `today` bounds "Newest", which would start with announcements otherwise.
    pub fn browse_genre(&self, genre: i32, media_type: RequestMediaType, sort: BrowseSort, page: i32, today: Date) -> Result<DiscoverRow> {
        let movie = media_type == RequestMediaType::Movie;
        let (genre, page, today) = (genre.to_string(), page.max(1).to_string(), today.to_string());
        let sorting: Query<'_> = match sort {
            BrowseSort::Popularity => &[("sortBy", "popularity.desc")],
            BrowseSort::VoteAverage => &[("sortBy", "vote_average.desc"), ("voteCountGte", MIN_VOTES)],
            BrowseSort::ReleaseDate if movie => &[("sortBy", "primary_release_date.desc"), ("primaryReleaseDateLte", &today)],
            BrowseSort::ReleaseDate => &[("sortBy", "first_air_date.desc"), ("firstAirDateLte", &today)],
        };
        let query = [&[("genre", genre.as_str()), ("page", page.as_str())][..], sorting].concat();
        self.page(if movie { "discover/movies" } else { "discover/tv" }, &query, Some(media_type))
    }

    /// The server's newest requests, by anyone. A request whose title cannot be read is left out.
    pub fn requests(&self, count: i32) -> Result<Vec<RequestItem>> {
        let body = self.get("request", &[("take", &count.clamp(1, 50).to_string()), ("skip", "0"), ("filter", "all"), ("sort", "added")])?;
        let requests = body["results"].as_array().ok_or_else(|| invalid("the request list has no results"))?;
        Ok(side_by_side(requests, PARALLEL_TITLES, |request| {
            let (media_type, tmdb_id) = map::requested_title(request)?;
            let details = self.get(&format!("{media_type}/{tmdb_id}"), &[]).ok()?;
            Some(map::request(request, map::title(&details, media_type)?))
        }).into_iter().flatten().collect())
    }

    /// Withdraws a request. Sent once.
    pub fn cancel(&self, request_id: i64) -> Result<()> {
        if request_id <= 0 { return Err(RequestError::InvalidTarget); }
        self.change(Request::delete(self.url(&format!("request/{request_id}"), &[]))).map(drop).map_err(|error| match refusal(&error) {
            Some(message) if error.status == Some(403) => RequestError::PermissionDenied(message),
            _ => failure(error),
        })
    }

    fn page(&self, path: &str, query: Query<'_>, media_type: Option<RequestMediaType>) -> Result<DiscoverRow> {
        let body = self.get(path, query)?;
        if !body["results"].is_array() { return Err(invalid("a page without results")); }
        Ok(map::page(&body, media_type))
    }

    fn get(&self, path: &str, query: Query<'_>) -> Result<Value> {
        let request = Request::get(self.url(path, query));
        self.send(request, &self.cancel).map_err(failure)?.json().map_err(|_| invalid("not JSON"))
    }

    fn change(&self, request: Request) -> std::result::Result<Response, Box<HttpError>> { self.send(request, &CancelToken::new()) }

    fn send(&self, request: Request, cancel: &CancelToken) -> std::result::Result<Response, Box<HttpError>> {
        let request = request.header("Content-Type", "application/json").header("X-Api-Key", &self.key);
        // The default options neither retry nor renew a sign-in.
        self.transport.send_with(&RequestOptions::default().attempt_timeout(TIMEOUT), cancel, || Some(request.clone())).map_err(Box::new)
    }

    fn url(&self, path: &str, query: Query<'_>) -> String {
        let mut url = format!("{}/api/v1/{path}", self.address);
        for (at, (key, value)) in query.iter().enumerate() {
            url.push(if at == 0 { '?' } else { '&' });
            url.push_str(key);
            url.push('=');
            // Seerr refuses reserved characters in a query, and reads `+` as itself.
            for byte in value.bytes() {
                if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) { url.push(byte.into()); } else { url.push_str(&format!("%{byte:02X}")); }
            }
        }
        url
    }
}

fn service(media_type: RequestMediaType) -> &'static str {
    match media_type { RequestMediaType::Movie => "service/radarr", RequestMediaType::Tv => "service/sonarr" }
}

/// Seerr marks one default server for each quality.
fn default_server(servers: &[SeerrServer], is_4k: bool) -> Option<&SeerrServer> {
    let of_quality = || servers.iter().filter(|server| server.is_4k == is_4k);
    let fitting = of_quality().find(|server| server.is_default).or_else(|| of_quality().next());
    // An ordinary request may still go to a server that only does 4K; Seerr decides.
    if is_4k { fitting } else { fitting.or(servers.first()) }
}

fn valid_title(tmdb_id: i64) -> Result<()> { if tmdb_id > 0 { Ok(()) } else { Err(RequestError::InvalidTarget) } }

fn object(value: Value) -> Result<Value> { if value.is_object() { Ok(value) } else { Err(invalid("not an object")) } }

fn invalid(what: &str) -> RequestError { RequestError::InvalidResponse(format!("Seerr: {what}")) }

/// Seerr's own explanation. Its access check answers with `error` instead, which means the key.
fn refusal(error: &HttpError) -> Option<String> {
    let body: Value = serde_json::from_slice(&error.body).ok()?;
    body["message"].as_str().map(str::trim).filter(|message| !message.is_empty()).map(|message| message.chars().take(300).collect())
}

fn failure(error: Box<HttpError>) -> RequestError {
    let refusal = refusal(&error);
    if error.status == Some(401) || (error.status == Some(403) && refusal.is_none()) { return RequestError::ApiKeyRejected; }
    let mut error = Box::new(NetworkError::from(*error));
    if let Some(message) = refusal { error.user_message = message; }
    RequestError::Failed(error)
}

fn creation_error(error: Box<HttpError>) -> RequestError {
    match (error.status, refusal(&error)) {
        (Some(403), Some(message)) if message.contains("Quota") => RequestError::QuotaExceeded(message),
        (Some(403), Some(message)) if message.contains("listed") => RequestError::Blocklisted,
        (Some(403), Some(message)) => RequestError::PermissionDenied(message),
        (Some(409), _) => RequestError::AlreadyRequested,
        _ => failure(error),
    }
}

/// Runs `work` on every item, at most `limit` at a time, and keeps the order.
fn side_by_side<T: Sync, R: Send>(items: &[T], limit: usize, work: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let results: Vec<_> = items.iter().map(|_| Mutex::new(None)).collect();
    let next = AtomicUsize::new(0);
    let run = || while let Some((item, slot)) = { let at = next.fetch_add(1, Ordering::Relaxed); items.get(at).zip(results.get(at)) } {
        *slot.lock().unwrap() = Some(work(item));
    };
    std::thread::scope(|scope| {
        for _ in 1..limit.min(items.len()) { scope.spawn(run); }
        run();
    });
    results.into_iter().filter_map(|slot| slot.into_inner().unwrap()).collect()
}

#[cfg(test)]
mod tests;
