//! Searching titles and people, and the letters of a list.

use bloom_models::provider::{CatalogMetadata, ProviderCatalogOperation as Operation, ProviderCatalogQuery};
use bloom_models::{LetterIndex, MediaItem, Person, library};
use bloom_policy::search_scope::{merge_library_results, searchable_library_ids};
use bloom_rt::parallel;
use std::time::Duration;

use super::AT_ONCE;
use super::Library;
use super::capabilities::Capability;
use super::items::{first_error_if_all_failed, titles};
use super::query::ItemQuery;
use super::request::Patience;
use crate::error::{Result, ServiceError};
use crate::sync::lock;

/// More titles than this are not downloaded only to index them.
const MAX_INDEXED_TITLES: i32 = 5000;
/// The sort names of a whole library are one large answer.
const LETTERS_ATTEMPT: Duration = Duration::from_secs(60);

#[derive(Clone, Debug, Default, PartialEq)]
pub struct TitleMatches {
    pub movies: Vec<MediaItem>,
    pub series: Vec<MediaItem>,
}

impl Library {
    /// Movies and series matching `term`, best first. Leaves out `excluded` libraries and those of
    /// kinds Bloom has no use for; then each remaining one is searched and their results take
    /// turns.
    pub fn search(&self, term: &str, limit: i32, excluded: &[String]) -> Result<TitleMatches> {
        let ranked = self.search_ranked(term, limit, excluded)?;
        let (movies, others): (Vec<_>, Vec<_>) = ranked.into_iter().partition(MediaItem::is_movie);
        let series = others.into_iter().filter(MediaItem::is_series).collect();
        Ok(TitleMatches { movies, series })
    }

    /// The same as one ranked list, for merging with other servers.
    pub fn search_ranked(&self, term: &str, limit: i32, excluded: &[String]) -> Result<Vec<MediaItem>> {
        let term = term.trim();
        if term.is_empty() {
            return Ok(Vec::new());
        }
        let query =
            ProviderCatalogQuery { search_term: term.to_owned(), limit, include_item_types: titles(), ..self.query() };
        match self.search_scope(excluded)? {
            None => self.read_items(Operation::Search, &query),
            Some(libraries) => {
                let answers = parallel::each(&libraries, AT_ONCE, |library| {
                    self.read_items(
                        Operation::Search,
                        &ProviderCatalogQuery { parent_id: library.clone(), ..query.clone() },
                    )
                });
                if let Some(error) = first_error_if_all_failed(&answers) {
                    return Err(error);
                }
                let answers = answers.into_iter().map(Result::unwrap_or_default).collect();
                Ok(merge_library_results(answers, usize::try_from(limit).ok().filter(|limit| *limit > 0)))
            }
        }
    }

    /// The libraries to search one by one, or `None` when none is left out. Until this
    /// connection's libraries are known it lists them, rather than assume that all are supported.
    fn search_scope(&self, excluded: &[String]) -> Result<Option<Vec<String>>> {
        let unsupported = lock(&self.cache.unsupported_libraries).clone();
        if excluded.is_empty() && unsupported.is_some_and(|unsupported| unsupported.is_empty()) {
            return Ok(None);
        }
        let views = self.all_libraries()?;
        if excluded.is_empty() && library::unsupported_library_ids(&views).is_empty() {
            return Ok(None);
        }
        Ok(Some(searchable_library_ids(&library::supported_libraries(views), excluded)))
    }

    /// People matching `term`. Silo limits them to movie and series credits the viewer can see only
    /// when it says so; otherwise people from books and music would show, so none do.
    pub fn search_people(&self, term: &str, limit: i32) -> Result<Vec<Person>> {
        let term = term.trim();
        if term.is_empty() {
            return Ok(Vec::new());
        }
        if self.serves(Operation::CatalogSearchCapabilities, &self.query()) {
            match self.capability(Operation::CatalogSearchCapabilities)? {
                Capability::Known(Some(CatalogMetadata::SearchCapabilities { people_media_scope: true, .. })) => {}
                _ => return Ok(Vec::new()),
            }
        }
        let query = ProviderCatalogQuery { search_term: term.to_owned(), limit, ..self.query() };
        let response = self.read(Operation::PersonSearch, &query)?;
        Ok(self.session.adapter().map_people(&response.raw_items, self.connection_id()))
    }

    /// Where each letter starts in this list, which must be sorted by title.
    pub fn letters(&self, query: &ItemQuery) -> Result<LetterIndex> {
        let query =
            ProviderCatalogQuery { start_index: 0, limit: 0, use_cache_validation: false, ..self.items_query(query) };
        if let Err(unsupported) = self.catalog().create_request(Operation::LibraryLetters, &query) {
            return Err(ServiceError::Unsupported(unsupported.0));
        }
        if self.serves(Operation::CatalogSearchCapabilities, &self.query()) {
            match self.capability(Operation::CatalogSearchCapabilities)? {
                Capability::Known(Some(CatalogMetadata::SearchCapabilities { letter_index: true, .. })) => {}
                Capability::Known(_) => {
                    return Err(ServiceError::Unsupported("The server has no letter index.".into()));
                }
                Capability::Unavailable => {
                    return Err(ServiceError::refused("The server's letter index is unavailable."));
                }
            }
        }
        // Counted first where the index is built from the whole list (Jellyfin), which is then
        // downloaded once: a retry would start over.
        let mut patience = Patience::default();
        if self.serves(Operation::LibraryLetterCount, &query) {
            if self.read(Operation::LibraryLetterCount, &query)?.total > MAX_INDEXED_TITLES {
                return Err(ServiceError::refused("The library is too large for a letter index."));
            }
            patience = Patience { once: true, attempt: Some(LETTERS_ATTEMPT) };
        }
        match self.read_with(Operation::LibraryLetters, &query, patience)?.metadata {
            CatalogMetadata::Letters(index) => Ok(index),
            _ => Err(ServiceError::InvalidResponse(String::new())),
        }
    }
}
