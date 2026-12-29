//! What each page reads from the servers when it opens.

use super::{Answer, Reader, Result, convert, ratings, requests, stored};
use crate::ui::score::Score;
use crate::app::{Bloom, Page, is_library};
use crate::library::{self, Kind, Target, View};
use crate::live::account as signing;
use crate::screens::title::episodes;
use crate::screens::{account, grid, home, libraries as order};
use crate::ui::page::Reading;
use bloom_config::Config;
use bloom_config::config::{HeroSource, Setting};
use bloom_config::sidebar::{SidebarSettings, with_new_libraries};
use bloom_models::provider::ProviderCapability;
use bloom_models::{LibraryKind, LibrarySort, LibraryView, MediaItem, MediaRow, SortOrder};
use bloom_profiles::{CombinedLibrary, SourceState};
use bloom_services::library::{HomeRequest, ItemQuery, Library, TitleMatches};
use bloom_services::ServiceError;
use rune::Tx;
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::Duration;

/// Titles read at a time.
pub const PAGE: usize = 100;
const PEOPLE: i32 = 20;
/// Collections read at a time.
const COLLECTIONS: i32 = 500;
const WALLPAPERS: i32 = 60;
/// Seconds before a list goes on after the server failed.
const PATIENCE: f64 = 10.0;

/// Reads what `page` shows. What is already there stays until the answer comes.
pub fn load(s: &mut Bloom, page: Page) {
    // The server did not answer when Bloom started.
    if s.onboarding.is_none() && page == Page::Home && s.live.as_ref().is_some_and(|live| !live.reader.auth.is_authenticated()) { return signing::restore(s); }
    match page {
        Page::Home => home(s),
        Page::Movies | Page::Series | Page::Library(_) | Page::Combined(_) => library(s),
        Page::Title(at) => title(s, at),
        Page::Episode(at, season, episode) => {
            // Opened from a card, there is only that one episode so far.
            if s.library.details.get(&at).is_none_or(|detail| !detail.whole) { title(s, at); }
            files(s, Target { title: at, episode: Some((season, episode)) });
        }
        Page::Collection(at) => collection(s, at),
        Page::Person(at) => person(s, at),
        Page::Upcoming => upcoming(s),
        Page::History => history(s, false),
        Page::Devices => super::account::devices(s),
        Page::Taste => taste(s),
        Page::Discover => requests::discover(s),
        Page::Browse(..) => requests::browse(s, false),
        Page::Search => crate::screens::search::run(s),
        Page::Settings => super::engine::refresh_outputs(s),
        Page::Player | Page::After => {}
    }
}

/// Reads a page again that is on screen and keeps what it shows meanwhile.
pub fn reload(s: &mut Bloom, page: Page) {
    match page { Page::Home => home(s), Page::Title(at) => title(s, at), Page::Episode(at, ..) => title(s, at), Page::History => history(s, false), Page::Collection(at) => collection(s, at), page if is_library(page) => library(s), _ => {} }
}

/// A setting that says what Home shows was changed.
pub fn setting_changed(s: &mut Bloom, setting: &Setting) {
    use Setting::*;
    let reads = matches!(setting, HeroEnabled | HeroSource | HeroLibraryUnwatchedOnly | HeroLibraryIds | NextUpRewatching | NextUpCutoffDays | HomeFavoritesRow | HomeRecommendations | HomeWatchTonight);
    if matches!(setting, HomeRecommendations | HomeWatchTonight) { s.old_picks = true; }
    if !reads && !matches!(setting, HeroMaxItems | HeroHiddenItemTypes | HeroEpisodeSynopsis | MergeContinueWatching) { return; }
    home::arrange(s);
    if reads && s.page == Page::Home { home(s); } else if reads { s.stale.insert(Page::Home); }
}

// Home

/// Home's shelves as they were read, before the settings arrange them.
#[derive(Default)]
pub struct Shelves { pub next: Vec<usize>, pub latest: Vec<library::Row>, pub rows: Vec<library::Row> }

fn libraries(s: &mut Bloom, views: &[LibraryView]) {
    let known: Vec<(String, usize)> = s.library.views.iter().map(|view| (view.id.clone(), view.total)).collect();
    let views = views.iter().map(|view| View {
        id: view.library_id().into(), connection: view.media.connection_id.clone(), name: view.name.clone(), kind: if view.library_kind == Some(LibraryKind::Series) { Kind::Series } else { Kind::Movie },
        total: known.iter().find(|known| known.0 == view.library_id()).map_or(0, |known| known.1), items: Vec::new(),
    }).collect();
    let first = s.library.views.is_empty();
    order::set(s, views);
    // Someone was faster than the server.
    if first && is_library(s.page) { s.reading.remove(&s.page); library(s); }
}

/// The libraries this space shows, in the order they were put here.
fn ordered(mut views: Vec<LibraryView>, sidebar: &SidebarSettings) -> Vec<LibraryView> {
    let ids: Vec<String> = views.iter().map(|view| view.library_id().to_owned()).collect();
    let order = with_new_libraries(&sidebar.get().library_order, &ids);
    views.sort_by_key(|view| order.iter().position(|id| id == view.library_id()));
    sidebar.set_library_order(order);
    views
}

type Shown = std::result::Result<Vec<LibraryView>, String>;

pub fn home(s: &mut Bloom) {
    if s.shelves.next.is_empty() && s.shelves.latest.is_empty() && s.shelves.rows.is_empty() { s.reading.insert(Page::Home, Reading::Busy); } else { s.reading.remove(&Page::Home); }
    if let Some(live) = &s.live { live.badges.refresh(); }
    if s.workspace.merged { return merged_home(s); }
    let (config, sidebar, again) = (s.config.clone(), s.sidebar.clone(), std::mem::take(&mut s.old_picks));
    wallpapers(s);
    s.ask_for("home", move |reader, answer| {
        let read = || -> Result<(Library, Vec<LibraryView>)> { let library = reader.library.active()?; let views = reader.workspace.spaces().visible_libraries(ordered(library.libraries()?, &sidebar)); Ok((library, views)) };
        let (library, views) = match read() { Ok(read) => read, Err(error) => return answer.send(move |s, tx| s.failed(Page::Home, &error, tx)) };
        { let views = views.clone(); answer.send(move |s, _| libraries(s, &views)); }
        let show = |part: Box<dyn FnOnce(&mut Bloom) + Send>| answer.send(move |s, _| { part(s); home::arrange(s); });
        let (done, picked) = channel();
        thread::scope(|scope| {
            let next = scope.spawn(|| library.next_up().map(|items| next_up(items, answer)));
            let rows = scope.spawn(|| {
                let movies = views.iter().filter(|view| view.library_kind == Some(LibraryKind::Movies)).map(|view| view.library_id().to_owned()).collect();
                library.home_rows(&HomeRequest { movie_library_ids: movies, reload_picks: again }, |rows| show(Box::new(move |s| server_rows(s, &rows))))
            });
            scope.spawn(|| { picks(&library, &views, &config, answer); let _ = done.send(()); });
            let mut failures: Vec<String> = latest(&views, answer, |view| library.latest(view.library_id()).map_err(|error| error.user_message().to_owned()));
            failures.extend([next.join(), rows.join()].into_iter().flatten().filter_map(Result::err).map(|error| error.user_message().to_owned()));
            // Better with them, but Home does not wait for them long.
            let _ = picked.recv_timeout(Duration::from_millis(1500));
            finish(failures, answer);
        });
        let wants = library.supports_taste_seed() && !config.is_taste_seed_done(&library.taste_seed_scope().unwrap_or_default()) && library.needs_taste_seed().unwrap_or(false);
        answer.send(move |s, _| s.invite = wants);
    });
}

