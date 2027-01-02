//! What the player publishes.

use std::sync::Arc;

use bloom_models::{ArtworkRef, MediaItem, MediaRef, MediaSegment, MediaStream, PlaybackTrack};
use bloom_policy::audio::AudioDeviceOption;
use bloom_policy::completion::ContentKind;
use bloom_policy::sleep_timer::SleepTimer;
use bloom_policy::versions::VersionOption;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum PlaybackState {
    #[default]
    Idle,
    Loading,
    Buffering,
    Playing,
    Paused,
    Error,
}

impl PlaybackState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Loading => "loading",
            Self::Buffering => "buffering",
            Self::Playing => "playing",
            Self::Paused => "paused",
            Self::Error => "error",
        }
    }

    /// mpv has, or is getting, a file.
    pub fn is_running(self) -> bool { matches!(self, Self::Loading | Self::Buffering | Self::Playing | Self::Paused) }

    /// A picture is on screen.
    pub fn has_started(self) -> bool { matches!(self, Self::Playing | Self::Paused) }
}

/// Titles and artwork the overlay draws over the video.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Overlay {
    pub title: String,
    pub subtitle: String,
    pub backdrop: Option<ArtworkRef>,
    pub logo: Option<ArtworkRef>,
}

/// One entry of the audio or subtitle menu.
#[derive(Clone, Default, PartialEq)]
pub struct TrackOption {
    /// The stream index of the file. A subtitle that is no stream of the file has a negative one.
    pub index: i32,
    pub title: String,
    pub language: String,
    pub codec: String,
    pub channels: i32,
    pub channel_layout: String,
    pub is_default: bool,
    pub is_forced: bool,
    pub is_hearing_impaired: bool,
    /// Loaded from its own file rather than out of the stream.
    pub is_external: bool,
    pub external_url: Option<url::Url>,
    /// Only a new stream from the server can show it.
    pub requires_replan: bool,
    pub track_id: String,
    pub stored_subtitle_id: String,
    pub sync_key: String,
    /// Downloaded while this item played.
    pub is_downloaded: bool,
}

// A subtitle URL may carry an access token.
impl std::fmt::Debug for TrackOption {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TrackOption")
            .field("index", &self.index)
            .field("title", &self.title)
            .field("language", &self.language)
            .field("is_external", &self.is_external)
            .field("requires_replan", &self.requires_replan)
            .finish_non_exhaustive()
    }
}

impl TrackOption {
    pub(crate) fn of_stream(stream: &MediaStream) -> Self {
        Self {
            index: stream.index,
            title: stream_title(stream),
            language: stream.language.clone(),
            codec: stream.codec.clone(),
            channels: stream.channels,
            channel_layout: stream.channel_layout.clone(),
            is_default: stream.is_default,
            is_forced: stream.is_forced,
            is_hearing_impaired: stream.is_hearing_impaired,
            ..Self::default()
        }
    }

    pub(crate) fn describe(&mut self, track: &PlaybackTrack) {
        self.track_id.clone_from(&track.track_id);
        self.stored_subtitle_id.clone_from(&track.stored_subtitle_id);
        self.sync_key.clone_from(&track.sync_key);
        self.requires_replan = track.requires_replan;
    }
}

fn stream_title(stream: &MediaStream) -> String {
    for title in [&stream.display_title, &stream.title] {
        if !title.trim().is_empty() { return title.trim().to_owned(); }
    }
    let mut parts = Vec::new();
    if !stream.language.is_empty() { parts.push(stream.language.clone()); }
    if !stream.codec.is_empty() { parts.push(stream.codec.to_uppercase()); }
    if stream.channels > 0 { parts.push(format!("{}ch", stream.channels)); }
    if parts.is_empty() { format!("Track {}", stream.index) } else { parts.join(" • ") }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PlaybackChapter {
    pub index: usize,
    pub name: String,
    pub start_ms: i64,
    pub thumbnail: Option<ArtworkRef>,
}

/// Where sound goes and why.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AudioOutputStatus {
    pub preferred_device: String,
    /// Empty for System Default.
    pub preferred_description: String,
    pub preferred_available: bool,
    pub device: String,
    pub description: String,
    /// The saved device came back under another name.
    pub rematched: bool,
    pub using_fallback: bool,
    pub driver: Option<String>,
    pub exclusive_supported: bool,
    pub exclusive_enabled: bool,
    pub exclusive_requested: bool,
    pub exclusive_active: bool,
    pub exclusive_fallback: bool,
    pub output_open: bool,
    pub current_ao: String,
}

/// The sleep timer as the menu and the grace dialog show it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SleepTimerState {
    pub choice: SleepTimer,
    pub remaining_seconds: u32,
    /// Playback is paused and stops when this runs out; any input keeps watching.
    pub grace_remaining_seconds: Option<u32>,
}

