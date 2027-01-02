//! Shuffles: the server's own, and random pages for those Bloom keeps.

use bloom_models::provider::ProviderCatalogOperation as Operation;
use bloom_models::{Shuffle, ShufflePage, ShuffleScope};

use super::Library;
use crate::error::{Result, ServiceError};

impl Library {
    pub fn create_shuffle(&self, scope: &ShuffleScope) -> Result<Shuffle> {
        self.read_shuffle(Operation::CreateShuffle { scope: scope.kind, scope_id: scope.id.clone() })
    }

    pub fn shuffle(&self, shuffle_id: &str) -> Result<Shuffle> {
        self.read_shuffle(Operation::GetShuffle { shuffle_id: shuffle_id.to_owned() })
    }

    /// Moves on after `finished_id`, the item that played.
    pub fn advance_shuffle(&self, shuffle_id: &str, finished_id: &str) -> Result<Shuffle> {
        self.read_shuffle(Operation::AdvanceShuffle {
            shuffle_id: shuffle_id.to_owned(),
            finished_id: finished_id.to_owned(),
        })
    }

    /// Replaces `next_id`, the item announced to come next.
    pub fn skip_shuffle_item(&self, shuffle_id: &str, next_id: &str) -> Result<Shuffle> {
        self.read_shuffle(Operation::SkipShuffleItem { shuffle_id: shuffle_id.to_owned(), next_id: next_id.to_owned() })
    }

    /// Stops a shuffle. A failure costs nothing: the server drops those left alone for a week.
    pub fn delete_shuffle(&self, shuffle_id: &str) -> Result<()> {
        self.read(Operation::DeleteShuffle { shuffle_id: shuffle_id.to_owned() }).map(drop)
    }

    /// Random movies and episodes of a scope, for a shuffle Bloom keeps itself.
    pub fn shuffle_items(&self, scope: &ShuffleScope, limit: i32) -> Result<ShufflePage> {
        let response = self.read(Operation::ShuffleItems { scope: scope.kind, scope_id: scope.id.clone(), limit })?;
        Ok(ShufflePage { items: self.map_items(&response.raw_items), total: response.total })
    }

    fn read_shuffle(&self, operation: Operation) -> Result<Shuffle> {
        let answer = self.read(operation)?;
        let shuffle = self.session.adapter().map_shuffle(&answer.raw_item.into(), self.connection_id());
        shuffle.ok_or_else(|| ServiceError::InvalidResponse(String::new()))
    }
}
