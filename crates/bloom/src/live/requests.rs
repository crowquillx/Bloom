//! Titles a server lacks: Discover, search and similar ones to ask for, and the requests
//! themselves. A Seerr answers when one is set up, else a Silo server that takes requests.

use super::pictures::Picture;
use super::{Answer, Live, Reader, WAKE, convert};
use crate::app::{Bloom, Page, Visit};
use crate::demo;
use crate::id::Id;
use crate::library::{Art, Brand, Discovery, Kind, Library, Offer, Title};
use crate::screens::discover::{Browse, Paging};
use crate::screens::request::{Options, Pick, Request};
use crate::theme::BRANDS;
use crate::ui::page::Reading;
use bloom_config::Config;
use bloom_http::{CancelToken, HttpTransport, RequestOptions, RetrySafety, UnauthorizedPolicy};
use bloom_images::ImageSource;
use bloom_models::provider::{CatalogParseError, CatalogProvider, ProviderAdapter, ProviderCapability, ProviderCatalogContext, ProviderCatalogOperation, ProviderCatalogRequest, ProviderCatalogResponse, ProviderCatalogRetrySafety, UnsupportedOperation};
use bloom_models::requests::{DiscoverRow, DiscoveryItem, LayoutRow, RequestBackend, RequestItem, RequestMediaType};
use bloom_models::{Headers, NetworkError, NetworkErrorKind};
use bloom_requests::{ActiveConnection, BrowseEntry, BrowseGroup, MediaRequests, NewRequest, Preparation, ProviderAnswer, RequestError, Seasons, SeerrChoice, ServerOptions, Viewer, not_requestable_text, status_label};
use bloom_rt::Executor;
use bloom_services::{Auth, ConnectionRequests, ServiceError};
use rune::Tx;
use std::sync::Arc;
use std::thread;

const POSTER: (u32, u32) = (342, 513);
const BACKDROP: (u32, u32) = (1280, 720);
const LOGO: (u32, u32) = (500, 200);

// The way to the server

/// The catalog of a provider that is kept whole.
struct Catalog(Arc<dyn ProviderAdapter>);

impl CatalogProvider for Catalog {
    fn create_request(&self, operation: ProviderCatalogOperation, context: &ProviderCatalogContext) -> Result<ProviderCatalogRequest, UnsupportedOperation> { self.0.catalog_provider().create_request(operation, context) }
    fn parse_response(&self, operation: ProviderCatalogOperation, body: &[u8], headers: &Headers) -> Result<ProviderCatalogResponse, CatalogParseError> { self.0.catalog_provider().parse_response(operation, body, headers) }
}

struct Connection { auth: Auth, adapters: Vec<Arc<dyn ProviderAdapter>> }

impl ActiveConnection for Connection {
    fn viewer(&self) -> Option<Viewer> {
        let session = self.auth.active().ok()?;
        if !session.supports(ProviderCapability::MediaRequests) { return None; }
        let connection = session.connection();
        let adapter = self.adapters.iter().find(|adapter| adapter.provider_kind() == connection.provider_kind)?.clone();
        Some(Viewer { connection_id: connection.connection_id, user_id: connection.account_id, profile_id: connection.profile_id, server_name: connection.server_name, catalog: Arc::new(Catalog(adapter)) })
    }

    fn send(&self, viewer: &Viewer, request: &ProviderCatalogRequest, cancel: &CancelToken) -> Result<ProviderAnswer, Box<NetworkError>> {
        let gone = || Box::new(NetworkError::transport(NetworkErrorKind::Canceled, request.relative_endpoint.clone()));
        let identity = self.auth.identity(Some(&viewer.connection_id)).filter(|now| now.account_id == viewer.user_id && now.profile_id == viewer.profile_id).ok_or_else(gone)?;
        let safety = match request.retry_safety { ProviderCatalogRetrySafety::Idempotent => RetrySafety::Idempotent, ProviderCatalogRetrySafety::Never => RetrySafety::Never };
        let options = RequestOptions { safety, ..RequestOptions::default() }.unauthorized(UnauthorizedPolicy::ExpireSession);
        match self.auth.send_as(&identity, &options, cancel, &request.clone().into()) {
            Ok(answer) => Ok(ProviderAnswer { headers: answer.headers.iter().collect(), body: answer.body }),
            Err(ServiceError::Request(error)) => Err(error),
            Err(_) => Err(gone()),
        }
    }
}

