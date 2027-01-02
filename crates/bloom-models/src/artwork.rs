//! Artwork identity and the images an item carries.

use std::collections::HashMap;
use std::fmt;
use std::hash::{Hash, Hasher};
use std::sync::{Mutex, MutexGuard, PoisonError};

use base64::Engine;
use base64::alphabet;
use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};
use serde::{Deserialize, Serialize};

use crate::keys::is_default;

named_enum! {
    pub enum ArtworkKind {
        Primary => "primary",
        Thumb => "thumb",
        Backdrop => "backdrop",
        Logo => "logo",
        Chapter => "chapter",
        Person => "person",
        /// A wide banner strip.
        Banner => "banner",
        /// Transparent cut-out art with the title.
        ClearArt => "clearArt",
        /// Transparent disc art.
        Disc => "disc",
        Unknown => "unknown",
    } default Unknown
}

named_enum! {
    pub enum ArtworkOwnerKind {
        MediaItem => "mediaItem",
        Library => "library",
        Person => "person",
        Chapter => "chapter",
        /// A local extra's still. The parent movie or series owns it: the item ID is the parent
        /// and the tag names the still among its extras.
        Extra => "extra",
        /// A collection's poster or backdrop (Silo). No single read returns a collection, so it
        /// cannot be refreshed; the collection list is read again on every visit.
        Collection => "collection",
    } default MediaItem
}

const CACHE_KEY_PREFIX: &str = "artwork:";
const KEY_ENCODING: GeneralPurpose = GeneralPurpose::new(
    &alphabet::URL_SAFE,
    GeneralPurposeConfig::new()
        .with_encode_padding(false)
        .with_decode_padding_mode(DecodePaddingMode::Indifferent),
);

/// Identifies one image without credentials. Token rotation or a new signed URL never changes it.
///
/// Silo images are fetched from a signed URL that expires. That URL is transient: it is not part
/// of equality, hashing, the cache key, `Serialize` or `Debug`. A reference read back from a disk
/// cache has none; [`ArtworkSources`] finds the one a fresh read supplied.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ArtworkRef {
    // Cache keys on disk depend on these fields staying in alphabetical order of their JSON names.
    pub connection_id: String,
    pub index: i32,
    pub item_id: String,
    pub kind: ArtworkKind,
    pub owner_kind: ArtworkOwnerKind,
    /// 0 in models; the image loader sets the width it asks for.
    pub requested_width: i32,
    pub tag: String,
    #[serde(skip)]
    source_url: String,
}

impl ArtworkRef {
    pub fn new(
        connection_id: impl Into<String>,
        item_id: impl Into<String>,
        kind: ArtworkKind,
        tag: impl Into<String>,
    ) -> Self {
        Self {
            connection_id: connection_id.into(),
            item_id: item_id.into(),
            kind,
            tag: tag.into(),
            ..Self::default()
        }
    }

    pub fn with_owner(mut self, owner_kind: ArtworkOwnerKind) -> Self {
        self.owner_kind = owner_kind;
        self
    }

    pub fn with_index(mut self, index: i32) -> Self {
        self.index = index;
        self
    }

    pub fn with_width(mut self, requested_width: i32) -> Self {
        self.requested_width = requested_width;
        self
    }

    /// Attaches the signed fetch URL.
    pub fn with_source_url(mut self, url: impl Into<String>) -> Self {
        self.source_url = url.into();
        self
    }

    /// This reference's own signed fetch URL. Never log or store it.
    pub fn source_url(&self) -> Option<&str> {
        Some(self.source_url.as_str()).filter(|url| !url.is_empty())
    }

    pub fn is_valid(&self) -> bool {
        !self.connection_id.trim().is_empty()
            && !self.item_id.trim().is_empty()
            && self.kind != ArtworkKind::Unknown
            && self.index >= 0
            && self.requested_width >= 0
    }

    /// The image cache key. The bytes are part of the on-disk format.
    pub fn cache_key(&self) -> String {
        let payload = serde_json::to_vec(self).expect("artwork references always serialize");
        format!("{CACHE_KEY_PREFIX}{}", KEY_ENCODING.encode(payload))
    }