/// Several servers at once. Their own rows have no common order, so only Bloom's are shown.
fn merged_home(s: &mut Bloom) {
    let config = s.config.clone();
    (s.shelves.rows, s.invite) = (Vec::new(), false);
    s.ask_for("home", move |reader, answer| {
        let merged = &reader.merged;
        let views: Shown = merged.libraries(|_| {}).map_err(|error| error.user_message().to_owned());
        let views = match views { Ok(views) => views, Err(reason) => return answer.send(move |s, tx| if !reason.is_empty() { s.failed_with(Page::Home, &reason, tx); }) };
        { let views = views.clone(); answer.send(move |s, _| libraries(s, &views)); }
        let (done, picked) = channel();
        thread::scope(|scope| {
            let next = scope.spawn(|| merged.next_up(|items| next_up(items, answer)).map(|items| next_up(items, answer)));
            scope.spawn(|| { if let Ok(library) = reader.library.active() {
                let own: Vec<LibraryView> = views.iter().filter(|view| view.media.connection_id == library.connection_id()).cloned().collect();
                picks(&library, &own, &config, answer);
            } let _ = done.send(()); });
            let mut failures = latest(&views, answer, |view| merged.latest(&view.media.connection_id, view.library_id()).map_err(|error| error.user_message().to_owned()));
            failures.extend(next.join().ok().and_then(|read| read.err()).map(|error| error.user_message().to_owned()));
            // Better with them, but Home does not wait for them long.
            let _ = picked.recv_timeout(Duration::from_millis(1500));
            finish(failures, answer);
        });
        let gone: Vec<(String, bool)> = merged.sources().get().into_iter().filter_map(|source| match source.state { SourceState::Failed(_) => Some((source.label, false)), SourceState::SignInRequired(_) => Some((source.label, true)), _ => None }).collect();
        answer.send(move |s, tx| missing_sources(s, gone, tx));
    });
}

/// Says which sources of the space are missing from Home, and which of them only need a sign-in.
/// Once, until that changes.
fn missing_sources(s: &mut Bloom, gone: Vec<(String, bool)>, tx: &mut Tx) {
    if s.gone == gone { return; }
    let of = |signed_out: bool| gone.iter().filter(|source| source.1 == signed_out).map(|source| source.0.as_str()).collect::<Vec<_>>().join(", ");
    let said: Vec<String> = [("Sign in again to include", of(true)), ("Unavailable right now:", of(false))].into_iter().filter(|(_, names)| !names.is_empty()).map(|(what, names)| format!("{what} {names}")).collect();
    if !said.is_empty() { s.toast(&said.join(". "), tx); }
    s.gone = gone;
}

fn next_up(items: Vec<MediaItem>, answer: &Answer) {
    let items: Vec<MediaItem> = items.into_iter().filter(convert::is_shown).collect();
    answer.send(move |s, _| { s.shelves.next = s.library.put_all(&items); home::arrange(s); });
}

/// Every library's newest titles, all at once, so that shelves do not push each other around.
fn latest(views: &[LibraryView], answer: &Answer, read: impl Fn(&LibraryView) -> std::result::Result<Vec<MediaItem>, String> + Sync) -> Vec<String> {
    let read = &read;
    let all: Vec<_> = thread::scope(|scope| views.iter().map(|view| scope.spawn(move || read(view))).collect::<Vec<_>>().into_iter().map(|read| read.join().unwrap_or_else(|_| Ok(Vec::new()))).collect());
    let (mut shelves, mut failures) = (Vec::new(), Vec::new());
    for (view, items) in views.iter().zip(all) {
        match items { Ok(items) => shelves.push((view.clone(), items)), Err(reason) => failures.push(reason) }
    }
    answer.send(move |s, _| {
        s.shelves.latest = shelves.into_iter().map(|(view, items)| {
            // Two accounts on one server have the same libraries.
            let from = s.sources.get(&view.media.connection_id).map(|source| (format!("{}-", view.media.connection_id), format!(" · {source}"))).unwrap_or_default();
            library::Row { items: s.library.put_all(&items), id: format!("latest-{}{}", from.0, view.library_id()), title: format!("Recently Added in {}{}", view.name, from.1), landscape: false }
        }).collect();
        home::arrange(s);
    });
    failures
}

/// Titles for Home to feature and Search to suggest.
fn picks(library: &Library, views: &[LibraryView], config: &Config, answer: &Answer) {
    let own = matches!(config.hero_source(), HeroSource::Library | HeroSource::Mixed);
    let shown = || views.iter().map(|view| view.library_id().to_owned());
    let wanted = config.hero_library_ids();
    let chosen: Vec<String> = shown().filter(|id| wanted.is_empty() || wanted.contains(id)).collect();
    if let Ok(items) = library.hero_items(if own { 25 } else { 12 }, &chosen, own && config.hero_library_unwatched_only()) {
        answer.send(move |s, _| { s.library.picks = s.library.put_all(&items); home::arrange(s); });
    }
}

/// Pictures for the back of Home where nothing is featured.
fn wallpapers(s: &mut Bloom) {
    if s.config.hero_enabled() || !s.wallpapers.is_empty() { return; }
    s.ask("wallpapers", |reader| reader.library.active()?.backdrop_items(WALLPAPERS), |s, _, found| if let Ok(items) = found { s.wallpapers = items.iter().map(convert::title).filter(|title| title.backdrop.is_some()).collect(); });
}

/// What the series of the featured episodes are about, unless the episodes speak for themselves.
pub fn overviews(s: &mut Bloom) {
    if s.live.is_none() { return; }
    let own = s.workspace.active_connection_id.clone();
    let mut wanted: Vec<usize> = Vec::new();
    for at in s.featured.clone() {
        if !s.library.titles[at].is_part() || s.library.titles[at].connection != own { continue; }
        let series = s.library.series_of(at);
        if s.library.titles[series].overview.is_empty() && !wanted.contains(&series) { wanted.push(series); }
    }
    if wanted.is_empty() { return; }
    let ids: Vec<String> = wanted.iter().map(|&at| s.library.titles[at].id.clone()).collect();
    s.ask("overviews", move |reader| Ok(reader.library.active()?.series_overviews(&ids)), move |s, _, found| {
        let Ok(mut found) = found else { return };
        for at in wanted { let title = &mut s.library.titles[at]; if let Some(text) = found.remove(&title.id).filter(|_| title.overview.is_empty()) { title.overview = text; } }
    });
}

