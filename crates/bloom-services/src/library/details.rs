//! What a title's page shows.

use bloom_models::provider::{
    CatalogMetadata, CatalogPage, ProviderCatalogOperation as Operation, ProviderDetailMapping, ProviderKind,
};
use bloom_models::{Chapter, Extra, MediaItem, Person, Secret};
use bloom_policy::episodes::next_episode;
use bloom_rt::parallel;
use serde_json::Value;

use super::AT_ONCE;
use super::Library;
use super::capabilities::{Capability, Document};
use super::items::first_error_if_all_failed;
use super::request::{Fetched, Reading};
use crate::error::{Result, ServiceError};
use crate::sync::lock;

/// One title, read for its page.
#[derive(Clone, Debug)]
pub struct Detail {
    pub item: MediaItem,
    /// Set while it is unknown whether the server has more artwork for this title. Show the item,
    /// then [`DetailArtwork::load`] the rest.
    pub artwork: Option<DetailArtwork>,
}

/// More artwork a detail may have, once the server says that it may be used (Silo).
#[derive(Clone)]
pub struct DetailArtwork {
    library: Library,
    raw_item: Value,
}

impl DetailArtwork {
    /// Asks the server and answers the title mapped again with all its artwork, or `None` when
    /// there is no more.
    pub fn load(&self) -> Option<MediaItem> {
        let library = &self.library;
        match library.capability(Document::Images).ok()? {
            Capability::Known(known) if allows_extended_artwork(known.as_ref()) => {
                library.map_detail(&self.raw_item, true)
            }
            _ => None,
        }
    }
}

impl std::fmt::Debug for DetailArtwork {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DetailArtwork").finish_non_exhaustive()
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Extras {
    pub items: Vec<Extra>,
    /// False when a part could not be read, so this list must not replace a fuller one.
    pub complete: bool,
}

/// Where to play a series' theme songs from.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ThemeSongs {
    pub urls: Vec<Secret>,
    /// Each URL plays once (Silo): ask again for the next play.
    pub single_use: bool,
}

impl Library {
    /// A movie, series, season or episode with everything its page shows. `NotModified` when the
    /// last answer still holds; see [`Self::forget_item`].
    pub fn detail(&self, item_id: &str) -> Result<Fetched<Detail>> {
        let answer = self.fetch(whole_item(item_id), Reading { validated: true, ..Reading::default() })?;
        let Fetched::Changed(response) = answer else { return Ok(Fetched::NotModified) };
        let raw_item = Value::Object(response.raw_item);
        // Providers without an image capability (Jellyfin) map their details whole.
        let gated = self.serves(&Operation::ImageCapabilities);
        let known = if gated { self.known_capability(Document::Images) } else { None };
        let extended = !gated || known.as_ref().is_some_and(|known| allows_extended_artwork(known.as_ref()));
        let item = self
            .map_detail(&raw_item, extended)
            .ok_or_else(|| ServiceError::InvalidResponse("The server sent an unreadable title.".into()))?;
        // The title is never held back for the capability.
        let waits = gated && known.is_none() && (item.is_movie() || item.is_series());
        let artwork = waits.then(|| DetailArtwork { library: self.clone(), raw_item });
        Ok(Fetched::Changed(Detail { item, artwork }))
    }

    fn map_detail(&self, raw_item: &Value, extended_artwork: bool) -> Option<MediaItem> {
        let mapping = ProviderDetailMapping { extended_artwork };
        self.session.adapter().map_media_detail(raw_item, self.connection_id(), mapping)
    }

    /// Makes the next [`Self::detail`] of this title answer in full: Bloom no longer has it, or
    /// changed it.
    pub fn forget_item(&self, item_id: &str) {
        self.forget_validators(whole_item(item_id));
    }

    pub fn chapters(&self, item_id: &str) -> Result<Vec<Chapter>> {
        if item_id.is_empty() {
            return Err(ServiceError::refused("Item ID is empty"));
        }
        let response = self.read(Operation::Chapters { item_id: item_id.to_owned() })?;
        Ok(self.session.adapter().map_chapters_from_item(&response.raw_item.into(), self.connection_id(), item_id))
    }

    /// The library an item lies in.
    pub fn library_of(&self, item_id: &str) -> Result<String> {
        let response = self.read(Operation::ResolveLibrary { item_id: item_id.to_owned() })?;
        self.session
            .adapter()
            .map_library_id_from_ancestors(&response.raw_items)
            .ok_or_else(|| ServiceError::refused("Library ancestor not found"))
    }

    pub fn similar(&self, item_id: &str, limit: i32) -> Result<Vec<MediaItem>> {
        self.read_items(Operation::SimilarItems { item_id: item_id.to_owned(), limit: limit.max(1) })
    }

    /// Recommendations for someone who watched this title; similar ones where the provider makes
    /// no difference.
    pub fn because_watched(&self, item_id: &str, limit: i32) -> Result<Vec<MediaItem>> {
        let native = Operation::BecauseWatched { item_id: item_id.to_owned(), limit: limit.max(1) };
        if self.serves(&native) { self.read_items(native) } else { self.similar(item_id, limit) }
    }

