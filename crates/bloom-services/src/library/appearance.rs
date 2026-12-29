//! The looks a Silo profile keeps on its server: the subtitles on this device, which
//! `SubtitleAppearanceSync` decides when to read and write, and the badges on posters.

use std::sync::Mutex;

use bloom_models::provider::{
    CatalogMetadata, ProviderCapability, ProviderCatalogOperation as Operation, ProviderCatalogQuery,
    ProviderCatalogResponse,
};
use bloom_models::{PosterBadgeLayout, SubtitleAppearance};
use bloom_rt::parallel;

use super::Library;
use crate::error::{Result, ServiceError};
use crate::sync::lock;

/// The server's last document. A write sends it back, so that fields Bloom does not know survive.
#[derive(Default)]
pub(super) struct Documents(Mutex<Option<String>>);

impl Library {
    /// Names what an appearance belongs to in the settings: this connection and profile. `None`
    /// where the server keeps none.
    pub fn subtitle_appearance_scope(&self) -> Option<String> {
        self.supports(ProviderCapability::SubtitleAppearance).then(|| self.profile_scope())
    }

    /// Whether a write can keep what Bloom does not know: the document was read before.
    pub fn has_subtitle_appearance_document(&self) -> bool {
        lock(&self.account.appearance.0).is_some()
    }

    /// The appearance that applies to the profile on this device, or `None` when nobody chose one.
    pub fn subtitle_appearance(&self) -> Result<Option<SubtitleAppearance>> {
        self.adopt(self.read(Operation::SubtitleAppearance, &self.query())?)
    }

    /// Overrides the appearance on this device.
    pub fn set_subtitle_appearance(&self, appearance: &SubtitleAppearance) -> Result<()> {
        let query = ProviderCatalogQuery {
            state_value: true,
            subtitle_appearance: Some(appearance.clone()),
            subtitle_appearance_document: lock(&self.account.appearance.0).clone().unwrap_or_default(),
            ..self.query()
        };
        self.adopt(self.read(Operation::SetSubtitleAppearance, &query)?).map(drop)
    }

    /// Removes this device's override, so the profile's own appearance applies again.
    pub fn reset_subtitle_appearance(&self) -> Result<()> {
        self.read(Operation::SetSubtitleAppearance, &self.query())?;
        // The next read brings the profile's document.
        *lock(&self.account.appearance.0) = None;
        Ok(())
    }

    fn adopt(&self, response: ProviderCatalogResponse) -> Result<Option<SubtitleAppearance>> {
        let CatalogMetadata::SubtitleAppearance { appearance, has_value, document, .. } = response.metadata else {
            return Err(ServiceError::InvalidResponse(String::new()));
        };
        *lock(&self.account.appearance.0) = Some(document);
        Ok(has_value.then(|| SubtitleAppearance::default().with(&appearance)))
    }

    /// The badges the profile chose for posters, or `None` where the server knows none. Without
    /// the server-wide defaults the shipped ones apply.
    pub fn poster_badge_layout(&self) -> Result<Option<PosterBadgeLayout>> {
        let query = self.query();
        let read = |operation| self.read(operation, &query).map(|response| response.raw_item.into());
        let (settings, defaults) =
            parallel::both(|| read(Operation::PosterBadgeSettings), || read(Operation::PosterBadgeDefaults));
        Ok(self.session.adapter().map_poster_badge_layout(&settings?, &defaults.unwrap_or_default()))
    }
}
