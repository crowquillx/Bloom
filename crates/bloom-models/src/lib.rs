//! Bloom's canonical media models and the provider traits that produce them.
//!
//! Rules that hold for every type here:
//!
//! - JSON is camelCase with the key names of `docs/canonical-models.md`.
//! - Times, positions and durations are milliseconds. Dates are [`jiff`] values where code computes
//!   with them, and the provider's own string where it is only shown, compared or sent back.
//! - Text that a provider did not send is an empty `String`; a plain number it did not send is 0.
//!   A number is an `Option` where 0 is a real value (season 0, stream index 0).
//! - `Deserialize` accepts missing keys, so caches written by older versions keep loading.
//! - Tokens are [`Secret`]s. Signed fetch URLs never reach `Serialize`, `Debug` or equality.
//!
//! Wire JSON (`serde_json::Value`) appears only in [`provider`], as input and output of adapters.

#[macro_use]
mod names;

pub mod airing;
pub mod artwork;
pub mod audio;
pub mod codecs;
pub mod collection;
pub mod combined_library;
pub mod continue_watching;
pub mod dates;
pub mod error;
pub mod extras;
pub mod hero_backdrops;
pub mod home_recommendations;
pub mod http;
pub mod language;
pub mod letter_index;
pub mod library;
pub mod media;
pub mod person;
pub mod playback;
pub mod poster_badges;
pub mod provider;
pub mod requests;
pub mod secret;
pub mod segments;
pub mod server_tracks;
pub mod sessions;
pub mod shuffle;
pub mod space_ids;
pub mod streams;
pub mod subtitle_appearance;
pub mod subtitle_search;
pub mod subtitle_sync;
pub mod text;
pub mod versions;

mod keys;

pub use airing::{Airing, AiringBadge, AiringType};
pub use artwork::{
    ArtworkExpiry, ArtworkKind, ArtworkOwnerKind, ArtworkRef, ArtworkSet, ArtworkSources,
    Thumbhashes,
};
pub use audio::{
    AudioDeviceResolution, AudioFidelity, AudioOutputCapabilities, AudioOutputPath,
    AudioOutputPlan, AudioPassthroughMode, AudioPreferences, AudioSourceInput, AudioSourceMetadata,
};
pub use collection::{CollectionKind, MediaCollection};
pub use combined_library::CombinedLibraryCursor;
pub use error::{NetworkError, NetworkErrorKind, RetryPolicy, RetrySafety};
pub use extras::{Extra, ExtraKind};
pub use http::{Headers, HttpMethod, ProviderHttpRequest};
pub use letter_index::{LetterEntry, LetterIndex, LetterRun};
pub use library::{
    FilterOptions, LibraryFilter, LibraryKind, LibrarySort, LibraryView, MediaRow, SectionInfo,
    SortOrder,
};
pub use media::{
    MediaItem, MediaRef, MediaSummary, MediaType, ProviderIds, Ratings, ServerRating,
    UserMediaState,
};
pub use person::Person;
pub use playback::{
    Chapter, PlaybackDescriptor, PlaybackMethod, PlaybackReportingCapabilities, PlaybackTrack,
    PlaybackTrackKind, StreamRequest,
};
pub use poster_badges::{
    PosterBadge, PosterBadgeCorner, PosterBadgeKind, PosterBadgeLayout, PosterBadgeSlot,
};
pub use requests::{
    BrowseCategory, BrowseKind, BrowseSort, DiscoverRow, DiscoveryItem, LayoutRow, RequestBackend,
    RequestDetail, RequestFeatures, RequestItem, RequestMediaType, RequestSeason, RequestStatus,
};
pub use secret::Secret;
pub use segments::{MediaSegment, MediaSegmentType};
pub use server_tracks::{ServerSubtitleMode, ServerSubtitleSignature, ServerTrackPreferences};
pub use sessions::RemoteSession;
pub use shuffle::{Shuffle, ShufflePage, ShuffleScope, ShuffleScopeKind};
pub use streams::{
    MediaSource, MediaStream, MediaStreamKind, PlaybackInfo, TrickplayInfo, TrickplayTileInfo,
};
pub use subtitle_appearance::{
    SubtitleAppearance, SubtitleAppearancePatch, SubtitleBackground, SubtitleColor, SubtitleFont,
    SubtitleOutline, SubtitleShadow,
};
pub use subtitle_search::{DownloadedSubtitle, SubtitleSearchResult, sort_search_results};
pub use subtitle_sync::{
    SubtitleSyncCapability, SubtitleSyncJob, SubtitleSyncState, SubtitleSyncStatus, SubtitleTiming,
};
pub use versions::{Marker, MediaVersion, PlaybackPart, PlaybackVariant};

/// The date crate every Bloom crate uses.
pub use jiff;