/// Seerr gets a transport of its own: it must never see a server's session.
pub fn start(config: &Config, auth: &Auth, transport: HttpTransport, post: &super::Post) -> Arc<MediaRequests> {
    let connection = Connection { auth: auth.clone(), adapters: bloom_services::adapters() };
    let requests = Arc::new(MediaRequests::new(config.clone(), Arc::new(connection), transport, Executor::new("bloom-requests", 2)));
    // A Seerr that is set up is known already.
    post.send(changed);
    let changes = post.clone();
    requests.changed().subscribe(move |()| { changes.send(changed); WAKE.notify(); }).forever();
    requests
}

/// Someone signed in or out.
pub fn viewer_changed(s: &Bloom) { if let Some(Live { reader, .. }) = &s.live { reader.requests.viewer_changed(); } }

/// Another backend, or none: what the last one showed goes.
pub(crate) fn changed(s: &mut Bloom, tx: &mut Tx) {
    let Some(live) = &s.live else { return };
    s.offers = live.reader.requests.availability();
    (s.library.discover, s.search.found.offers, s.spot) = (Vec::new(), Vec::new(), None);
    if s.request.is_some() { crate::screens::request::close(s, tx); }
    let gone = s.offers.backend.is_none();
    let here = matches!(s.page, Page::Discover | Page::Browse(..));
    // Back must not lead to what the last one showed: its categories are gone, and its rows are read anew.
    s.back.retain(|left| match left.page { Page::Browse(..) => false, Page::Discover => !gone && !here, _ => true });
    s.stale.insert(Page::Discover);
    if !here { if s.page == Page::Search { crate::screens::search::run(s); } return; }
    if gone { s.back.clear(); }
    s.page = if gone { Page::Home } else { Page::Discover };
    s.load(s.page, tx);
    s.enter_page(tx);
}

/// Asks the backend. What a switch of account or backend overtook has nobody waiting for it.
fn ask<T: Send + 'static>(s: &mut Bloom, slot: &str, work: impl FnOnce(&MediaRequests) -> Result<T, RequestError> + Send + 'static, show: impl FnOnce(&mut Bloom, &mut Tx, Result<T, String>) + Send + 'static) {
    s.ask_for(slot, move |reader, answer| {
        let result = match work(&reader.requests) { Err(RequestError::Abandoned) => return, result => result.map_err(|error| error.to_string()) };
        answer.send(move |s, tx| show(s, tx, result));
    });
}

// What is found

fn picture(url: &str, size: (u32, u32)) -> Option<Art> { (!url.is_empty()).then(|| Art::Remote(Picture::new(ImageSource::Url(url.to_owned()), size))) }

fn label(status: &str) -> String { status_label(&status.into()).to_owned() }

fn title(item: &DiscoveryItem) -> Title {
    Title {
        id: Id::new("", &item.item_id()), name: item.name.clone(), kind: if item.request_media_type == RequestMediaType::Movie { Kind::Movie } else { Kind::Series },
        years: if item.production_year > 0 { item.production_year.to_string() } else { String::new() }, overview: item.overview.clone(),
        poster: picture(&item.image_url, POSTER), backdrop: picture(&item.backdrop_url, BACKDROP),
        offer: Some(Offer { status: label(item.status.as_str()), ask: Some((item.request_media_type, item.tmdb_id)), owned: item.library_item_id.clone(), mine: None }), ..Title::default()
    }
}