fn finish(failures: Vec<String>, answer: &Answer) {
    answer.send(move |s, tx| {
        home::arrange(s);
        match failures.into_iter().find(|reason| !reason.is_empty()) { Some(reason) if s.library.rows.is_empty() => s.failed_with(Page::Home, &reason, tx), _ => { s.reading.remove(&Page::Home); } }
    });
}

fn server_rows(s: &mut Bloom, rows: &[MediaRow]) {
    s.shelves.rows = rows.iter().map(|row| {
        let items: Vec<MediaItem> = row.items.iter().filter(|item| convert::is_shown(item)).cloned().collect();
        library::Row { items: s.library.put_all(&items), id: format!("row-{}", row.section_id), title: row.title.clone(), landscape: false }
    }).collect();
}

// A library

fn item_query(s: &Bloom, parent: &str, kind: Kind, from: usize) -> ItemQuery {
    let query = &s.grid.query;
    let words = |at: usize| query.picked[at].iter().cloned().collect();
    ItemQuery {
        parent_id: parent.to_owned(), start_index: from as i32, limit: PAGE as i32, search_term: query.search.clone(), genres: words(0), tags: words(1), studios: words(2), watched: query.watched, favorite: query.favorite,
        added_since: query.added_days.map(|days| library::today().saturating_sub(jiff::Span::new().days(days))), min_community_rating: f64::from(query.rating) / 2.0, years: query.years.map(|(from, to)| (from..=to).collect()).unwrap_or_default(),
        series_status: query.status, resolution: query.resolution, sort_by: query.sort,
        sort_order: if query.sort == LibrarySort::LibraryOrder && query.descending.is_none() { SortOrder::Unspecified } else if query.is_descending() { SortOrder::Descending } else { SortOrder::Ascending },
        include_item_types: vec![if kind == Kind::Movie { "Movie" } else { "Series" }.to_owned()], recursive: true, include_heavy_fields: false, ..ItemQuery::default()
    }
}

fn library_kind(kind: Kind) -> LibraryKind { if kind == Kind::Movie { LibraryKind::Movies } else { LibraryKind::Series } }

/// The libraries of an open page: their server, their IDs and their kind.
fn scope(s: &Bloom) -> Option<(String, Vec<String>, Kind)> {
    let views = grid::views(&s.library, s.page);
    let first = &s.library.views[*views.first()?];
    Some((first.connection.clone(), views.iter().map(|&at| s.library.views[at].id.clone()).collect(), first.kind))
}

/// The grid that shows list `answer`, wherever it is by now.
fn grid_with(s: &mut Bloom, answer: u32) -> Option<&mut grid::Grid> { if s.grid.answer == answer { Some(&mut s.grid) } else { s.back.iter_mut().rev().map(|left| &mut left.grid).find(|grid| grid.answer == answer) } }

/// The grid of a page, also when something was opened from it meanwhile.
fn grid_of(s: &mut Bloom, page: Page) -> Option<&mut grid::Grid> { if s.page == page { Some(&mut s.grid) } else { s.back.iter_mut().rev().find(|left| left.page == page).map(|left| &mut left.grid) } }

/// Several libraries as one list, which has to be read from its start.
pub type Combined = Arc<Mutex<CombinedLibrary>>;

/// Reads the page anew: its first titles, then what helps to look for others.
pub fn library(s: &mut Bloom) {
    let page = s.page;
    let Some((connection, ids, kind)) = scope(s) else {
        // Opened before the libraries are known, which Home asks for.
        if s.library.views.is_empty() {
            s.reading.insert(page, Reading::Busy);
            if !matches!(s.reading.get(&Page::Home), Some(Reading::Busy)) { load(s, Page::Home); }
        }
        return;
    };
    let single = ids.len() == 1;
    let query = item_query(s, if single { &ids[0] } else { "" }, kind, 0);
    s.grid.asked = [0].into();
    s.grid.found.letters.clear();
    s.grid.early = None;
    (s.grid.combined, s.grid.reading_on) = (None, false);
    // It opens the way it was looked at last.
    if single && s.grid.answer == 0 && s.grid.shelves.is_empty() && s.config.library_shelves_shown(&ids[0]) { (s.grid.look, s.grid.shelves_busy) = (grid::Look::Shelves, true); }
    let titles = matches!(query.sort_by, LibrarySort::Title | LibrarySort::LibraryOrder);
    let (ask, from, all) = (query.clone(), connection.clone(), ids.clone());
    s.reading.insert(page, Reading::Busy);
    s.ask_for(format!("library-{page:?}"), move |reader, answer| {
        let mut remembered = false;
        let read = || {
            let library = reader.library.of(Some(&from))?;
            let can = bloom_profiles::supported_query(&library.query_capabilities(), library_kind(kind), !single);
            if single {
                let list = stored::list(&from, &ask);
                if let Some((items, total)) = list.as_ref().and_then(|list| reader.stored.read(list)) {
                    remembered = true;
                    let can = can.clone();
                    answer.send(move |s, _| {
                        let items = items.iter().map(|item| s.library.recall(item)).collect();
                        begin(s, page, items, total, can, None);
                    });
                }
                let read = library.items(&ask)?.changed().unwrap_or_default();
                let total = usize::try_from(read.total).unwrap_or(0);
                if let Some(list) = list { reader.stored.keep(&list, &read.items, total, 0); }
                return Ok((read.items, total, can, None));
            }
            let mut all = CombinedLibrary::new(library, library_kind(kind), &all, ask);
            let read = all.next(PAGE)?;
            Ok((read.items, read.total, can, Some(Arc::new(Mutex::new(all)))))
        };
        let result: Result<_> = read();
        answer.send(move |s, tx| {
            let (items, total, can, combined) = match result {
                Ok(read) => read,
                // What it was the last time stays.
                Err(error) if remembered => { if !matches!(error, ServiceError::SessionChanged) { s.toast(&format!("Couldn't refresh this library. {}", error.user_message()), tx); } return }
                Err(error) => return s.failed(page, &error, tx),
            };
            let items = s.library.put_all(&items);
            let total = total.max(items.len());
            // Unchanged, the parts after it stay too, until they are on screen.
            let same = remembered && grid_of(s, page).is_some_and(|grid| grid.found.items.len() == total && grid.found.items.iter().zip(&items).all(|(old, new)| *old == Some(*new)));
            if !same { begin(s, page, items, total, can, combined); }
            // The list got shorter than where focus was.
            if s.page == page && s.on_page() && s.focused.strip_prefix("grid-").and_then(|at| at.parse::<usize>().ok()).is_some_and(|at| at >= total) { s.enter_page(tx); }
        });
    });
    // Letters only help where the list runs from A to Z.
    if titles {
        let (query, connection) = (query.clone(), connection.clone());
        s.ask(format!("letters-{page:?}"), move |reader| {
            let library = reader.library.of(Some(&connection))?;
            ids.iter().map(|id| library.letters(&ItemQuery { parent_id: id.clone(), ..query.clone() })).collect::<Result<Vec<_>>>()
        }, move |s, _, result| {
            let Ok(all) = result else { return };
            let (total, letters) = letters(&all);
            let Some(grid) = grid_of(s, page) else { return };
            if total == grid.found.items.len() { grid.found.letters = letters; } else { grid.early = Some((total, letters)); }
        });
    }
    if s.grid.words.iter().all(Vec::is_empty) { around(s); }
}

