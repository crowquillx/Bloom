//! Home's rows, and the rows of a library page.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use bloom_config::logging::category::LIBRARY;
use bloom_models::home_recommendations::{self as recommendations, Category, Filter};
use bloom_models::provider::{
    CatalogMetadata, CatalogRow, LibraryQuery, ProviderCapability, ProviderCatalogOperation as Operation,
    ProviderCatalogTriState,
};
use bloom_models::{LibrarySort, MediaItem, MediaRow, SortOrder};
use bloom_rt::parallel;

use super::AT_ONCE;
use super::Library;
use super::items::{distinct, titles};
use crate::error::{Result, ServiceError};
use crate::memo::Memo;
use crate::sync::lock;

/// Cards of a row Bloom adds, and of a server's row where it accepts a cap: Silo's own rows hold
/// up to 100.
const ROW_CARDS: i32 = 20;

/// The rows Bloom adds are not server sections, so it names them.
const WATCHLIST_ROW_ID: &str = "bloom:watchlist";
const FAVORITES_ROW_ID: &str = "bloom:favorites";
pub const WATCH_TONIGHT_ROW_ID: &str = "bloom:watch-tonight";

/// What Home shows besides the server's rows.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HomeRequest {
    /// The movie libraries Home shows, in order, to recommend from.
    pub movie_library_ids: Vec<String>,
    /// Read the picks again, for a new Home or after playback. Servers choose them at random or
    /// slowly, so other refreshes reuse them.
    pub reload_picks: bool,
}

#[derive(Default)]
pub(super) struct HomeCache {
    /// The most cards per row the server accepts to be asked for.
    row_cap: Memo<Option<i32>>,
    /// `Some(None)` when there are no picks, or none could be read.
    watch_tonight: Memo<Option<MediaRow>>,
    recommendations: Mutex<Recommendations>,
    lacks_resume_reset: AtomicBool,
}

impl HomeCache {
    pub fn lacks_resume_reset(&self) -> bool {
        self.lacks_resume_reset.load(Ordering::Relaxed)
    }

    pub fn set_lacks_resume_reset(&self) {
        self.lacks_resume_reset.store(true, Ordering::Relaxed);
    }
}

/// The last movie recommendations.
#[derive(Default)]
struct Recommendations {
    /// Sorted.
    libraries: Vec<String>,
    by_library: HashMap<String, Vec<Category>>,
    allowed: HashSet<String>,
    similar_rows_work: bool,
    /// `None` when they must be read again.
    read_at: Option<Duration>,
}

impl Library {
    pub fn supports_watch_tonight(&self) -> bool {
        self.supports(ProviderCapability::WatchTonight)
    }

    /// Home shows favorite titles as a row where the provider has no watchlist (Jellyfin).
    pub fn supports_favorites_row(&self) -> bool {
        !self.supports(ProviderCapability::Watchlist)
    }

    pub fn supports_recommendations(&self) -> bool {
        self.supports(ProviderCapability::MovieRecommendations)
    }

    /// Reads Home's rows and hands them to `publish` as soon as the profile's layout is known. The
    /// Watch Tonight picks take a server longer: when they arrive later, `publish` gets all rows
    /// again. Fails only when nothing could be read.
    pub fn home_rows(&self, request: &HomeRequest, publish: impl FnMut(Vec<MediaRow>)) -> Result<()> {
        if self.supports(ProviderCapability::HomeSections) {
            self.curated_home(request.reload_picks, publish)
        } else {
            self.assembled_home(request).map(publish)
        }
    }