    /// Local trailers, then the other extras. Empty where a detail carries them already (Silo).
    pub fn extras(&self, item_id: &str) -> Result<Extras> {
        if item_id.is_empty() {
            return Err(ServiceError::refused("Item ID is empty"));
        }
        let operations: Vec<Operation> = [
            Operation::LocalTrailers { item_id: item_id.to_owned() },
            Operation::SpecialFeatures { item_id: item_id.to_owned() },
        ]
        .into_iter()
        .filter(|operation| self.serves(operation))
        .collect();
        let answers = parallel::each(&operations, AT_ONCE, |operation| {
            let response = self.read(operation.clone())?;
            Ok(self.session.adapter().map_extras(&response.raw_items, self.connection_id(), item_id))
        });
        if let Some(error) = first_error_if_all_failed(&answers) {
            return Err(error);
        }
        let complete = answers.iter().all(Result::is_ok);
        let mut items: Vec<Extra> = Vec::new();
        for extra in answers.into_iter().flatten().flatten() {
            if items.iter().all(|known| known.media != extra.media) {
                items.push(extra);
            }
        }
        Ok(Extras { items, complete })
    }

    /// The episode to watch next in a series, other than `after`, which is the one playing or just
    /// finished.
    pub fn next_unplayed_episode(&self, series_id: &str, after: Option<&str>) -> Result<Option<MediaItem>> {
        let native = Operation::NextUnplayedEpisode { series_id: series_id.to_owned() };
        let episodes = if self.serves(&native) { self.read_items(native)? } else { self.every_episode(series_id)? };
        Ok(next_episode(&episodes, after).cloned())
    }

    /// The episodes of every season, where the provider has no list for a whole series (Silo).
    fn every_episode(&self, series_id: &str) -> Result<Vec<MediaItem>> {
        let seasons = self.read_items(Operation::Seasons { series_id: series_id.to_owned() })?;
        let seasons: Vec<String> = seasons.iter().map(|season| season.item_id().to_owned()).collect();
        let episodes = parallel::each(&super::items::distinct(&seasons), AT_ONCE, |season| {
            self.read_items(Operation::Episodes { season_id: season.clone() })
        });
        Ok(episodes.into_iter().collect::<Result<Vec<_>>>()?.into_iter().flatten().collect())
    }

    pub fn person(&self, person_id: &str) -> Result<Person> {
        let response = self.read(Operation::Person { person_id: person_id.to_owned() })?;
        self.session
            .adapter()
            .map_person(&response.raw_item.into(), self.connection_id())
            .ok_or_else(|| ServiceError::InvalidResponse("The server sent an unreadable person.".into()))
    }

    /// The movies and series of a person, newest first. Continue with `start_index` or, where the
    /// last page gave one, its cursor.
    pub fn person_items(&self, person_id: &str, start_index: i32, cursor: &str, limit: i32) -> Result<super::ItemPage> {
        let page = CatalogPage { start_index: start_index.max(0), cursor: cursor.to_owned(), limit: limit.max(1) };
        self.read_page(Operation::PersonItems { person_id: person_id.to_owned(), page })
    }

    /// The theme songs of a series. Silo gives one playable URL at a time, and any failure there
    /// just means silence.
    pub fn theme_songs(&self, series_id: &str) -> Result<ThemeSongs> {
        if self.kind() == ProviderKind::Silo {
            let url = self.theme_song_grant(series_id);
            return match url {
                Err(ServiceError::SessionChanged) => Err(ServiceError::SessionChanged),
                url => Ok(ThemeSongs { urls: url.ok().flatten().into_iter().collect(), single_use: true }),
            };
        }
        let songs = self.read_items(Operation::ThemeSongs { item_id: series_id.to_owned() })?;
        let urls = songs.iter().filter_map(|song| self.stream_url(song.item_id())).collect();
        Ok(ThemeSongs { urls, single_use: false })
    }

    fn theme_song_grant(&self, series_id: &str) -> Result<Option<Secret>> {
        if !self.theme_songs_allowed()? {
            return Ok(None);
        }
        let songs = self.read(Operation::ThemeSongs { item_id: series_id.to_owned() })?;
        let CatalogMetadata::ThemeSongs { owner_id } = songs.metadata else { return Ok(None) };
        let Some(theme_id) = songs.raw_items.first().and_then(|song| song["id"].as_str()) else { return Ok(None) };
        let grant = Operation::ThemeSongPlayback { owner_id, theme_id: theme_id.to_owned() };
        let CatalogMetadata::ThemeSongPlayback { url, .. } = self.read(grant)?.metadata else { return Ok(None) };
        Ok(self.session.adapter().theme_song_url(&self.session.connection().base_url, url.expose()))
    }

    fn theme_songs_allowed(&self) -> Result<bool> {
        let reading = Reading { validated: true, ..Reading::default() };
        let answer = self.fetch(Operation::ThemeSongsCapability, reading)?;
        let mut known = lock(&self.cache.theme_songs_capability);
        if let Fetched::Changed(response) = answer {
            *known = Some(response.metadata == CatalogMetadata::Allowed(true));
        }
        Ok(known.unwrap_or(false))
    }
}

/// A title with everything its page shows.
fn whole_item(item_id: &str) -> Operation {
    Operation::Item { item_id: item_id.to_owned(), fields: Vec::new() }
}

fn allows_extended_artwork(capability: Option<&CatalogMetadata>) -> bool {
    matches!(capability, Some(CatalogMetadata::ImageCapabilities { extended_item_artwork: true }))
}