/// Shows the first titles of a list that has `total`.
fn begin(s: &mut Bloom, page: Page, items: Vec<usize>, total: usize, can: bloom_models::provider::ProviderLibraryQueryCapabilities, combined: Option<Combined>) {
    s.reading.remove(&page);
    let (total, answer) = (total.max(items.len()), s.next_list());
    let Some(grid) = grid_of(s, page) else { return };
    let letters = match grid.early.take() {
        Some((of, letters)) if of == total => letters,
        _ if grid.found.items.len() == total => std::mem::take(&mut grid.found.letters),
        _ => Vec::new(),
    };
    grid.found = grid::Found { items: items.into_iter().map(Some).chain(std::iter::repeat(None)).take(total).collect(), letters };
    grid.asked = [0].into();
    grid.answer = answer;
    (grid.can, grid.combined) = (can, combined);
    if grid.query.filters() == 0 && grid.query.search.is_empty() && let Page::Library(at) = page && let Some(view) = s.library.views.get_mut(at) { view.total = total; }
}

/// Where each letter starts in one list made of several, which is as far as all of them get before it.
fn letters(all: &[bloom_models::letter_index::LetterIndex]) -> (usize, Vec<(char, usize)>) {
    let mut names: Vec<char> = all.iter().flat_map(|index| &index.letters).filter_map(|entry| entry.letter.chars().next()).collect();
    // One list keeps its own order.
    if all.len() > 1 { names.sort_by_key(|name| (*name != '#', *name)); names.dedup(); }
    let count = |n: i32| usize::try_from(n).unwrap_or(0);
    let total = all.iter().map(|index| count(index.total)).sum();
    let before = |index: &bloom_models::letter_index::LetterIndex, at: usize| names[at..].iter().find_map(|name| index.letters.iter().find(|entry| entry.letter.starts_with(*name))).map_or(count(index.total), |entry| count(entry.position));
    (total, (0..names.len()).map(|at| (names[at], all.iter().map(|index| before(index, at)).sum())).collect())
}

/// The words to filter by, the library's own shelves, and its collections.
pub fn around(s: &mut Bloom) {
    let page = s.page;
    let Some((connection, ids, kind)) = scope(s) else { return };
    let query = item_query(s, "", kind, 0);
    let one = (ids.len() == 1).then(|| ids[0].clone());
    s.ask_for(format!("around-{page:?}"), move |reader, answer| {
        let Ok(library) = reader.library.of(Some(&connection)) else { return };
        let words = |words: bloom_models::FilterOptions| answer.send(move |s, _| if let Some(grid) = grid_of(s, page) { grid.words = [words.genres, words.tags, words.studios]; });
        let Some(id) = one else { return words(CombinedLibrary::new(library, library_kind(kind), &ids, query).filter_options()) };
        thread::scope(|scope| {
            scope.spawn(|| if let Ok(found) = library.filter_options(&id, &query.include_item_types, true) { words(found); });
            scope.spawn(|| {
                let rows = library.library_rows(&id).unwrap_or_default();
                answer.send(move |s, tx| {
                    let more = rows.iter().filter(|row| row.has_more).map(|row| row.section_id.clone()).collect();
                    let rows: Vec<_> = rows.iter().map(|row| library::Row { items: s.library.put_all(&row.items), id: row.section_id.clone(), title: row.title.clone(), landscape: false }).filter(|row| !row.items.is_empty()).collect();
                    let Some(grid) = grid_of(s, page) else { return };
                    let waited = std::mem::take(&mut grid.shelves_busy);
                    if rows.is_empty() && grid.look == grid::Look::Shelves { grid.look = grid::Look::Titles; }
                    (grid.shelves, grid.more, grid.broken) = (rows, more, Default::default());
                    if waited && s.page == page && s.on_page() && !s.is_desktop() { s.enter_page(tx); }
                });
            });
            scope.spawn(|| {
                let (mut all, mut wide) = (Vec::new(), false);
                loop {
                    let read = match library.collections(&id, all.len() as i32, COLLECTIONS) { Ok(read) => read, Err(error) if all.is_empty() => { let why = error.user_message().to_owned(); return answer.send(move |s, _| if let Some(grid) = grid_of(s, page) { grid.no_collections = Some(why); }); } Err(_) => return };
                    let more = read.has_more && !read.items.is_empty();
                    wide |= read.server_wide;
                    all.extend(read.items);
                    let shown = all.clone();
                    answer.send(move |s, _| { let list = shown.iter().map(|one| s.library.put_collection(one)).collect(); if let Some(grid) = grid_of(s, page) { (grid.collections, grid.server_wide) = (list, wide); } });
                    if !more { return; }
                }
            });
        });
    });
}

/// Reads the part of the list that scrolled into view.
pub fn poll(s: &mut Bloom) {
    if s.live.is_some() { go_on(s); }
    if !is_library(s.page) || s.clock < s.grid.hold_until { return; }
    if let Some(shelf) = grid::ending(s) { whole_shelf(s, shelf); }
    let Some(place) = s.grid.missing.take() else { return };
    let answer = s.grid.answer;
    if let Some(all) = s.grid.combined.clone() {
        if std::mem::replace(&mut s.grid.reading_on, true) { return; }
        let from = s.grid.found.items.iter().take_while(|item| item.is_some()).count();
        // Up to the place on screen and a page more, as the list only goes on from where it is.
        let count = place.saturating_sub(from) + PAGE;
        return s.ask(format!("library-{answer}-on"), move |_| all.lock().unwrap_or_else(PoisonError::into_inner).next(count), move |s, tx, result| {
            let Some(grid) = grid_with(s, answer) else { return };
            grid.reading_on = false;
            let read = match result { Ok(read) => read, Err(error) => return stuck(s, answer, &error, tx) };
            let new: Vec<usize> = read.items.iter().map(|item| s.library.put(item)).collect();
            let Some(grid) = grid_with(s, answer) else { return };
            let items = &mut grid.found.items;
            items.truncate(from);
            items.extend(new.into_iter().map(Some));
            let total = read.total.max(items.len());
            items.resize(total, None);
        });
    }
    let page = place / PAGE;
    if !s.grid.asked.insert(page) { return; }
    let Some((connection, ids, kind)) = scope(s) else { return };
    let query = item_query(s, &ids[0], kind, page * PAGE);
    s.ask(format!("library-{answer}-{page}"), move |reader| {
        let read = reader.library.of(Some(&connection))?.items(&query)?.changed().unwrap_or_default();
        if let Some(list) = stored::list(&connection, &query) { reader.stored.keep(&list, &read.items, usize::try_from(read.total).unwrap_or(0), page * PAGE); }
        Ok(read)
    }, move |s, tx, result| {
        let Some(grid) = grid_with(s, answer) else { return };
        let read = match result { Ok(read) => read, Err(error) => { grid.asked.remove(&page); return stuck(s, answer, &error, tx); } };
        let new = s.library.put_all(&read.items);
        let Some(grid) = grid_with(s, answer) else { return };
        for (place, title) in grid.found.items.iter_mut().skip(page * PAGE).zip(new) { *place = Some(title); }
    });
}