    /// The profile's own layout (Silo), after the Watch Tonight picks.
    fn curated_home(&self, reload_picks: bool, mut publish: impl FnMut(Vec<MediaRow>)) -> Result<()> {
        let enabled = self.supports_watch_tonight() && self.config().home_watch_tonight_enabled();
        let picks = || self.account.home.watch_tonight.get().flatten().filter(|_| enabled);
        let reads_picks = enabled && (reload_picks || self.account.home.watch_tonight.get().is_none());
        thread::scope(|scope| {
            let (done, picks_read) = mpsc::channel();
            if reads_picks {
                scope.spawn(move || {
                    self.read_watch_tonight(reload_picks);
                    let _ = done.send(());
                });
            } else {
                let _ = done.send(());
            }
            let layout = self.home_layout();
            let mut arrived = picks_read.try_recv().is_ok();
            let mut shown = picks();
            let rows = match layout {
                Ok(rows) => rows,
                Err(ServiceError::SessionChanged) => return Err(ServiceError::SessionChanged),
                Err(error) => {
                    // The picks may still show.
                    if shown.is_none() && !arrived {
                        let _ = picks_read.recv();
                        arrived = true;
                        shown = picks();
                    }
                    if shown.is_none() {
                        return Err(error);
                    }
                    Vec::new()
                }
            };
            publish(shown.iter().chain(&rows).cloned().collect());
            if !arrived {
                let _ = picks_read.recv();
                let picks = picks();
                if picks != shown && self.session.is_current() {
                    publish(picks.iter().chain(&rows).cloned().collect());
                }
            }
            Ok(())
        })
    }

    fn read_watch_tonight(&self, reload: bool) {
        let read = || {
            let response = self.read(Operation::WatchTonight { limit: ROW_CARDS })?;
            // A cold answer is the server's generic fallback, not picks for this profile.
            let cold = response.metadata == CatalogMetadata::WatchTonight { is_cold: true };
            let items = if cold { Vec::new() } else { self.map_items(&response.raw_items) };
            Ok::<_, ServiceError>(row(WATCH_TONIGHT_ROW_ID, "Watch Tonight", items))
        };
        let picks = &self.account.home.watch_tonight;
        // A failed first read shows no row; a failed later one keeps the row shown.
        if picks.get_or_read(|_| !reload, read).is_err() && picks.get().is_none() {
            picks.set(None);
        }
    }

    fn home_layout(&self) -> Result<Vec<MediaRow>> {
        let sections = self.read_capped(|card_limit| Operation::HomeSections { card_limit })?;
        let CatalogMetadata::HomeSections { rows, layout_has_watchlist } = sections else {
            return Err(ServiceError::InvalidResponse(String::new()));
        };
        let rows = rows.iter().filter_map(|wire| row(&wire.id, &wire.title, self.map_items(&wire.items)));
        let mut rows: Vec<MediaRow> = rows.collect();
        if !layout_has_watchlist && self.supports(ProviderCapability::Watchlist) {
            // The profile's rows still show without it.
            let watchlist = Operation::Watchlist { cursor: String::new(), limit: ROW_CARDS };
            let items = self.read_items(watchlist).unwrap_or_default();
            rows.splice(0..0, row(WATCHLIST_ROW_ID, "Watchlist", items));
        }
        Ok(rows)
    }

    /// Reads rows with as many cards as Bloom shows, where the server lets it ask.
    fn read_capped(&self, rows: impl Fn(Option<i32>) -> Operation) -> Result<CatalogMetadata> {
        let limit = self.row_cap()?.map(|cap| cap.min(ROW_CARDS)).filter(|limit| *limit > 0);
        let answer = self.read(rows(limit));
        if limit.is_some() && answer.as_ref().is_err_and(|error| matches!(error.http_status(), Some(400 | 422))) {
            // The server that reported the cap was rolled back or reconfigured.
            self.account.home.row_cap.set(None);
            return Ok(self.read(rows(None))?.metadata);
        }
        Ok(answer?.metadata)
    }

    fn row_cap(&self) -> Result<Option<i32>> {
        let read = || match self.read(Operation::HomeCapabilities) {
            Ok(response) => Ok(match response.metadata {
                CatalogMetadata::HomeCapabilities { section_item_limit_max } => section_item_limit_max,
                _ => None,
            }),
            Err(error) if error.means_missing() => Ok(None),
            Err(error) => Err(error),
        };
        match self.account.home.row_cap.get_or_read(|_| true, read) {
            Err(ServiceError::SessionChanged) => Err(ServiceError::SessionChanged),
            // Other failures cost only the cap, and the next load asks again.
            answer => Ok(answer.unwrap_or(None)),
        }
    }

