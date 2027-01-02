//! Track preferences a server resolved for a file (Silo) or keeps for the account (Jellyfin).

use serde::ser::SerializeMap;
use serde::{Deserialize, Serialize, Serializer};

use crate::keys;

named_enum! {
    pub enum ServerSubtitleMode {
        Off => "off",
        Always => "always",
        /// Full subtitles only when the audio is in another language.
        Auto => "auto",
        /// Forced tracks only.
        Forced => "forced",
    }
}

/// A subtitle track as the server remembers it, so the choice survives files whose track order
/// differs. Every field must match; an empty label matches any.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ServerSubtitleSignature {
    /// `embedded` or `external`.
    pub source: String,
    pub language: String,
    pub codec: String,
    pub label: String,
    pub forced: bool,
    pub hearing_impaired: bool,
}

impl ServerSubtitleSignature {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// An empty member means the server has no preference and Bloom's own defaults decide.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ServerTrackPreferences {
    /// The server's chosen audio track, as a source stream index.
    #[serde(with = "keys::absent_is_minus_one")]
    pub audio_stream_index: Option<i32>,
    /// The track Silo names even without a preference. It becomes `audio_stream_index` once the
    /// server confirms it stores one. In memory only.
    #[serde(skip)]
    pub resolved_audio_stream_index: Option<i32>,
    /// A BCP 47 tag or ISO 639 code.
    pub audio_language: String,
    /// With an audio language, the file's default track still wins (Jellyfin).
    pub play_default_audio_track: bool,
    #[serde(deserialize_with = "known_mode")]
    pub subtitle_mode: Option<ServerSubtitleMode>,
    pub subtitle_language: String,
    /// Whether forced subtitles show in `off` and `auto`; unset means yes.
    pub show_forced_subtitles: Option<bool>,
    pub subtitle_signature: ServerSubtitleSignature,
}

fn known_mode<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<ServerSubtitleMode>, D::Error> {
    Ok(Option::<String>::deserialize(deserializer)?
        .as_deref()
        .and_then(ServerSubtitleMode::from_name))
}

impl ServerTrackPreferences {
    pub fn has_audio_preference(&self) -> bool {
        self.audio_stream_index.is_some() || !self.audio_language.trim().is_empty()
    }

    pub fn has_subtitle_preference(&self) -> bool {
        self.subtitle_mode.is_some()
    }

    pub fn is_empty(&self) -> bool {
        !self.has_audio_preference() && !self.has_subtitle_preference()
    }
}

// Members that mean nothing alone (a subtitle language without a mode) are left out.
impl Serialize for ServerTrackPreferences {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        if let Some(index) = self.audio_stream_index {
            map.serialize_entry("audioStreamIndex", &index)?;
        }
        if !self.audio_language.is_empty() {
            map.serialize_entry("audioLanguage", &self.audio_language)?;
            map.serialize_entry("playDefaultAudioTrack", &self.play_default_audio_track)?;
        }
        if let Some(mode) = self.subtitle_mode {
            map.serialize_entry("subtitleMode", &mode)?;
            map.serialize_entry("subtitleLanguage", &self.subtitle_language)?;
            if let Some(show) = self.show_forced_subtitles {
                map.serialize_entry("showForcedSubtitles", &show)?;
            }
            if !self.subtitle_signature.is_empty() {
                map.serialize_entry("subtitleSignature", &self.subtitle_signature)?;
            }
        }
        map.end()
    }
}