impl Library {
    /// Leaves out what `shown` has already.
    pub fn put_offers(&mut self, items: &[DiscoveryItem], shown: &[Id<Title>]) -> Vec<Id<Title>> {
        let mut new = Vec::new();
        for item in items { let at = self.keep(title(item)); if !shown.contains(&at) && !new.contains(&at) { new.push(at); } }
        new
    }

    /// A card for each request, as one title can have several.
    fn put_request(&mut self, item: &RequestItem) -> Id<Title> {
        let mut title = title(&item.item);
        title.id = Id::new("", &format!("{}#{}", title.id.id(), item.request_id));
        if let Some(offer) = &mut title.offer {
            offer.mine = Some((item.request_id.clone(), item.can_cancel));
            if offer.status.is_empty() { offer.status = label(&item.request_state); }
        }
        self.keep(title)
    }
}

// Discover

/// The shelf of one's own requests, which comes first, also while it is empty.
const MINE: &str = "mine";

pub fn discover(s: &mut Bloom) {
    let Some(live) = &s.live else { return };
    live.reader.requests.refresh_availability();
    if s.offers.backend.is_none() { return; }
    if s.library.discover.is_empty() { s.reading.insert(Page::Discover, Reading::Busy); }
    s.ask_for("discover", |reader, answer| thread::scope(|scope| {
        scope.spawn(|| {
            let groups = reader.requests.browse_categories();
            answer.send(move |s, tx| categories(s, groups, tx));
        });
        let mine = scope.spawn(|| reader.requests.my_requests().unwrap_or_default());
        let rows = reader.requests.discover();
        let mine = mine.join().unwrap_or_default();
        answer.send(move |s, tx| shelves(s, &mine, rows, tx));
    }));
}

fn shelves(s: &mut Bloom, mine: &[RequestItem], rows: Result<Vec<LayoutRow>, RequestError>, tx: &mut Tx) {
    if rows == Err(RequestError::Abandoned) { return; }
    s.reading.remove(&Page::Discover);
    s.library.discover = vec![requests_shelf(s, mine)];
    match rows {
        Ok(rows) => for row in rows {
            let shelf = match row {
                LayoutRow::Titles(row) => Discovery { items: s.library.put_offers(&row.items, &[]), paging: Paging::after(&row), id: Id::new("", &row.key), title: row.title, ..Discovery::default() },
                LayoutRow::Brands { key, title, browse_kind } => Discovery { id: Id::new("", &key), title, kind: Some(browse_kind), ..Discovery::default() },
            };
            s.library.discover.push(shelf);
        },
        // The categories may still come.
        Err(error) => if mine.is_empty() && s.browsing.is_empty() { s.failed_with(Page::Discover, &error.to_string(), tx); },
    }
    fill(s);
}

fn requests_shelf(s: &mut Bloom, mine: &[RequestItem]) -> Discovery {
    let title = if s.offers.backend == Some(RequestBackend::Seerr) { "Recent requests" } else { "My requests" };
    Discovery { id: Id::new("", MINE), title: title.into(), items: mine.iter().map(|item| s.library.put_request(item)).collect(), ..Discovery::default() }
}

fn categories(s: &mut Bloom, groups: Result<Vec<BrowseGroup>, RequestError>, tx: &mut Tx) {
    let groups = match groups { Ok(groups) => groups, Err(error) => { if !matches!(error, RequestError::Abandoned) { log::warn!(target: "bloom.requests", "Categories could not be read: {error}"); } return } };
    s.browsing = groups.into_iter().map(|group| (group.kind, group.title.to_owned(), group.items.into_iter().map(brand).collect())).collect();
    fill(s);
    if matches!(s.reading.get(&Page::Discover), Some(Reading::Failed(_))) && !s.browsing.is_empty() {
        s.reading.remove(&Page::Discover);
        if s.page == Page::Discover && s.on_page() { s.enter_page(tx); }
    }
}

