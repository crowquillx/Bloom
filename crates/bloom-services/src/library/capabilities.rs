//! What a server lets this profile do, where the provider alone does not decide it.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bloom_models::provider::{CatalogMetadata, ProviderCapability, ProviderCatalogOperation as Operation};
use bloom_models::{CollectionKind, ShuffleScopeKind};

use super::Library;
use super::request::Reading;
use crate::error::{Result, ServiceError};
use crate::memo::Memo;
use crate::sync::lock;

/// How long a capability document that failed to load is not asked for again.
const DOCUMENT_RETRY: Duration = Duration::from_secs(5 * 60);
/// How long a server that refused a rating counts as having none.
const RATING_RETRY: Duration = Duration::from_secs(10 * 60);
/// The image capability only adds artwork, so a slow answer is not waited for.
const IMAGE_CAPABILITY_ATTEMPT: Duration = Duration::from_secs(5);

/// Capability documents, read once per session.
#[derive(Default)]
pub(super) struct Documents(Mutex<HashMap<Document, Arc<Memo<Answer>>>>);

/// A capability document that gates more than one feature.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Document {
    Images,
    CatalogSearch,
}

impl Document {
    pub fn operation(self) -> Operation {
        match self {
            Self::Images => Operation::ImageCapabilities,
            Self::CatalogSearch => Operation::CatalogSearchCapabilities,
        }
    }
}

#[derive(Clone)]
enum Answer {
    /// A server without the document has none of its features.
    Known(Option<CatalogMetadata>),
    /// Could not be read, and is not asked for again before then.
    Failed { until: Duration },
}

pub(super) enum Capability {
    Known(Option<CatalogMetadata>),
    /// An earlier read failed a short while ago.
    Unavailable,
}

/// Answers kept across sign-ins.
#[derive(Default)]
pub(super) struct Gates {
    not_interested: Memo<bool>,
    shuffle: Memo<Vec<ShuffleScopeKind>>,
    /// Until when ratings are hidden.
    no_ratings: Mutex<Option<Duration>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RatingScale {
    /// 1 to 5 stars, 0 for none.
    Stars,
    /// 1 or -1, 0 for neither.
    Likes,
}

impl Library {
    /// A capability document. Only the caller whose read failed gets the error.
    pub(super) fn capability(&self, document: Document) -> Result<Capability> {
        let slot = lock(&self.cache.capabilities.0).entry(document).or_default().clone();
        let fresh = |answer: &Answer| match answer {
            Answer::Known(_) => true,
            Answer::Failed { until } => self.now() < *until,
        };
        let reading = match document {
            Document::Images => Reading { once: true, attempt: Some(IMAGE_CAPABILITY_ATTEMPT), ..Reading::default() },
            Document::CatalogSearch => Reading::default(),
        };
        let mut failure = None;
        let answer = slot.get_or_read(fresh, || match self.read_with(document.operation(), reading) {
            Ok(response) => Ok(Answer::Known(Some(response.metadata))),
            Err(error) if error.means_missing() => Ok(Answer::Known(None)),
            // The session is over, and this cache with it.
            Err(ServiceError::SessionChanged) => Err(ServiceError::SessionChanged),
            Err(error) => {
                failure = Some(error);
                Ok(Answer::Failed { until: self.now() + DOCUMENT_RETRY })
            }
        })?;
        match (failure, answer) {
            (Some(error), _) => Err(error),
            (None, Answer::Known(metadata)) => Ok(Capability::Known(metadata)),
            (None, Answer::Failed { .. }) => Ok(Capability::Unavailable),
        }
    }

    /// A capability document if it was read already.
    pub(super) fn known_capability(&self, document: Document) -> Option<Option<CatalogMetadata>> {
        let slot = lock(&self.cache.capabilities.0).get(&document).cloned()?;
        match slot.get()? {
            Answer::Known(metadata) => Some(metadata),
            Answer::Failed { .. } => None,
        }
    }

    /// Whether titles can be marked "Not interested". False until
    /// [`Self::load_not_interested_support`] found out.
    pub fn supports_not_interested(&self) -> bool {
        self.supports(ProviderCapability::NotInterested) && self.account.gates.not_interested.get().unwrap_or(false)
    }

    /// Asks the server once whether the profile may mark titles "Not interested".
    pub fn load_not_interested_support(&self) -> Result<bool> {
        if !self.supports(ProviderCapability::NotInterested) {
            return Ok(false);
        }
        let gate = &self.account.gates.not_interested;
        let known = gate.get().is_some();
        let allowed = gate.get_or_read(
            |_| true,
            || match self.read(Operation::NotInterestedCapability) {
                Ok(response) => Ok(response.metadata == CatalogMetadata::Allowed(true)),
                Err(error) if error.means_missing() => Ok(false),
                Err(error) => Err(error),
            },
        )?;
        if !known {
            self.support_changed();
        }
        Ok(allowed)
    }

    /// How the viewer rates titles here, or `None` when the control should be hidden.
    pub fn rating_scale(&self) -> Option<RatingScale> {
        let hidden = lock(&self.account.gates.no_ratings).is_some_and(|until| self.now() < until);
        if hidden {
            None
        } else if self.supports(ProviderCapability::LikeRatings) {
            Some(RatingScale::Likes)
        } else {
            self.supports(ProviderCapability::StarRatings).then_some(RatingScale::Stars)
        }
    }

    /// The server takes no ratings: hides the control for a while.
    pub(super) fn hide_ratings(&self) {
        *lock(&self.account.gates.no_ratings) = Some(self.now() + RATING_RETRY);
        self.support_changed();
    }

    /// Whether Bloom can shuffle this. A server that keeps shuffles itself is asked by
    /// [`Self::load_shuffle_support`] first.
    pub fn supports_shuffle(&self, scope: ShuffleScopeKind) -> bool {
        if self.has_server_shuffle() {
            self.account.gates.shuffle.get().is_some_and(|scopes| scopes.contains(&scope))
        } else {
            self.supports(ProviderCapability::LocalShuffle)
                && scope.collection_kind().is_none_or(|kind| kind == CollectionKind::BoxSet)
        }
    }

    /// Whether the server keeps shuffles, rather than Bloom.
    pub fn has_server_shuffle(&self) -> bool {
        self.supports(ProviderCapability::ServerShuffle)
    }

    /// Asks the server once what the profile may shuffle.
    pub fn load_shuffle_support(&self) -> Result<()> {
        if !self.has_server_shuffle() {
            return Ok(());
        }
        let gate = &self.account.gates.shuffle;
        let known = gate.get().is_some();
        gate.get_or_read(
            |_| true,
            || match self.read(Operation::ShuffleCapability) {
                Ok(response) => Ok(match response.metadata {
                    CatalogMetadata::ShuffleCapability { allowed: true, scope_kinds } => scope_kinds,
                    _ => Vec::new(),
                }),
                Err(error) if error.means_missing() => Ok(Vec::new()),
                Err(error) => Err(error),
            },
        )?;
        if !known {
            self.support_changed();
        }
        Ok(())
    }
}
