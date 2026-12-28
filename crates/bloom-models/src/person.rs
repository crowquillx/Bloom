//! People: credits, person pages and people search.

use serde::{Deserialize, Serialize};

use crate::artwork::ArtworkRef;
use crate::keys;
use crate::media::{MediaRef, ProviderIds};

/// A person. Credits carry `role` and `kind`; person pages and search add the biography fields.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Person {
    /// The item ID is the person's ID (`personId` in JSON), empty for a credit without one.
    #[serde(flatten, with = "keys::person_ref")]
    pub media: MediaRef,
    pub name: String,
    /// The character, or a crew member's job.
    pub role: String,
    /// `Actor`, `Director`, `Crew`, ...
    pub kind: String,
    #[serde(
        deserialize_with = "crate::artwork::valid_ref",
        skip_serializing_if = "Option::is_none"
    )]
    pub artwork: Option<ArtworkRef>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub artwork_thumbhash: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub overview: String,
    /// `YYYY-MM-DD`.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub birth_date: String,
    /// `YYYY-MM-DD`.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub death_date: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub birthplace: String,
    #[serde(skip_serializing_if = "ProviderIds::is_empty")]
    pub provider_ids: ProviderIds,
}

impl Person {
    pub fn person_id(&self) -> &str {
        &self.media.item_id
    }
}