fn brand(entry: BrowseEntry) -> Brand {
    let pick = entry.name.bytes().fold(7_usize, |sum, byte| sum.wrapping_mul(31).wrapping_add(byte.into()));
    Brand { colors: entry.logo_url.is_empty().then(|| BRANDS[pick % BRANDS.len()]), logo: picture(&entry.logo_url, LOGO), id: Id::new("", &entry.id), name: entry.name, kind: Some(entry.kind), movies: entry.movie_id, series: entry.tv_id }
}

/// Puts the categories where the page has a place for them.
fn fill(Visit { library, browsing: groups, reading, .. }: &mut Visit) {
    let shelves = &mut library.discover;
    // The rows failed, or have not come yet: the categories stand alone.
    if shelves.len() == 1 && matches!(reading.get(&Page::Discover), Some(Reading::Failed(_)) | None) {
        for (kind, title, _) in groups.iter() { shelves.push(Discovery { id: Id::new("", &format!("browse:{kind}")), title: title.clone(), kind: Some(*kind), ..Discovery::default() }); }
    }
    for shelf in shelves.iter_mut() {
        let Some((_, title, brands)) = shelf.kind.and_then(|kind| groups.iter().find(|group| group.0 == kind)) else { continue };
        if shelf.title.is_empty() { shelf.title.clone_from(title); }
        shelf.brands.clone_from(brands);
    }
}

/// Reads the next titles of a shelf.
pub fn more(s: &mut Bloom, id: Id<Discovery>) {
    let Some(page) = s.library.discover.iter_mut().find(|shelf| shelf.id == id).and_then(|shelf| shelf.paging.begin()) else { return };
    ask(s, &format!("discover-{id}"), move |requests| requests.discover_row(id.id(), page), move |s, _, result| {
        let Some(at) = s.library.discover.iter().position(|shelf| shelf.id == id) else { return };
        let Ok(row) = result else { s.library.discover[at].paging.failed(); return };
        let shown = s.library.discover[at].items.clone();
        let new = s.library.put_offers(&row.items, &shown);
        let again = s.library.discover[at].paging.read(new.len(), &row);
        s.library.discover[at].items.extend(new);
        if again { more(s, id); }
    });
}

/// Reads a category's titles, from the start or on from those shown.
pub fn browse(s: &mut Bloom, on: bool) {
    if s.live.is_none() { return demo::browse(s); }
    let page = s.page;
    let Page::Browse(shelf, brand) = page else { return };
    let Some(brand) = s.library.discover.iter().find(|one| one.id == shelf).and_then(|shelf| shelf.brands.iter().find(|one| one.id == brand)) else { return };
    let series = brand.series.is_some() && (brand.movies.is_none() || s.browse.series);
    let (Some(kind), Some(id)) = (brand.kind, if series { &brand.series } else { &brand.movies }.clone()) else { return };
    if !on { s.browse = Browse { series: s.browse.series, sort: s.browse.sort, paging: Paging::start(), ..Browse::default() }; s.reading.insert(page, Reading::Busy); }
    let Some(from) = s.browse.paging.begin() else { return };
    let sort = s.browse.sort;
    ask(s, "browse", move |requests| requests.browse(kind, &id, if series { RequestMediaType::Tv } else { RequestMediaType::Movie }, sort, from), move |s, tx, result| browsed(s, tx, page, on, result));
}

/// The titles of a category's page, also when something was opened from it meanwhile.
fn browse_of(s: &mut Bloom, page: Page) -> Option<&mut Browse> { if s.page == page { Some(&mut s.browse) } else { s.back.iter_mut().rev().find(|left| left.page == page).map(|left| &mut left.browse) } }