    /// The reference a cache key names. It has no URL of its own.
    pub fn from_cache_key(key: &str) -> Option<Self> {
        let payload = KEY_ENCODING
            .decode(key.strip_prefix(CACHE_KEY_PREFIX)?)
            .ok()?;
        serde_json::from_slice(&payload).ok()
    }

    fn any_width(&self) -> Self {
        Self {
            requested_width: 0,
            source_url: String::new(),
            ..self.clone()
        }
    }

    fn identity(&self) -> (&str, &str, ArtworkKind, ArtworkOwnerKind, i32, &str, i32) {
        (
            &self.connection_id,
            &self.item_id,
            self.kind,
            self.owner_kind,
            self.index,
            &self.tag,
            self.requested_width,
        )
    }
}

/// The signed URLs of recently mapped artwork, for equal references that lost theirs. In memory only
/// and bounded: the oldest are forgotten first, and such an image is simply read again.
#[derive(Default)]
pub struct ArtworkSources(Mutex<Generations>);

/// Two generations: a full `recent` becomes `older`, and the `older` before it goes.
#[derive(Default)]
struct Generations {
    recent: HashMap<ArtworkRef, String>,
    older: HashMap<ArtworkRef, String>,
}

impl ArtworkSources {
    /// At least this many of the latest images are remembered, and at most twice as many.
    pub const REMEMBERED: usize = 4096;

    /// Remembers the URLs of the references that carry one, for equal references of any width.
    pub fn remember<'a>(&self, artwork: impl IntoIterator<Item = &'a ArtworkRef>) {
        let mut sources = self.lock();
        for reference in artwork {
            let Some(url) = reference.source_url() else {
                continue;
            };
            if sources.recent.len() >= Self::REMEMBERED {
                sources.older = std::mem::take(&mut sources.recent);
            }
            sources.recent.insert(reference.any_width(), url.to_owned());
        }
    }

    /// The reference's own URL, else the latest one remembered for its image.
    pub fn url_of(&self, artwork: &ArtworkRef) -> Option<String> {
        if let Some(own) = artwork.source_url() {
            return Some(own.to_owned());
        }
        let (sources, image) = (self.lock(), artwork.any_width());
        let known = sources
            .recent
            .get(&image)
            .or_else(|| sources.older.get(&image));
        known.cloned()
    }

    /// Forgets every URL. For the end of a session, so that no other account finds them.
    pub fn clear(&self) {
        *self.lock() = Generations::default();
    }

    fn lock(&self) -> MutexGuard<'_, Generations> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The URLs are signed, so only their number shows.
impl fmt::Debug for ArtworkSources {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let sources = self.lock();
        let count = sources.recent.len() + sources.older.len();
        f.debug_struct("ArtworkSources")
            .field("count", &count)
            .finish()
    }
}

impl PartialEq for ArtworkRef {
    fn eq(&self, other: &Self) -> bool {
        self.identity() == other.identity()
    }
}

impl Eq for ArtworkRef {}

impl Hash for ArtworkRef {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.identity().hash(state);
    }
}

impl fmt::Debug for ArtworkRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ArtworkRef")
            .field("connection_id", &self.connection_id)
            .field("item_id", &self.item_id)
            .field("kind", &self.kind)
            .field("owner_kind", &self.owner_kind)
            .field("index", &self.index)
            .field("tag", &self.tag)
            .field("requested_width", &self.requested_width)
            .finish()
    }
}

/// Reads a reference that names an image. Older caches hold empty objects where there is none.
pub(crate) fn valid_ref<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<ArtworkRef>, D::Error> {
    Ok(Option::<ArtworkRef>::deserialize(deserializer)?.filter(ArtworkRef::is_valid))
}