/// Everything the playback overlay draws.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PlayerState {
    pub playback: PlaybackState,
    /// Playback runs, or waits for the server to come back.
    pub is_active: bool,
    /// Counts up with every title that starts.
    pub attempt_id: u64,
    pub media: MediaRef,
    pub series_id: String,
    pub season_id: String,
    pub content: ContentKind,
    pub is_movie: bool,
    pub media_source_id: String,
    pub play_session_id: String,

    pub position_seconds: f64,
    pub duration_seconds: f64,
    /// Up to where the player has data.
    pub cache_end_seconds: f64,
    pub buffering_percent: u8,
    /// Buffering before the first picture.
    pub is_startup_buffering: bool,
    pub error: String,
    pub is_recovering: bool,
    /// How often the server was asked since it went away.
    pub recovery_attempts: u32,

    pub overlay: Arc<Overlay>,
    pub chapters: Arc<Vec<PlaybackChapter>>,
    pub chapter_index: Option<usize>,

    pub volume: i32,
    pub is_muted: bool,
    pub audio_delay_ms: i32,
    pub audio_tracks: Arc<Vec<TrackOption>>,
    pub subtitle_tracks: Arc<Vec<TrackOption>>,
    pub audio_track: Option<i32>,
    pub subtitle_track: Option<i32>,
    pub subtitle_delay_ms: i32,
    pub subtitle_size_percent: i32,
    /// The subtitles are part of the picture, so size and delay do nothing.
    pub subtitle_is_burned_in: bool,

    pub versions: Arc<Vec<VersionOption>>,
    /// Of the playing file.
    pub segments: Arc<Vec<MediaSegment>>,
    pub in_intro: bool,
    pub in_outro: bool,

    /// Previous and Next are shown.
    pub has_episode_navigation: bool,
    pub previous_episode: Option<Arc<MediaItem>>,
    pub next_episode: Option<Arc<MediaItem>>,
    pub can_skip_next: bool,

    /// The scrubber can show frames; ask for them with `Player::preview_at`.
    pub has_previews: bool,
    pub preview_interval_ms: i64,
    /// Changes when a frame asked for earlier may have arrived.
    pub preview_revision: u64,

    pub audio_output: Arc<AudioOutputStatus>,
    pub audio_outputs: Arc<Vec<AudioDeviceOption>>,

    pub sleep_timer: SleepTimerState,
    pub still_watching_prompt: bool,
    /// The episode ended and the next one is being looked up: keep the player surface up.
    pub awaiting_next_episode: bool,

    pub shuffle_starting: bool,
    pub shuffle_active: bool,
    /// The playing item is a shuffle pick.
    pub is_shuffle: bool,
    pub shuffle_next: Option<Arc<MediaItem>>,

    /// The video is drawn inside Bloom's window, so Bloom shows its own controls.
    pub embedded_video: bool,
}

impl PlayerState {
    pub fn progress(&self) -> f64 { ratio(self.position_seconds, self.duration_seconds) }
    pub fn cache_progress(&self) -> f64 { ratio(self.cache_end_seconds, self.duration_seconds) }
    pub fn is_paused(&self) -> bool { self.playback == PlaybackState::Paused }
    pub fn is_buffering(&self) -> bool { self.playback == PlaybackState::Buffering }

    /// What "stop when this ends" is called for the playing title.
    pub fn end_of_item_label(&self) -> &'static str {
        if self.content == ContentKind::Extra {
            "End of this video"
        } else if self.series_id.is_empty() {
            "End of this movie"
        } else {
            "End of this episode"
        }
    }
}

fn ratio(part: f64, whole: f64) -> f64 { if whole > 0.0 { (part / whole).clamp(0.0, 1.0) } else { 0.0 } }

/// The movie that ended, for the screen after it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AfterMovie {
    pub media: MediaRef,
    pub name: String,
    pub backdrop: Option<ArtworkRef>,
    pub logo: Option<ArtworkRef>,
    pub attempt_id: u64,
}

/// Something that happens once.
#[derive(Clone, Debug, PartialEq)]
pub enum PlayerEvent {
    /// Playback failed. `can_retry` says whether `Player::retry` has something to start again.
    Error { message: String, can_retry: bool },
    /// Several versions exist and the viewer chooses: answer with `confirm_version`, or
    /// `cancel_request`.
    ChooseVersion { request_id: u64, title: String, options: Vec<VersionOption> },
    /// An episode ended. `next` is `None` when the series has no further one.
    UpNext { next: Option<Box<MediaItem>>, series_id: String, season_id: String, carry_season_id: String, autoplay: bool },
    ShuffleUpNext { next: Box<MediaItem>, autoplay: bool },
    ShuffleEnded { message: String },
    /// A movie ended. Leaving its screen calls `release_after_movie(attempt_id)`.
    AfterMovie(Box<AfterMovie>),
    /// The next episode starts by itself or from Up Next.
    PlayingNextEpisode { name: String, series_name: String },
    /// The audio output fell back to another device or mode.
    AudioOutputNotice(String),
    DownloadedSubtitleLoaded { index: i32 },
    /// `message` is empty when the viewer chose something else meanwhile.
    DownloadedSubtitleFailed { index: i32, message: String },
    ExternalSubtitleLoaded { index: i32 },
    /// A re-timed subtitle was loaded again, or the old copy stays.
    SubtitleReloaded { ok: bool },
}