    /// Bloom's own rows, for providers without a layout (Jellyfin): favorites, then movie
    /// recommendations.
    fn assembled_home(&self, request: &HomeRequest) -> Result<Vec<MediaRow>> {
        let favorites = self.supports_favorites_row() && self.config().home_favorites_row_enabled();
        let recommends = self.supports_recommendations() && self.config().home_recommendations_enabled();
        let libraries = if recommends { distinct(&request.movie_library_ids) } else { Vec::new() };
        let (favorites, picks) = parallel::both(
            || favorites.then(|| self.favorites_row()),
            || (!libraries.is_empty()).then(|| self.recommendation_rows(&libraries, request.reload_picks)),
        );
        let failure = match (&favorites, &picks) {
            (Some(Err(error)), None | Some(Err(_))) | (None, Some(Err(error))) => Some(error.clone()),
            _ => None,
        };
        if let Some(error) = failure {
            return Err(error);
        }
        let mut rows: Vec<MediaRow> = favorites.and_then(Result::ok).flatten().into_iter().collect();
        rows.extend(picks.and_then(Result::ok).unwrap_or_default());
        Ok(rows)
    }

    /// Favorite movies and series, last played first and never played ones by name.
    fn favorites_row(&self) -> Result<Option<MediaRow>> {
        let favorites = LibraryQuery {
            favorite: ProviderCatalogTriState::Yes,
            include_item_types: titles(),
            recursive: true,
            sort_by: LibrarySort::DatePlayed,
            sort_order: SortOrder::Descending,
            limit: ROW_CARDS,
            include_heavy_fields: false,
            ..LibraryQuery::default()
        };
        Ok(row(FAVORITES_ROW_ID, "Favorites", self.read_items(Operation::Items(Box::new(favorites)))?))
    }

    /// Fails only when no library answered. What one answered last stands in for a failure.
    fn recommendation_rows(&self, libraries: &[String], reload: bool) -> Result<Vec<MediaRow>> {
        let mut sorted = libraries.to_vec();
        sorted.sort_unstable();
        let fresh = {
            let mut known = lock(&self.account.home.recommendations);
            if reload {
                // Also when this read fails, the next one must not reuse them.
                known.read_at = None;
            }
            let lifetime = Duration::from_millis(recommendations::CACHE_LIFETIME_MS as u64);
            known.libraries == sorted && known.read_at.is_some_and(|read_at| self.now() < read_at + lifetime)
        };
        if !fresh {
            self.read_recommendations(libraries, sorted)?;
        }
        let known = lock(&self.account.home.recommendations);
        let filter =
            Filter { similar_rows_work: known.similar_rows_work, allowed_item_ids: Some(known.allowed.clone()) };
        Ok(recommendations::rows(&known.categories(libraries), &filter))
    }

    fn read_recommendations(&self, libraries: &[String], sorted: Vec<String>) -> Result<()> {
        let (version, answers) = parallel::both(
            || self.server_version(),
            || parallel::each(libraries, AT_ONCE, |library| self.read_categories(library)),
        );
        let mut complete = version.is_ok() && answers.iter().all(Result::is_ok);
        let result = match answers.iter().rev().find_map(|answer| answer.as_ref().err()) {
            Some(error) if answers.iter().all(Result::is_err) => Err(error.clone()),
            _ => Ok(()),
        };
        let categories = {
            let mut known = lock(&self.account.home.recommendations);
            for (library, answer) in libraries.iter().zip(answers) {
                if let Ok(categories) = answer {
                    known.by_library.insert(library.clone(), categories);
                }
            }
            known.categories(libraries)
        };
        // Jellyfin finds similar titles in every library the account may open, and a parent only
        // picks what they are similar to. Home keeps those in the libraries it shows.
        let ids = recommendations::item_ids(&categories);
        let batches: Vec<_> = libraries
            .iter()
            .flat_map(|library| ids.chunks(recommendations::MEMBERSHIP_BATCH_SIZE).map(move |ids| (library, ids)))
            .collect();
        let members = parallel::each(&batches, AT_ONCE, |(library, ids)| {
            let library_id = (*library).clone();
            match self.read(Operation::LibraryMembership { library_id, item_ids: ids.to_vec() })?.metadata {
                CatalogMetadata::LibraryMembership(members) => Ok(members),
                _ => Err(ServiceError::InvalidResponse(String::new())),
            }
        });
        complete &= members.iter().all(Result::is_ok);
        let mut allowed: HashSet<String> = members.into_iter().flatten().flatten().collect();
        if !self.session.is_current() {
            return Err(ServiceError::SessionChanged);
        }
        let mut known = lock(&self.account.home.recommendations);
        if !complete && known.libraries == sorted {
            // What was known to lie in these libraries still does.
            allowed.extend(known.allowed.drain());
        }
        known.libraries = sorted;
        known.allowed = allowed;
        known.similar_rows_work = recommendations::similar_rows_work(&version.unwrap_or_default());
        known.read_at = complete.then(|| self.now());
        result
    }