/// The images of an item, flattened into its JSON. Each named reference is also in `all`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ArtworkSet {
    #[serde(
        rename = "primaryArtwork",
        deserialize_with = "valid_ref",
        skip_serializing_if = "Option::is_none"
    )]
    pub primary: Option<ArtworkRef>,
    #[serde(
        rename = "thumbArtwork",
        deserialize_with = "valid_ref",
        skip_serializing_if = "Option::is_none"
    )]
    pub thumb: Option<ArtworkRef>,
    /// The main backdrop. An episode without its own has its parent's.
    #[serde(
        rename = "backdropArtwork",
        deserialize_with = "valid_ref",
        skip_serializing_if = "Option::is_none"
    )]
    pub backdrop: Option<ArtworkRef>,
    #[serde(
        rename = "logoArtwork",
        deserialize_with = "valid_ref",
        skip_serializing_if = "Option::is_none"
    )]
    pub logo: Option<ArtworkRef>,
    #[serde(
        rename = "bannerArtwork",
        deserialize_with = "valid_ref",
        skip_serializing_if = "Option::is_none"
    )]
    pub banner: Option<ArtworkRef>,
    #[serde(
        rename = "clearArtArtwork",
        deserialize_with = "valid_ref",
        skip_serializing_if = "Option::is_none"
    )]
    pub clear_art: Option<ArtworkRef>,
    #[serde(
        rename = "discArtwork",
        deserialize_with = "valid_ref",
        skip_serializing_if = "Option::is_none"
    )]
    pub disc: Option<ArtworkRef>,
    /// An episode's season poster.
    #[serde(
        rename = "parentPrimaryArtwork",
        deserialize_with = "valid_ref",
        skip_serializing_if = "Option::is_none"
    )]
    pub parent_primary: Option<ArtworkRef>,
    #[serde(
        rename = "parentThumbArtwork",
        deserialize_with = "valid_ref",
        skip_serializing_if = "Option::is_none"
    )]
    pub parent_thumb: Option<ArtworkRef>,
    /// The series poster, owned by the series.
    #[serde(
        rename = "seriesPrimaryArtwork",
        deserialize_with = "valid_ref",
        skip_serializing_if = "Option::is_none"
    )]
    pub series_primary: Option<ArtworkRef>,
    #[serde(
        rename = "seriesThumbArtwork",
        deserialize_with = "valid_ref",
        skip_serializing_if = "Option::is_none"
    )]
    pub series_thumb: Option<ArtworkRef>,
    /// Every reference in provider order, including each further backdrop at its index.
    #[serde(rename = "artwork")]
    pub all: Vec<ArtworkRef>,
    #[serde(rename = "artworkThumbhashes", skip_serializing_if = "is_default")]
    pub thumbhashes: Thumbhashes,
    #[serde(rename = "artworkExpiresAt", skip_serializing_if = "is_default")]
    pub expires_at: ArtworkExpiry,
}

impl ArtworkSet {
    /// Replaces the artwork with that of `newer`, the same detail mapped with more images. A named
    /// image `newer` lacks stays.
    pub fn update_from(&mut self, newer: &ArtworkSet) {
        fn take(old: &mut Option<ArtworkRef>, new: &Option<ArtworkRef>) {
            if new.is_some() {
                old.clone_from(new);
            }
        }
        take(&mut self.primary, &newer.primary);
        take(&mut self.thumb, &newer.thumb);
        take(&mut self.backdrop, &newer.backdrop);
        take(&mut self.logo, &newer.logo);
        take(&mut self.banner, &newer.banner);
        take(&mut self.clear_art, &newer.clear_art);
        take(&mut self.disc, &newer.disc);
        take(&mut self.parent_primary, &newer.parent_primary);
        take(&mut self.parent_thumb, &newer.parent_thumb);
        take(&mut self.series_primary, &newer.series_primary);
        take(&mut self.series_thumb, &newer.series_thumb);
        self.all.clone_from(&newer.all);
        if !is_default(&newer.thumbhashes) {
            self.thumbhashes = newer.thumbhashes.clone();
        }
        if !is_default(&newer.expires_at) {
            self.expires_at = newer.expires_at.clone();
        }
    }
}

/// Blur previews by image (Silo).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Thumbhashes {
    /// The primary image: a poster, or an episode's or extra's still.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub poster: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub backdrop: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub thumb: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub banner: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub series_poster: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub season_poster: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub series_backdrop: String,
}

/// When Silo's signed URLs expire, as the server wrote it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ArtworkExpiry {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub primary: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub backdrop: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub logo: String,
}