/// More of the list could not be read. It is asked for again in a while, if it is still on screen.
fn stuck(s: &mut Bloom, answer: u32, error: &ServiceError, tx: &mut Tx) {
    if matches!(error, ServiceError::SessionChanged) { return; }
    let (until, shown) = (s.clock + PATIENCE, s.grid.answer == answer);
    if let Some(grid) = grid_with(s, answer) { grid.hold_until = until; }
    tx.wake_at(until);
    if shown { s.toast(&format!("Couldn't load more titles. {}", error.user_message()), tx); }
}

/// Every title of a shelf whose first ones are shown.
pub fn whole_shelf(s: &mut Bloom, shelf: String) {
    s.grid.more.remove(&shelf);
    let (page, Some((connection, ids, _))) = (s.page, scope(s)) else { return };
    let id = shelf.clone();
    s.ask(format!("shelf-{page:?}-{shelf}"), move |reader| reader.library.of(Some(&connection))?.library_row_items(&ids[0], &id), move |s, _, result| {
        let items = match result {
            Ok(items) => s.library.put_all(&items),
            Err(ServiceError::SessionChanged) => return,
            // It still has more, which its last button asks for again.
            Err(_) => { if let Some(grid) = grid_of(s, page) { grid.more.insert(shelf.clone()); grid.broken.insert(shelf); } return; }
        };
        if let Some(row) = grid_of(s, page).and_then(|grid| grid.shelves.iter_mut().find(|row| row.id == shelf)) && items.len() > row.items.len() { row.items = items; }
    });
}

// A title

pub fn title(s: &mut Bloom, at: usize) {
    let (page, id, connection, series) = { let t = &s.library.titles[at]; (Page::Title(at), t.id.clone(), t.connection.clone(), t.kind == Kind::Series) };
    s.library.details.entry(at).or_default();
    let slot = format!("title-{at}");
    let (from, mdblist) = (connection.clone(), s.config.mdblist_api_key());
    s.ask_for(slot, move |reader, answer| {
        let library = match reader.library.of(Some(&from)) { Ok(library) => library, Err(error) => return answer.send(move |s, tx| s.failed(page, &error, tx)) };
        library.forget_item(&id);
        thread::scope(|scope| {
            scope.spawn(|| match library.detail(&id).map(|read| read.changed()) {
                Ok(Some(read)) => {
                    let item = read.item.clone();
                    let rated = item.clone();
                    scope.spawn(|| {
                        let rated = rated;
                        let scores: Vec<Score> = ratings::read(&rated, &mdblist).iter().filter_map(Score::of).collect();
                        if !scores.is_empty() { answer.send(move |s, _| s.library.details.entry(at).or_default().outside = scores); }
                    });
                    answer.send(move |s, _| {
                        s.reading.remove(&page);
                        s.library.put(&item);
                        convert::detail(&mut s.library, at, &item);
                        requests::similar(s, at);
                    });
                    // Silo says later whether it has more pictures.
                    if let Some(item) = read.artwork.and_then(|more| more.load()) { answer.send(move |s, _| { s.library.put(&item); convert::detail(&mut s.library, at, &item); }); }
                }
                Ok(None) => {}
                Err(error) => answer.send(move |s, tx| s.failed(page, &error, tx)),
            });
            scope.spawn(|| if let Ok(items) = library.similar(&id, 20) { answer.send(move |s, _| { let list = s.library.put_all(&items); s.library.details.entry(at).or_default().similar = list; }); });
            scope.spawn(|| if let Ok(extras) = library.extras(&id) && extras.complete && !extras.items.is_empty() { answer.send(move |s, _| s.library.details.entry(at).or_default().extras = extras.items.iter().map(convert::extra).collect()); });
            scope.spawn(|| if let Ok(found) = library.collections_of(&id) { answer.send(move |s, _| { let list = found.iter().map(|one| s.library.put_collection(one)).collect(); s.library.details.entry(at).or_default().collections = list; }); });
            if !series { scope.spawn(|| if let Ok(chapters) = library.chapters(&id) { answer.send(move |s, _| s.library.details.entry(at).or_default().media.chapters = chapters.iter().map(convert::chapter).collect()); }); return; }
            scope.spawn(|| if let Ok(Some(next)) = library.next_airing(&id) { answer.send(move |s, _| s.library.details.entry(at).or_default().airs = convert::airs(&next)); });
            scope.spawn(|| seasons(&library, &id, at, answer));
        });
    });
    // What was picked is known to the player by now, and it may have changed there.
    let detail = s.library.details.entry(at).or_default();
    for choice in std::iter::once(&mut detail.choice).chain(detail.seasons.iter_mut().map(|season| &mut season.choice)) { (choice.audio, choice.subtitle) = (None, None); }
    if !series { retrack(s, Target { title: at, episode: None }); files(s, Target { title: at, episode: None }); }
}

/// Changes what is known about a series. Pages know its seasons and episodes by their places, so
/// they move along.
fn settle(s: &mut Bloom, at: usize, change: impl FnOnce(&mut Bloom)) {
    let places = |page: Page, season: Option<usize>| match page { Page::Title(title) if title == at => (season, None), Page::Episode(title, season, episode) if title == at => (Some(season), Some(episode)), _ => (None, None) };
    let named = |s: &Bloom, (season, episode): (Option<usize>, Option<usize>)| {
        let season = s.library.details.get(&at)?.seasons.get(season?)?;
        Some((season.id.clone(), episode.and_then(|episode| season.episodes.get(episode)).map(|episode| episode.id.clone())))
    };
    let before: Vec<_> = std::iter::once((s.page, s.season)).chain(s.back.iter().map(|left| (left.page, left.season))).map(|(page, season)| named(s, places(page, season))).collect();
    change(s);
    let Some(detail) = s.library.details.get(&at) else { return };
    let find = |(season, episode): &(String, Option<String>)| {
        let place = detail.seasons.iter().position(|known| known.id == *season)?;
        let episode = match episode { Some(id) => Some(detail.seasons[place].episodes.iter().position(|known| known.id == *id)?), None => None };
        Some((place, episode))
    };
    let after: Vec<_> = before.iter().map(|before| find(before.as_ref()?)).collect();
    for ((page, shown), found) in std::iter::once((&mut s.page, &mut s.season)).chain(s.back.iter_mut().map(|left| (&mut left.page, &mut left.season))).zip(after) {
        match (page, found) {
            (Page::Episode(_, season, episode), Some((new, Some(place)))) => (*season, *episode) = (new, place),
            (Page::Title(_), Some((new, _))) => *shown = Some(new),
            _ => {}
        }
    }
}

