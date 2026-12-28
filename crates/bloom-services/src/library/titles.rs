//! What the viewer changes on titles, their history and their taste.
//!
//! None of these writes is repeated on its own. One that answers `SessionChanged` may still have
//! landed.

use bloom_models::MediaItem;
use bloom_models::provider::{
    CatalogMetadata, HomeSurface, ProviderCapability, ProviderCatalogOperation as Operation, ProviderCatalogQuery,
};

use super::{ItemPage, Library, LibraryEvent};
use crate::error::Result;

/// What a Home card's menu can offer for a title of this connection.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HomeCardCapabilities {
    /// A card can be hidden from its row, and shown again.
    pub dismissals: bool,
    /// The resume position can be cleared.
    pub resume_reset: bool,
    pub watchlist: bool,
    pub not_interested: bool,
}

impl Library {
    /// A series takes its episodes along.
    pub fn set_watched(&self, item_id: &str, watched: bool) -> Result<()> {
        self.set(Operation::SetWatched, item_id, watched)?;
        self.emit(LibraryEvent::WatchedChanged { media: self.media(item_id), watched });
        Ok(())
    }

    pub fn set_favorite(&self, item_id: &str, favorite: bool) -> Result<()> {
        self.set(Operation::SetFavorite, item_id, favorite)?;
        self.emit(LibraryEvent::FavoriteChanged { media: self.media(item_id), favorite });
        Ok(())
    }

    pub fn set_in_watchlist(&self, item_id: &str, in_watchlist: bool) -> Result<()> {
        self.set(Operation::SetWatchlist, item_id, in_watchlist)?;
        self.emit(LibraryEvent::WatchlistChanged { media: self.media(item_id), in_watchlist });
        Ok(())
    }

    pub fn set_not_interested(&self, item_id: &str, not_interested: bool) -> Result<()> {
        self.set(Operation::SetNotInterested, item_id, not_interested)?;
        self.emit(LibraryEvent::NotInterestedChanged { media: self.media(item_id), not_interested });
        Ok(())
    }

    fn set(&self, operation: Operation, item_id: &str, value: bool) -> Result<()> {
        self.read(operation, &ProviderCatalogQuery { state_value: value, ..self.item(item_id) }).map(drop)
    }

    /// Rates a title on this connection's [`Self::rating_scale`]; 0 removes the rating.
    pub fn set_rating(&self, item_id: &str, rating: i32) -> Result<()> {
        let query = ProviderCatalogQuery { rating_value: rating, ..self.item(item_id) };
        if let Err(error) = self.read(Operation::SetUserRating, &query) {
            // Silo answers 503 without a ratings service, and older servers have no such route.
            if error.means_missing() || error.http_status() == Some(503) {
                self.hide_ratings();
            }
            return Err(error);
        }
        self.emit(LibraryEvent::RatingChanged { media: self.media(item_id), rating });
        Ok(())
    }

    pub fn home_card_capabilities(&self) -> HomeCardCapabilities {
        HomeCardCapabilities {
            dismissals: self.supports(ProviderCapability::HomeDismissals),
            resume_reset: self.supports(ProviderCapability::ResumeItems) && !self.account.home.lacks_resume_reset(),
            watchlist: self.supports(ProviderCapability::Watchlist),
            not_interested: self.supports_not_interested(),
        }
    }

    /// Hides a card from a Home row, or shows it again. Continue Watching needs the card's
    /// `progress_updated_at` and Next Up its series.
    pub fn set_home_dismissed(&self, surface: HomeSurface, item: &MediaItem, dismissed: bool) -> Result<()> {
        let query = ProviderCatalogQuery {
            home_surface: Some(surface),
            series_id: item.series_id.clone(),
            progress_updated_at: item.progress_updated_at.clone(),
            state_value: dismissed,
            ..self.item(item.item_id())
        };
        self.read(Operation::SetHomeDismissal, &query).map(drop)
    }

    /// Forgets how far the viewer got, without changing whether they watched it.
    pub fn clear_resume_position(&self, item_id: &str) -> Result<()> {
        let answer = self.read(Operation::ClearResumePosition, &self.item(item_id));
        if answer.as_ref().is_err_and(|error| error.means_missing()) {
            // Silo's compatibility listener has no such route.
            self.account.home.set_lacks_resume_reset();
        }
        answer.map(drop)
    }

    /// Whether the history is read library by library and by index (Jellyfin), rather than as one
    /// list by cursor.
    pub fn history_is_by_library(&self) -> bool {
        self.supports(ProviderCapability::LibraryScopedHistory)
    }

    /// What the viewer watched, last first.
    pub fn watch_history(&self, library_id: &str, start_index: i32, cursor: &str, limit: i32) -> Result<ItemPage> {
        let mut query = ProviderCatalogQuery { limit: limit.max(1), ..self.query() };
        if self.history_is_by_library() {
            query.parent_id = library_id.to_owned();
            query.start_index = start_index.max(0);
        } else {
            query.cursor = cursor.to_owned();
        }
        self.read_page(Operation::WatchHistory, &query)
    }

    /// Removes a title, and a series' episodes with it, from the history. The server also clears
    /// its watched state and resume points.
    pub fn remove_from_history(&self, item_id: &str) -> Result<()> {
        self.read(Operation::RemoveFromWatchHistory, &self.item(item_id))?;
        self.emit(LibraryEvent::WatchedChanged { media: self.media(item_id), watched: false });
        self.emit(LibraryEvent::RemovedFromHistory { media: self.media(item_id) });
        Ok(())
    }

    pub fn supports_taste_seed(&self) -> bool {
        self.serves(Operation::TasteSeedItems, &self.query())
    }

    /// Names whose favorites these are in the settings: this connection and profile.
    pub fn taste_seed_scope(&self) -> Option<String> {
        self.supports_taste_seed().then(|| self.profile_scope())
    }

    /// Whether the profile has no favorites yet, so recommendations have nothing to go by.
    pub fn needs_taste_seed(&self) -> Result<bool> {
        let response = self.read(Operation::TasteSeedFavorites, &self.query())?;
        Ok(response.metadata == CatalogMetadata::TasteSeedFavorites { has_favorites: false })
    }

    /// Well-known titles to pick favorites from.
    pub fn taste_seed_items(&self, cursor: &str, limit: i32) -> Result<ItemPage> {
        let query = ProviderCatalogQuery { cursor: cursor.to_owned(), limit: limit.max(1), ..self.query() };
        self.read_page(Operation::TasteSeedItems, &query)
    }

    /// Makes the picks favorites and has the server learn from them.
    pub fn submit_taste_seed(&self, item_ids: &[String]) -> Result<()> {
        self.read(Operation::SubmitTasteSeed, &ProviderCatalogQuery { item_ids: item_ids.to_vec(), ..self.query() })?;
        for item_id in item_ids {
            self.emit(LibraryEvent::FavoriteChanged { media: self.media(item_id), favorite: true });
        }
        self.emit(LibraryEvent::TasteSeedSubmitted {
            connection_id: self.connection_id().to_owned(),
            item_ids: item_ids.to_vec(),
        });
        Ok(())
    }
}