    fn read_categories(&self, library_id: &str) -> Result<Vec<Category>> {
        let answer = self.read(Operation::MovieRecommendations {
            library_id: library_id.to_owned(),
            rows: recommendations::CATEGORIES_PER_LIBRARY as i32,
            cards_per_row: recommendations::MAX_ITEMS as i32,
        })?;
        let CatalogMetadata::MovieRecommendations(rows) = answer.metadata else {
            return Err(ServiceError::InvalidResponse(String::new()));
        };
        let categories = rows.into_iter().map(|row| Category {
            recommendation_type: row.recommendation_type.as_str().into(),
            items: self.map_items(&row.items),
            baseline_item_name: row.baseline_item_name,
        });
        Ok(categories.collect())
    }

    /// The server's version, asked once per session.
    pub(super) fn server_version(&self) -> Result<String> {
        self.cache.server_version.get_or_read(
            |_| true,
            || match self.read(Operation::ServerInfo)?.metadata {
                CatalogMetadata::ServerInfo { version, .. } if !version.is_empty() => Ok(version),
                _ => Err(ServiceError::InvalidResponse(String::new())),
            },
        )
    }

    pub fn supports_library_rows(&self) -> bool {
        self.supports(ProviderCapability::LibrarySections)
    }

    /// The rows a profile curates for a library (Silo); none elsewhere.
    pub fn library_rows(&self, library_id: &str) -> Result<Vec<MediaRow>> {
        if !self.supports_library_rows() || library_id.trim().is_empty() {
            return Ok(Vec::new());
        }
        let library_id = library_id.to_owned();
        let sections = |card_limit| Operation::LibrarySections { library_id: library_id.clone(), card_limit };
        match self.read_capped(sections)? {
            CatalogMetadata::LibrarySections(rows) => Ok(rows.iter().filter_map(|row| self.library_row(row)).collect()),
            _ => Err(ServiceError::InvalidResponse(String::new())),
        }
    }

    fn library_row(&self, wire: &CatalogRow) -> Option<MediaRow> {
        Some(MediaRow {
            section_type: wire.section_type.clone(),
            featured: wire.featured,
            total_count: wire.total_count,
            has_more: wire.has_more,
            ..row(&wire.id, &wire.title, self.map_items(&wire.items))?
        })
    }

    /// Every title of one of [`Self::library_rows`].
    pub fn library_row_items(&self, library_id: &str, section_id: &str) -> Result<Vec<MediaItem>> {
        if !self.supports_library_rows() {
            return Err(ServiceError::Unsupported("The active provider has no library rows.".into()));
        }
        self.read_items(Operation::LibrarySectionItems {
            library_id: library_id.to_owned(),
            section_id: section_id.to_owned(),
        })
    }
}

impl Recommendations {
    /// By library, in the order Home shows them.
    fn categories(&self, libraries: &[String]) -> Vec<Vec<Category>> {
        libraries.iter().map(|library| self.by_library.get(library).cloned().unwrap_or_default()).collect()
    }
}

/// A row without cards does not show.
fn row(id: &str, title: &str, items: Vec<MediaItem>) -> Option<MediaRow> {
    if items.is_empty() {
        log::debug!(target: LIBRARY, "The row {id} is empty");
        return None;
    }
    Some(MediaRow { section_id: id.to_owned(), title: title.to_owned(), items, ..MediaRow::default() })
}