/// Opens an episode or season where its series is known only by this one card.
pub fn part(s: &mut Bloom, card: usize) -> Option<(usize, usize, Option<usize>)> {
    let item = s.library.titles[card].item.clone()?;
    let series = s.library.series_of(card);
    let number = u32::try_from(item.parent_index_number.unwrap_or(0)).unwrap_or(0);
    let (season_id, season_number) = if item.is_season() { (item.item_id().to_owned(), u32::try_from(item.index_number.unwrap_or(0)).unwrap_or(0)) } else { (item.season_id.clone(), number) };
    let detail = s.library.details.entry(series).or_default();
    let found = detail.seasons.iter().position(|season| if season_id.is_empty() { season.number == season_number } else { season.id == season_id });
    if item.is_season() {
        let place = found.unwrap_or_else(|| { detail.seasons.push(convert::season(&item)); detail.seasons.len() - 1 });
        return Some((series, place, None));
    }
    let place = found.unwrap_or_else(|| {
        detail.seasons.push(library::Season { id: season_id, number: season_number, name: format!("Season {season_number}"), reading: Some(Reading::Busy), ..Default::default() });
        detail.seasons.len() - 1
    });
    if let Some(at) = detail.seasons[place].episodes.iter().position(|episode| episode.id == item.item_id()) { return Some((series, place, Some(at))); }
    let new = convert::episode(&mut s.library, &item);
    let season = &mut s.library.details.get_mut(&series)?.seasons[place];
    season.episodes.push(new);
    Some((series, place, Some(season.episodes.len() - 1)))
}

/// The season to continue comes first, as that is what the page shows.
fn seasons(library: &Library, series: &str, at: usize, answer: &super::Answer) {
    let read = || -> Result<Vec<MediaItem>> { Ok(library.seasons(series, false)?.changed().unwrap_or_default().items) };
    let (seasons, next) = thread::scope(|scope| { let next = scope.spawn(|| library.next_unplayed_episode(series, None).ok().flatten()); (read(), next.join().ok().flatten()) });
    let seasons = match seasons { Ok(seasons) => seasons, Err(ServiceError::SessionChanged) => return, Err(error) => { let why = error.user_message().to_owned(); return answer.send(move |s, _| no_seasons(s, at, &why)); } };
    let next = next.map(|next| (next.season_id.clone(), next.item_id().to_owned()));
    let open = next.as_ref().and_then(|next| seasons.iter().position(|season| season.item_id() == next.0)).or_else(|| seasons.iter().position(|season| season.index_number != Some(0) && season.user_state.unplayed_item_count > 0)).or_else(|| seasons.iter().position(|season| season.index_number != Some(0))).unwrap_or(0);
    let ids: Vec<String> = seasons.iter().map(|season| season.item_id().to_owned()).collect();
    answer.send(move |s, tx| {
        settle(s, at, move |s| {
        let old = std::mem::take(&mut s.library.details.entry(at).or_default().seasons);
        let new = seasons.iter().map(|item| {
            let mut season = convert::season(item);
            // Read before: they stay until the new answer.
            if let Some(old) = old.iter().position(|old| old.id == season.id).map(|at| &old[at]) { (season.choice, season.episodes) = (old.choice.clone(), old.episodes.clone()); if old.reading.is_none() { season.reading = None; } }
            season
        }).collect();
        let detail = s.library.details.entry(at).or_default();
        (detail.seasons, detail.up_next, detail.no_seasons) = (new, next, None);
        });
        // The button that asked for them is gone.
        if s.page == Page::Title(at) && s.focused == episodes::LIST_RETRY { match episodes::first_tab(s, at) { Some(tab) => s.focus(tab, tx), None => s.enter_page(tx) } }
    });
    let one = |place: usize| {
        let read = match library.season_episodes(&ids[place], false).map(|read| read.changed()) {
            Ok(Some(read)) => read,
            Ok(None) => return,
            Err(error) => { let why = error.user_message().to_owned(); return answer.send(move |s, _| if let Some(season) = s.library.details.get_mut(&at).and_then(|detail| detail.seasons.get_mut(place)) { season.reading = Some(Reading::Failed(why)); }); }
        };
        answer.send(move |s, _| {
            let mut episodes: Vec<_> = read.items.iter().map(|item| convert::episode(&mut s.library, item)).collect();
            settle(s, at, move |s| {
                let Some(season) = s.library.details.get_mut(&at).and_then(|detail| detail.seasons.get_mut(place)) else { return };
                // Their files and tracks were asked for one by one.
                for episode in &mut episodes { if let Some(old) = season.episodes.iter().find(|old| old.id == episode.id) { episode.media = old.media.clone(); if episode.people.is_empty() { episode.people.clone_from(&old.people); } } }
                (season.episodes, season.reading) = (episodes, None);
            });
            let known: Vec<usize> = s.library.details.get(&at).and_then(|detail| detail.seasons.get(place)).into_iter().flat_map(|season| season.episodes.iter().enumerate()).filter(|(_, episode)| !episode.media.versions.is_empty()).map(|(episode, _)| episode).collect();
            for episode in known { retrack(s, Target { title: at, episode: Some((place, episode)) }); }
        });
    };
    if ids.is_empty() { return; }
    one(open);
    let next = std::sync::atomic::AtomicUsize::new(0);
    thread::scope(|scope| for _ in 0..4 { scope.spawn(|| loop {
        let place = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if place >= ids.len() { break; }
        if place != open { one(place); }
    }); });
}

/// The list of seasons could not be read. What is known of them stays, but nothing more comes for it.
fn no_seasons(s: &mut Bloom, at: usize, why: &str) {
    let detail = s.library.details.entry(at).or_default();
    for season in detail.seasons.iter_mut().filter(|season| matches!(season.reading, Some(Reading::Busy))) { season.reading = Some(Reading::Failed(why.to_owned())); }
    detail.no_seasons = detail.seasons.is_empty().then(|| Reading::Failed(why.to_owned()));
}

/// Asks for the seasons of a series again.
pub fn retry_seasons(s: &mut Bloom, at: usize) {
    s.library.details.entry(at).or_default().no_seasons = Some(Reading::Busy);
    let t = &s.library.titles[at];
    let (id, connection) = (t.id.clone(), t.connection.clone());
    s.ask_for(format!("seasons-{at}"), move |reader, answer| match reader.library.of(Some(&connection)) {
        Ok(library) => seasons(&library, &id, at, answer),
        Err(error) => { let why = error.user_message().to_owned(); answer.send(move |s, _| no_seasons(s, at, &why)); }
    });
}