fn browsed(s: &mut Bloom, tx: &mut Tx, page: Page, on: bool, result: Result<DiscoverRow, String>) {
    let Some(browse) = browse_of(s, page) else { return };
    let row = match result { Ok(row) => row, Err(reason) => { browse.paging.failed(); if !on { s.failed_with(page, &reason, tx); } return } };
    let shown = browse.items.clone();
    s.reading.remove(&page);
    let new = s.library.put_offers(&row.items, &shown);
    let Some(browse) = browse_of(s, page) else { return };
    // The next page is read when this one is on screen.
    if browse.paging.read(new.len(), &row) { browse.near.set(true); WAKE.notify(); }
    browse.items.extend(new);
}

/// Titles to ask for that match a search, or are like one the library has.
pub fn search(reader: &Reader, answer: &Answer, term: &str) {
    // What was found for another word must not stay when this one fails.
    let items = match reader.requests.search(term) { Err(RequestError::Abandoned) => return, result => result.unwrap_or_default() };
    answer.send(move |s, _| s.search.found.offers = s.library.put_offers(&items, &[]));
}

pub fn similar(s: &mut Bloom, at: Id<Title>) {
    if s.offers.backend.is_none() || s.library.titles[at].kind != Kind::Series { return; }
    let Some(tmdb) = s.library.titles[at].item.as_ref().and_then(|item| convert::tmdb(item)) else { return };
    ask(s, &format!("ask-{at}"), move |requests| requests.similar(RequestMediaType::Tv, tmdb), move |s, _, result| {
        let Ok(items) = result else { return };
        let list = s.library.put_offers(&items, &[]);
        s.library.details.entry(at).or_default().requests = list;
    });
}

// One title's request

fn asked(s: &Bloom) -> Option<(Id<Title>, RequestMediaType, i64)> {
    let title = s.request.as_ref()?.title;
    let (media, tmdb) = s.library.titles[title].offer.as_ref()?.ask?;
    Some((title, media, tmdb))
}

fn pick<T>(items: Vec<T>, each: impl Fn(T) -> (String, String), chosen: Option<String>) -> Pick {
    let options: Vec<(String, String)> = items.into_iter().map(each).collect();
    Pick { at: options.iter().position(|option| Some(&option.0) == chosen.as_ref()).unwrap_or(0), options }
}

fn free_space(bytes: u64) -> String { let gb = bytes as f64 / f64::from(1 << 30); if gb >= 1024.0 { format!("{:.1} TB free", gb / 1024.0) } else { format!("{gb:.0} GB free") } }

fn routes(options: &mut Options, server: ServerOptions) {
    options.profile = pick(server.profiles, |profile| (profile.id.to_string(), profile.name), server.default_profile.map(|id| id.to_string()));
    options.folder = pick(server.root_folders, |folder| (folder.path.clone(), match folder.free_bytes { Some(free) => format!("{} · {}", folder.path, free_space(free)), None => folder.path }), server.default_folder);
}

/// Seasons are numbers that count up from 1.
fn seasons(list: Vec<i32>) -> Vec<u32> { list.into_iter().filter_map(|season| u32::try_from(season).ok()).collect() }

fn choices(preparation: Preparation) -> Options {
    match preparation {
        Preparation::Seerr(seerr) => {
            let chosen = Some(seerr.selected.server_id.to_string());
            let mut options = Options { server: pick(seerr.servers, |server| (server.id.to_string(), if server.is_4k { format!("{} · 4K", server.name) } else { server.name }), chosen), seasons: (1..=u32::try_from(seerr.season_count).unwrap_or(0)).collect(), ..Options::default() };
            routes(&mut options, seerr.selected);
            options
        }
        Preparation::Silo(silo) => Options {
            seasons: seasons(silo.open_seasons()), covered: seasons(silo.covered_seasons()), only_missing: true,
            refused: (!silo.is_requestable()).then(|| not_requestable_text(&silo.detail.not_requestable_reason).to_owned()),
            following: silo.can_follow().then_some(silo.detail.following), watchlist: silo.can_watchlist().then_some(silo.detail.in_watchlist), watchlist_requests: silo.watchlisting_requests(),
            withdraw: silo.withdrawable_request().map(str::to_owned), ..Options::default()
        },
    }
}

