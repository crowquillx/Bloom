//! What the player needs from the server.
//!
//! Calls block and run on worker threads, so an implementation may simply make its request. Only
//! the few marked "cheap" are called on the player thread and must answer from memory.

use bloom_models::provider::{PlaybackReplan, PlaybackReport, PlaybackSessionLoss, TrackPreferenceWrite};
use bloom_models::{
    Chapter, MediaItem, MediaSegment, MediaSource, NetworkError, NetworkErrorKind, PlaybackDescriptor, PlaybackInfo, Shuffle,
    ShufflePage, ShuffleScope, TrickplayInfo, TrickplayTileInfo,
};
use bloom_models::provider::PlaybackSelection;
use url::Url;

pub type ApiResult<T> = Result<T, NetworkError>;

/// One file to open, with the tracks and position to open it at.
#[derive(Clone, Debug, PartialEq)]
pub struct DescriptorRequest {
    pub item_id: String,
    pub source: MediaSource,
    pub selection: PlaybackSelection,
    pub play_session_id: String,
}

/// Whether the server answers again after an interrupted playback.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reachability {
    Reachable,
    Unreachable,
    /// The server answers, but the login is gone.
    SessionExpired,
}

pub trait PlaybackApi: Send + Sync {
    /// The connection every call goes to. Cheap.
    fn connection_id(&self) -> String;

    /// The files of an item.
    fn playback_info(&self, item_id: &str) -> ApiResult<PlaybackInfo>;
    /// Further items that make up one title with this one, in order.
    fn additional_parts(&self, item_id: &str) -> ApiResult<Vec<MediaItem>>;
    /// Opens a playback session and returns its stream.
    fn descriptor(&self, request: &DescriptorRequest) -> ApiResult<PlaybackDescriptor>;
    /// Whether a session nobody plays yet expires (Silo), so later parts must not be opened early. Cheap.
    fn queued_sessions_expire(&self) -> bool { false }
    /// Whether [`Self::replan`] exists for the active server. Cheap.
    fn can_replan(&self) -> bool { false }
    /// A new stream of the same session with other tracks or another start.
    fn replan(&self, _item_id: &str, _play_session_id: &str, _replan: &PlaybackReplan) -> ApiResult<PlaybackDescriptor> { Err(unsupported()) }

    /// Tells the server about playback. The player sends one report at a time, in order; the
    /// answer says whether the server still knows the session. Reports also keep it alive.
    fn report(&self, report: &PlaybackReport) -> PlaybackSessionLoss;

    fn chapters(&self, item_id: &str) -> ApiResult<Vec<Chapter>>;
    /// Intros, credits and the like of a file. `early` may get those that are known at once, when
    /// completing them takes longer.
    fn media_segments(&self, item_id: &str, source_id: &str, early: &dyn Fn(Vec<MediaSegment>)) -> ApiResult<Vec<MediaSegment>>;
    fn trickplay_info(&self, item_id: &str, source_id: &str) -> ApiResult<TrickplayInfo>;
    /// One tile sheet, as the encoded image.
    fn trickplay_tile(&self, item_id: &str, source_id: &str, info: &TrickplayTileInfo, tile: u32) -> ApiResult<Vec<u8>>;

    /// Names the account and profile whose track choices are written, or `None` when the server
    /// keeps none. Cheap.
    fn track_preference_identity(&self) -> Option<String> { None }
    fn write_track_preference(&self, _write: &TrackPreferenceWrite) -> ApiResult<()> { Ok(()) }

    /// The library an item belongs to; its mpv profile and buffering may depend on it.
    fn library_of(&self, item_id: &str) -> ApiResult<String>;
    fn item(&self, item_id: &str) -> ApiResult<MediaItem>;
    /// The seasons of a series, in order.
    fn seasons(&self, series_id: &str) -> ApiResult<Vec<MediaItem>>;
    /// The episodes of a season, in order.
    fn episodes(&self, season_id: &str) -> ApiResult<Vec<MediaItem>>;
    /// The unwatched episode to play after `after_item_id`.
    fn next_episode(&self, series_id: &str, after_item_id: &str) -> ApiResult<Option<MediaItem>>;

    /// Asked every few seconds while playback waits for the server to come back.
    fn ping(&self) -> Reachability;

    /// Whether the active server can shuffle this scope. Cheap.
    fn can_shuffle(&self, _scope: &ShuffleScope) -> bool { false }
    /// Whether the server keeps the shuffle; otherwise Bloom queues pages of random items. Cheap.
    fn has_server_shuffle(&self) -> bool { false }
    fn create_shuffle(&self, _scope: &ShuffleScope) -> ApiResult<Shuffle> { Err(unsupported()) }
    fn read_shuffle(&self, _shuffle_id: &str) -> ApiResult<Shuffle> { Err(unsupported()) }
    fn advance_shuffle(&self, _shuffle_id: &str, _current_item_id: &str) -> ApiResult<Shuffle> { Err(unsupported()) }
    fn skip_shuffle_item(&self, _shuffle_id: &str, _next_item_id: &str) -> ApiResult<Shuffle> { Err(unsupported()) }
    fn delete_shuffle(&self, _shuffle_id: &str) -> ApiResult<()> { Err(unsupported()) }
    fn shuffle_page(&self, _scope: &ShuffleScope, _count: usize) -> ApiResult<ShufflePage> { Err(unsupported()) }
}

/// Theme songs of a series.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ThemeSongs {
    pub urls: Vec<Url>,
    /// Each URL works once (Silo): it is downloaded whole and asked for again to loop.
    pub single_use: bool,
}

pub trait ThemeSongApi: Send + Sync {
    fn theme_songs(&self, series_id: &str) -> ApiResult<ThemeSongs>;
    /// The whole file. Fails on a redirect, above `max_bytes`, or after `deadline`.
    fn download_theme(&self, url: &Url, max_bytes: usize, deadline: std::time::Duration) -> ApiResult<Vec<u8>>;
}

fn unsupported() -> NetworkError { NetworkError::transport(NetworkErrorKind::Unsupported, "") }