/// Which of each file's tracks play, by what was chosen before.
fn choose(s: &Bloom, what: Target, versions: &mut [crate::media::Version]) {
    for version in versions {
        let Some((audio, subtitle)) = version.source.as_ref().and_then(|source| super::engine::resolve(s, what, source)) else { continue };
        version.audio_at = audio.and_then(|index| version.audio_ids.iter().position(|id| *id == index)).unwrap_or(version.audio_at);
        version.subtitle_at = subtitle.and_then(|index| version.subtitle_ids.iter().position(|id| *id == index));
    }
}

/// The same for files that are known, as the player may have been told of another choice.
fn retrack(s: &mut Bloom, what: Target) {
    let Some(mut versions) = s.library.media_mut(what).map(|media| std::mem::take(&mut media.versions)) else { return };
    choose(s, what, &mut versions);
    if let Some(media) = s.library.media_mut(what) { media.versions = versions; }
}

/// What there is to play for a movie or episode: files, tracks and chapters.
pub fn files(s: &mut Bloom, what: Target) {
    let Some((id, connection)) = s.library.playable(what) else { return };
    if s.library.media(what).is_some_and(|media| !media.versions.is_empty()) { return; }
    let config = s.config.clone();
    s.ask(format!("files-{id}"), move |reader| {
        let playback = reader.playback.of(Some(&connection))?;
        let versions = convert::versions(&playback.info(&id)?.media_sources, &config);
        let chapters = if what.episode.is_some() { reader.library.of(Some(&connection))?.chapters(&id).unwrap_or_default() } else { Vec::new() };
        Ok((versions, chapters))
    }, move |s, _, result| {
        let Ok((mut versions, chapters)) = result else { return };
        choose(s, what, &mut versions);
        let Some(media) = s.library.media_mut(what) else { return };
        media.versions = versions;
        if !chapters.is_empty() { media.chapters = chapters.iter().map(convert::chapter).collect(); }
    });
}

/// What the screen after a title offers: further episodes, or what goes with a movie.
pub fn after(s: &mut Bloom, at: usize) {
    title(s, at);
    if s.library.titles[at].kind == Kind::Series { return; }
    let (id, connection) = (s.library.titles[at].id.clone(), s.library.titles[at].connection.clone());
    s.ask("after-movie", move |reader| reader.library.of(Some(&connection))?.because_watched(&id, 20), move |s, _, result| {
        let Ok(items) = result else { return };
        let list = s.library.put_all(&items);
        if !list.is_empty() { s.library.details.entry(at).or_default().similar = list; }
    });
}

// Collections and people

fn collection(s: &mut Bloom, at: usize) {
    let Some(collection) = s.library.collections.get(at) else { return };
    let (page, id, connection, kind) = (Page::Collection(at), collection.id.clone(), collection.connection.clone(), collection.kind);
    let Some(kind) = kind else { return };
    // What is there stays until the answer comes.
    if collection.items.is_empty() { s.reading.insert(page, Reading::Busy); }
    s.ask(format!("{page:?}"), move |reader| {
        let library = reader.library.of(Some(&connection))?;
        let (mut items, mut cursor) = (Vec::new(), String::new());
        loop {
            let read = library.collection_items(&id, kind, LibrarySort::LibraryOrder, items.len() as i32, &cursor, 200)?;
            let done = !read.has_more || read.items.is_empty() || items.len() > 2000;
            (cursor, _) = (read.next_cursor, items.extend(read.items));
            if done { return Ok(items); }
        }
    }, move |s, tx, result| {
        s.reading.remove(&page);
        let items = match result { Ok(items) => items, Err(error) if s.library.collections.get(at).is_some_and(|known| known.items.is_empty()) => return s.failed(page, &error, tx), Err(_) => return };
        let items = s.library.put_all(&items);
        if let Some(collection) = s.library.collections.get_mut(at) { collection.items = items; }
    });
}

fn person(s: &mut Bloom, at: usize) {
    let Some(person) = s.library.people.get(at) else { return };
    let (page, id, connection) = (Page::Person(at), person.id.clone(), person.connection.clone());
    s.reading.insert(page, Reading::Busy);
    s.ask_for(format!("person-{at}"), move |reader, answer| {
        let library = match reader.library.of(Some(&connection)) { Ok(library) => library, Err(error) => return answer.send(move |s, tx| s.failed(page, &error, tx)) };
        thread::scope(|scope| {
            scope.spawn(|| if let Ok(person) = library.person(&id) { answer.send(move |s, _| { s.library.put_person(&person); }); });
            let read = || -> Result<Vec<MediaItem>> {
                let (mut items, mut cursor) = (Vec::new(), String::new());
                loop {
                    let read = library.person_items(&id, items.len() as i32, &cursor, 100)?;
                    let done = !read.has_more || read.items.is_empty();
                    cursor = read.next_cursor;
                    items.extend(read.items);
                    if done { return Ok(items); }
                }
            };
            match read() {
                Ok(items) => answer.send(move |s, _| { s.reading.remove(&page); let titles = s.library.put_all(&items); if let Some(person) = s.library.people.get_mut(at) { person.titles = titles; } }),
                Err(error) => answer.send(move |s, tx| s.failed(page, &error, tx)),
            }
        });
    });
}

// Search

/// Asks a moment after the last letter, so that typing does not flood the server.
pub fn search(s: &mut Bloom, term: String) {
    let Some(live) = &s.live else { return };
    let token = live.typing.begin();
    if term.is_empty() { s.reading.remove(&Page::Search); return; }
    s.reading.insert(Page::Search, Reading::Busy);
    let merged = s.workspace.merged;
    s.ask_for("search", move |reader, answer| {
        thread::sleep(Duration::from_millis(300));
        if !token.is_current() { return; }
        // With nothing found yet, another part of the search may still find something.
        let show = |found: TitleMatches| answer.send(move |s, _| { if !found.series.is_empty() || !found.movies.is_empty() { s.reading.remove(&Page::Search); } s.search.found.shows = s.library.put_all(&found.series); s.search.found.movies = s.library.put_all(&found.movies); });
        let failed = |reason: String| answer.send(move |s, tx| if !reason.is_empty() { s.failed_with(Page::Search, &reason, tx); });
        let faces = |people: Vec<bloom_models::Person>| answer.send(move |s, _| s.search.found.people = people.iter().map(|person| s.library.put_person(person)).collect());
        let done = || answer.send(|s, _| if matches!(s.reading.get(&Page::Search), Some(Reading::Busy)) { s.reading.remove(&Page::Search); });
        if merged {
            thread::scope(|scope| {
                scope.spawn(|| requests::search(reader, answer, &term));
                scope.spawn(|| if let Ok(people) = reader.merged.search_people(&term, PEOPLE, |_| {}) { faces(people.into_iter().map(|found| found.person).collect()); });
                match reader.merged.search(&term, 50, show) { Ok(found) => show(found), Err(error) => failed(error.user_message().to_owned()) }
            });
            return done();
        }
        let library = match reader.library.active() { Ok(library) => library, Err(error) => return failed(error.user_message().to_owned()) };
        let hidden = reader.workspace.spaces().search_hidden_library_ids(library.connection_id());
        thread::scope(|scope| {
            scope.spawn(|| requests::search(reader, answer, &term));
            scope.spawn(|| faces(library.search_people(&term, PEOPLE).unwrap_or_default()));
            match library.search(&term, 50, &hidden) { Ok(found) => show(found), Err(error) => failed(error.user_message().to_owned()) }
        });
        done();
    });
}