/// Reads what can be chosen for the open request.
pub fn prepare(s: &mut Bloom, tx: &mut Tx) {
    if s.live.is_none() { return demo::prepare_request(s, tx); }
    let Some((title, media, tmdb)) = asked(s) else { return };
    let name = s.library.titles[title].name.clone();
    let mine = s.library.titles[title].offer.as_ref().and_then(|offer| offer.mine.clone()).filter(|mine| mine.1).map(|mine| mine.0);
    ask(s, "request", move |requests| requests.prepare(media, tmdb, &name), move |s, tx, result| {
        let Some(request) = s.visit.request.as_mut().filter(|request| request.title == title) else { return };
        let mut options = result.map(choices).unwrap_or_else(|reason| Options { refused: Some(reason), ..Options::default() });
        if mine.is_some() { options.withdraw = mine; }
        // Seerr leaves it to the asker to see that a movie is on its way.
        let status = s.visit.library.titles[title].offer.as_ref().map_or("", |offer| offer.status.as_str());
        if media == RequestMediaType::Movie && options.refused.is_none() && matches!(status, "Pending" | "Approved" | "Processing" | "Available") { options.refused = Some(not_requestable_text(if status == "Available" { "already_available" } else { "already_requested" }).to_owned()); }
        request.options = Some(options);
        crate::screens::request::ready(s, tx);
    });
}

/// Another Seerr server has other profiles and folders.
pub fn server(s: &mut Bloom, at: usize) {
    let Some((title, media, _)) = asked(s) else { return };
    let Some(id) = s.request.as_ref().and_then(|request| request.options.as_ref()?.server.options.get(at)?.0.parse().ok()) else { return };
    if let Some(request) = &mut s.request { request.busy = true; }
    ask(s, "request-server", move |requests| requests.seerr().ok_or(RequestError::Unavailable)??.server_options(media, id), move |s, _, result| {
        let Some(request) = s.request.as_mut().filter(|request| request.title == title) else { return };
        request.busy = false;
        match (result, &mut request.options) { (Ok(server), Some(options)) => routes(options, server), (Err(reason), _) => request.said = Some((reason, true)), _ => {} }
    });
}

pub fn send(s: &mut Bloom, tx: &mut Tx) {
    if s.live.is_none() { return demo::send_request(s, tx); }
    let (Some((title, media, tmdb)), Some(request)) = (asked(s), &mut s.request) else { return };
    let Request { options: Some(options), all_seasons, chosen, busy, said, .. } = request else { return };
    let number = |pick: &Pick| pick.options.get(pick.at).and_then(|option| option.0.parse().ok());
    let new = NewRequest {
        seasons: if *all_seasons || options.seasons.is_empty() { Seasons::All } else { Seasons::Chosen(chosen.iter().filter_map(|season| i32::try_from(*season).ok()).collect()) },
        seerr: SeerrChoice { server_id: number(&options.server), profile_id: number(&options.profile), root_folder: options.folder.options.get(options.folder.at).map(|folder| folder.0.clone()), ..SeerrChoice::default() },
        ..NewRequest::new(media, tmdb)
    };
    (*busy, *said) = (true, None);
    ask(s, "request-send", move |requests| requests.create(&new), move |s, tx, result| match result {
        Ok(created) => {
            let state = if created.state.is_empty() { "pending" } else { &created.state };
            mark(s, media, tmdb, &label(state));
            done(s, title, match state { "pending" => "Request sent. It's waiting for approval.", "approved" => "Request sent and approved.", _ => "Request sent." }, tx);
        }
        Err(reason) => failed(s, title, reason, tx),
    });
}

