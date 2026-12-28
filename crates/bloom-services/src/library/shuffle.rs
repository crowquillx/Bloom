//! Shuffles: the server's own, and random pages for those Bloom keeps.

use bloom_models::provider::{ProviderCatalogOperation as Operation, ProviderCatalogQuery};
use bloom_models::{Shuffle, ShufflePage, ShuffleScope};

use super::Library;
use crate::error::Result;

impl Library {
    pub fn create_shuffle(&self, scope: &ShuffleScope) -> Result<Shuffle> {
        self.read_shuffle(Operation::CreateShuffle, self.shuffle_scope(scope))
    }

    pub fn shuffle(&self, shuffle_id: &str) -> Result<Shuffle> {
        self.read_shuffle(Operation::GetShuffle, self.shuffle_card(shuffle_id, ""))
    }

    /// Moves on after `finished_id`, the item that played.
    pub fn advance_shuffle(&self, shuffle_id: &str, finished_id: &str) -> Result<Shuffle> {
        self.read_shuffle(Operation::AdvanceShuffle, self.shuffle_card(shuffle_id, finished_id))
    }

    /// Replaces `next_id`, the item announced to come next.
    pub fn skip_shuffle_item(&self, shuffle_id: &str, next_id: &str) -> Result<Shuffle> {
        self.read_shuffle(Operation::SkipShuffleItem, self.shuffle_card(shuffle_id, next_id))
    }

    /// Stops a shuffle. A failure costs nothing: the server drops those left alone for a week.
    pub fn delete_shuffle(&self, shuffle_id: &str) -> Result<()> {
        self.read(Operation::DeleteShuffle, &self.shuffle_card(shuffle_id, "")).map(drop)
    }

    /// Random movies and episodes of a scope, for a shuffle Bloom keeps itself.
    pub fn shuffle_items(&self, scope: &ShuffleScope, limit: i32) -> Result<ShufflePage> {
        let response =
            self.read(Operation::ShuffleItems, &ProviderCatalogQuery { limit, ..self.shuffle_scope(scope) })?;
        Ok(ShufflePage { items: self.map_items(&response.raw_items), total: response.total })
    }

    fn read_shuffle(&self, operation: Operation, query: ProviderCatalogQuery) -> Result<Shuffle> {
        // Only Silo keeps shuffles.
        Ok(bloom_silo::map_shuffle(&self.read(operation, &query)?.raw_item, self.connection_id()))
    }

    fn shuffle_scope(&self, scope: &ShuffleScope) -> ProviderCatalogQuery {
        ProviderCatalogQuery { shuffle_scope: Some(scope.kind), ..self.within(&scope.id) }
    }

    fn shuffle_card(&self, shuffle_id: &str, content_id: &str) -> ProviderCatalogQuery {
        ProviderCatalogQuery {
            shuffle_id: shuffle_id.to_owned(),
            shuffle_content_id: content_id.to_owned(),
            ..self.query()
        }
    }
}