// The calendar and the account

fn upcoming(s: &mut Bloom) {
    let filter = s.upcoming.id();
    // The days of the same choice stay until the answer comes.
    if s.calendar_of != filter { s.library.calendar.clear(); }
    if s.library.calendar.is_empty() { s.reading.insert(Page::Upcoming, Reading::Busy); }
    s.ask("upcoming", move |reader| reader.library.active()?.upcoming_airings(filter), move |s, tx, result| match result {
        Ok(found) => { s.reading.remove(&Page::Upcoming); s.calendar_of = filter; s.library.calendar = convert::calendar(&mut s.library, &found.airings); s.upcoming_filters = found.filterable; }
        Err(error) if s.library.calendar.is_empty() => s.failed(Page::Upcoming, &error, tx),
        Err(error) => if !matches!(error, ServiceError::SessionChanged) { s.toast(&format!("Couldn't refresh what's coming up. {}", error.user_message()), tx); }
    });
}

/// Adds older entries to the ones already shown, or starts again.
pub fn history(s: &mut Bloom, more: bool) {
    if !more { s.history = account::History::default(); }
    let (from, cursor) = (s.history.read, s.history.cursor.clone());
    let work = move |reader: &Reader| {
        let library = reader.library.active()?;
        let removable = library.supports(ProviderCapability::WatchHistoryRemoval);
        // Jellyfin keeps one history for each library.
        if library.history_is_by_library() {
            let mut all = Vec::new();
            let mut older = false;
            for view in reader.workspace.spaces().visible_libraries(library.libraries()?) {
                let read = library.watch_history(view.library_id(), from, "", 40)?;
                older |= read.has_more;
                all.extend(read.items);
            }
            all.sort_by(|a, b| b.user_state.last_played_at.cmp(&a.user_state.last_played_at));
            return Ok((all, older, String::new(), 40, removable));
        }
        let read = library.watch_history("", from, &cursor, 60)?;
        Ok((read.items, read.has_more, read.next_cursor, 60, removable))
    };
    let show = move |s: &mut Bloom, (items, older, cursor, step, removable): (Vec<MediaItem>, bool, String, i32, bool)| {
        let new: Vec<account::Watched> = items.iter().filter(|item| convert::is_shown(item)).map(|item| {
            let title = s.library.put(item);
            account::Watched { title, episode: s.library.titles[title].episode.clone() }
        }).collect();
        s.history.items.extend(new);
        (s.history.more, s.history.cursor, s.history.read, s.history.removable) = (older, cursor, from + step, removable);
    };
    if !more { return s.read(Page::History, work, move |s, _, read| show(s, read)); }
    (s.history.reading_on, s.history.stuck) = (true, false);
    // In the page's own slot, so that reading it afresh drops this.
    s.ask("History", work, move |s, tx, result| {
        s.history.reading_on = false;
        // From the button to the first of the new ones.
        let (asked, first) = (s.focused == "history-more", s.history.items.len());
        match result {
            Ok(read) => { show(s, read); if asked { if first < s.history.items.len() { s.focus(format!("history-{first}"), tx); } else { s.enter_page(tx); } } }
            Err(ServiceError::SessionChanged) => {}
            Err(error) => { s.history.stuck = true; s.toast(&format!("Couldn't load older ones. {}", error.user_message()), tx); }
        }
    });
}

/// Titles to pick favorites from, a page at a time.
fn taste_page(reader: &Reader, mut cursor: String) -> Result<(Vec<MediaItem>, Option<String>)> {
    let library = reader.library.active()?;
    // A page may hold nothing to pick from.
    for _ in 0..5 {
        let read = library.taste_seed_items(&cursor, 60)?;
        let more = read.has_more && !read.next_cursor.is_empty();
        if !read.items.is_empty() || !more { return Ok((read.items, more.then_some(read.next_cursor))); }
        cursor = read.next_cursor;
    }
    Ok((Vec::new(), Some(cursor)))
}

fn taste(s: &mut Bloom) {
    s.read(Page::Taste, |reader| taste_page(reader, String::new()), |s, _, (items, more)| {
        let items = s.library.put_all(&items);
        s.taste = account::Taste { items, more, from_settings: s.taste.from_settings, ..Default::default() };
    });
}

/// Lists that go on where their end comes into view.
fn go_on(s: &mut Bloom) {
    if s.page == Page::History && s.history.near_end.take() && s.history.more && !s.history.reading_on && !s.history.stuck { history(s, true); }
    if s.page == Page::Taste && s.taste.near_end.take() && !s.taste.reading_on && let Some(cursor) = s.taste.more.clone() {
        s.taste.reading_on = true;
        s.ask("Taste", move |reader| taste_page(reader, cursor), |s, _, result| {
            s.taste.reading_on = false;
            // What is there is enough to pick from.
            let Ok((items, more)) = result else { s.taste.more = None; return };
            for title in s.library.put_all(&items) { if !s.taste.items.contains(&title) { s.taste.items.push(title); } }
            s.taste.more = more;
        });
    }
}

/// Another account: everything read so far was the last one's. Open dialogs and menus close,
/// playback stops, and Bloom is on Home.
pub fn forget(s: &mut Bloom, tx: &mut Tx) {
    // While the player still knows whose title it plays, so that the server is told.
    crate::screens::after::left_behind(s);
    super::engine::stop(s);
    if let Some(live) = &mut s.live { live.forget_questions(); }
    (s.menu, s.dialog, s.player, s.adjusting, s.wanted, s.carried) = Default::default();
    s.menu_trail.clear();
    s.edits.clear();
    (s.titles, s.browse, s.expanded, s.calendar_of) = Default::default();
    s.memory = Default::default();
    s.library = library::Library::default();
    s.shelves = Shelves::default();
    s.browsing = Vec::new();
    s.reading.clear();
    s.back.clear();
    s.wallpapers.clear();
    s.old_picks = false;
    s.upcoming = Default::default();
    s.stale.clear();
    (s.featured, s.hero, s.removed, s.season, s.spot, s.request) = (Vec::new(), 0, None, None, None, None);
    (s.grid, s.search, s.history, s.devices, s.taste, s.invite) = Default::default();
    s.page = Page::Home;
    s.enter_page(tx);
}