pub fn withdraw(s: &mut Bloom) {
    let Some((title, media, tmdb)) = asked(s) else { return };
    let Some(id) = s.request.as_ref().and_then(|request| request.options.as_ref()?.withdraw.clone()) else { return };
    if let Some(request) = &mut s.request { (request.busy, request.said) = (true, None); }
    ask(s, "request-send", move |requests| requests.cancel(&id, media, tmdb), move |s, tx, result| match result {
        Ok(()) => { mark(s, media, tmdb, ""); done(s, title, "Request withdrawn.", tx); }
        Err(reason) => failed(s, title, reason, tx),
    });
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Keep { Following, Watchlist }

/// Changes at once and goes back if the server refuses.
pub fn keep(s: &mut Bloom, what: Keep, on: bool) {
    let Some((title, media, tmdb)) = asked(s) else { return };
    let requests = s.request.as_ref().and_then(|request| request.options.as_ref()).is_some_and(|options| options.watchlist_requests);
    ask(s, if what == Keep::Following { "request-follow" } else { "request-watchlist" }, move |requests| if what == Keep::Following { requests.set_following(media, tmdb, on) } else { requests.set_watchlisted(media, tmdb, on) }, move |s, tx, result| {
        // It may have been requested by that.
        if result.is_ok() && what == Keep::Watchlist && on && requests { mine(s); if s.request.as_ref().is_some_and(|request| request.title == title) { prepare(s, tx); } }
        let Err(reason) = result else { return };
        let Some(request) = s.request.as_mut().filter(|request| request.title == title) else { return s.toast(&reason, tx) };
        if let Some(options) = &mut request.options { *(if what == Keep::Following { &mut options.following } else { &mut options.watchlist }) = Some(!on); }
        request.said = Some((reason, true));
    });
}

fn done(s: &mut Bloom, title: Id<Title>, said: &str, tx: &mut Tx) {
    if s.request.as_ref().is_some_and(|request| request.title == title) { crate::screens::request::close(s, tx); }
    s.toast(said, tx);
    mine(s);
}

fn failed(s: &mut Bloom, title: Id<Title>, reason: String, tx: &mut Tx) {
    match s.request.as_mut().filter(|request| request.title == title) { Some(request) => (request.busy, request.said) = (false, Some((reason, true))), None => s.toast(&reason, tx) }
}

/// Every card of the title says how its request stands.
fn mark(s: &mut Bloom, media: RequestMediaType, tmdb: i64, status: &str) {
    for offer in s.library.titles.iter_mut().filter_map(|title| title.offer.as_mut()).filter(|offer| offer.ask == Some((media, tmdb))) { status.clone_into(&mut offer.status); }
}

/// Reads the list of requests again.
fn mine(s: &mut Bloom) {
    if s.library.discover.is_empty() { return; }
    ask(s, "requests", MediaRequests::my_requests, |s, tx, result| {
        let Ok(list) = result else { return };
        let shelf = requests_shelf(s, &list);
        if let Some(old) = s.library.discover.iter_mut().find(|known| known.id == shelf.id) { *old = shelf; }
        // The card of a withdrawn request is gone.
        if s.page == Page::Discover && s.on_page() && !s.rows().iter().any(|row| row.keys.contains(&s.focused)) { s.enter_page(tx); }
    });
}


#[cfg(test)]
mod tests {
    use super::*;
    use bloom_models::requests::{RequestDetail, RequestFeatures, RequestSeason};
    use bloom_requests::{QualityProfile, RootFolder, SeerrOptions, SeerrServer, SiloOptions};

    fn item(tmdb: i64) -> DiscoveryItem { DiscoveryItem { name: format!("Title {tmdb}"), ..DiscoveryItem::new(RequestBackend::Silo, RequestMediaType::Tv, tmdb) } }

    #[test]
    fn titles_that_come_after_the_page_was_left_wait_for_the_way_back() {
        let mut rt = crate::tests::start("home-tv", crate::tests::TV);
        let page = Page::Browse(Id::new("", "genres"), Id::new("", "mystery"));
        let left = |s: &mut Bloom| {
            let mut left = crate::app::Left::page(page, "");
            left.browse.paging = Paging::start();
            left.browse.paging.begin();
            s.back = vec![left];
            s.reading.insert(page, Reading::Busy);
        };
        rt.update(|s, tx| {
            left(s);
            browsed(s, tx, page, false, Ok(DiscoverRow { page: 1, has_more: true, items: vec![item(1), item(2)], ..DiscoverRow::default() }));
            s.restore();
            assert_eq!((s.browse.items.len(), s.reading.contains_key(&page), s.browse.paging.begin()), (2, false, Some(2)));
            left(s);
            browsed(s, tx, page, false, Err("No.".into()));
            assert_eq!(s.reading.get(&page), Some(&Reading::Failed("No.".into())), "it says why, and can be asked again");
        });
    }

    #[test]
    fn a_title_is_kept_once_and_each_request_for_it_has_a_card() {
        let mut library = Library::default();
        let first = library.put_offers(&[item(1), item(2), item(1)], &[]);
        assert_eq!(first.len(), 2);
        assert!(library.put_offers(&[item(2)], &first).is_empty());
        let request = |id: &str| RequestItem { item: item(1), request_id: id.into(), request_state: "approved".into(), requested_seasons: Vec::new(), created_at: String::new(), can_cancel: true };
        let cards = [library.put_request(&request("a")), library.put_request(&request("b"))];
        assert!(cards[0] != cards[1] && !first.contains(&cards[0]));
        let offer = library.titles[cards[1]].offer.clone().unwrap();
        assert_eq!((offer.status.as_str(), offer.mine), ("Approved", Some(("b".into(), true))));
    }

    #[test]
    fn a_silo_server_says_what_is_left_to_ask_for() {
        let season = |season_number, requested| RequestSeason { season_number, requested, ..RequestSeason::default() };
        let detail = RequestDetail {
            item: DiscoveryItem { requestable: Some(false), ..item(1) }, not_requestable_reason: "already_requested".into(), request_state: "pending".into(), requested_by_viewer: true, following: false,
            active_request_id: "r1".into(), in_watchlist: true, seasons: vec![season(1, true), season(2, false)], season_count: 2, recommendations: Vec::new(),
        };
        let features = RequestFeatures { available: true, season_requests_supported: true, follow_supported: true, watchlist_titles_supported: true, ..RequestFeatures::default() };
        let options = choices(Preparation::Silo(SiloOptions { detail, features }));
        assert_eq!((options.seasons, options.covered), (vec![2], vec![1]));
        assert_eq!(options.refused.as_deref(), Some("This title has already been requested."));
        assert_eq!((options.following, options.watchlist, options.withdraw.as_deref()), (None, Some(true), Some("r1")), "one's own request needs no following");
    }

    #[test]
    fn seerr_starts_on_its_defaults() {
        let server = |id, is_4k| SeerrServer { id, name: format!("Server {id}"), is_4k, is_default: id == 2 };
        let selected = ServerOptions {
            server_id: 2, profiles: vec![QualityProfile { id: 4, name: "HD".into() }, QualityProfile { id: 5, name: "UHD".into() }], root_folders: vec![RootFolder { id: 1, path: "/a".into(), free_bytes: Some(3 << 40) }, RootFolder { id: 2, path: "/b".into(), free_bytes: None }],
            tags: Vec::new(), default_profile: Some(5), default_folder: Some("/b".into()), default_tags: Vec::new(),
        };
        let options = choices(Preparation::Seerr(SeerrOptions { media_type: RequestMediaType::Tv, tmdb_id: 1, is_4k: false, servers: vec![server(1, true), server(2, false)], selected, season_count: 3 }));
        assert_eq!((options.server.at, options.profile.at, options.folder.at), (1, 1, 1));
        assert_eq!((options.server.options[0].1.as_str(), options.folder.options[0].1.as_str()), ("Server 1 · 4K", "/a · 3.0 TB free"));
        assert_eq!(options.seasons, [1, 2, 3]);
    }
}
