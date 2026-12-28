//! Which audio and subtitle track a file starts with.

use std::cmp::Reverse;

use bloom_models::text::case_fold;
use bloom_models::{
    MediaSource, MediaStream, MediaStreamKind, ServerSubtitleMode, ServerSubtitleSignature,
    ServerTrackPreferences,
};

use crate::language::{LanguageMatch, is_undetermined, match_language, normalize_language};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TrackKind {
    Audio,
    Subtitle,
}

/// What the user picked for a season or movie.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum TrackPick {
    #[default]
    Unset,
    /// Subtitles only.
    Off,
    Track(PickedTrack),
}

/// A picked track: where it was, and what it was. The description finds the same track in a file
/// that numbers its streams differently. Picks saved by old versions know only the index.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PickedTrack {
    /// `None` for a downloaded subtitle that is no stream of its source.
    pub stream_index: Option<i32>,
    pub language: String,
    pub title: String,
    pub codec: String,
    /// Audio only; 0 when unknown.
    pub channels: i32,
    /// Subtitles only.
    pub forced: bool,
    /// Subtitles only.
    pub hearing_impaired: bool,
}

/// The picks of one season or movie.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TrackPicks {
    pub audio: TrackPick,
    pub subtitle: TrackPick,
}

impl TrackPicks {
    /// Fills what this season has no pick for from the season the user came from.
    pub fn with_carried(self, previous: &TrackPicks) -> Self {
        let or = |own: TrackPick, carried: &TrackPick| match own {
            TrackPick::Unset => carried.clone(),
            own => own,
        };
        Self {
            audio: or(self.audio, &previous.audio),
            subtitle: or(self.subtitle, &previous.subtitle),
        }
    }
}

impl TrackPick {
    /// The pick to save when the user chooses a stream of `source`. `None` turns subtitles off;
    /// for audio, and with a negative index, it clears the pick.
    pub fn new(source: &MediaSource, kind: TrackKind, stream_index: Option<i32>) -> Self {
        let index = match stream_index {
            None if kind == TrackKind::Subtitle => return Self::Off,
            Some(index) if index >= 0 => index,
            _ => return Self::Unset,
        };
        let mut pick = PickedTrack {
            stream_index: Some(index),
            ..PickedTrack::default()
        };
        let wanted = match kind {
            TrackKind::Audio => MediaStreamKind::Audio,
            TrackKind::Subtitle => MediaStreamKind::Subtitle,
        };
        let mut streams = source.media_streams.iter();
        if let Some(stream) = streams.find(|s| s.kind == wanted && s.index == index) {
            pick.language = stream.language.trim().to_owned();
            pick.title = stream.title.trim().to_owned();
            pick.codec = stream.codec.trim().to_owned();
            match kind {
                TrackKind::Audio => pick.channels = stream.channels.max(0),
                TrackKind::Subtitle => {
                    pick.forced = stream.is_forced;
                    pick.hearing_impaired = stream.is_hearing_impaired;
                }
            }
        }
        Self::Track(pick)
    }

    /// The stream this pick names among a file's streams of one kind. The saved index counts only
    /// while its track is still the picked one; otherwise the best match does. Language, the forced
    /// flag, signs versus full dialogue, and commentary versus programme sound must match. Title,
    /// the exact language tag, hearing impaired, codec and channels rank the rest, in that order.
    pub fn find_stream(&self, streams: &[&MediaStream], kind: TrackKind) -> Option<i32> {
        let Self::Track(pick) = self else {
            return None;
        };
        if pick.is_index_only() {
            let index = pick.stream_index?;
            return (index >= 0 && has_index(streams, index)).then_some(index);
        }
        let subtitle = kind == TrackKind::Subtitle;
        let undetermined = is_undetermined(&pick.language);
        let partial = subtitle && (pick.forced || names_partial_subtitle(&pick.title));
        let commentary = !subtitle && names_commentary(&pick.title);
        best_index(streams.iter().enumerate().filter_map(|(position, stream)| {
            let exact_tag = if undetermined {
                is_undetermined(&stream.language).then_some(true)?
            } else {
                match_language(&stream.language, &pick.language)? == LanguageMatch::Exact
            };
            let same_role = if subtitle {
                stream.is_forced == pick.forced && is_partial_subtitle(stream) == partial
            } else {
                is_commentary(stream) == commentary
            };
            let rank = (
                same_text(&stream.title, &pick.title),
                exact_tag,
                !subtitle || stream.is_hearing_impaired == pick.hearing_impaired,
                pick.codec.is_empty() || same_text(&stream.codec, &pick.codec),
                pick.channels <= 0 || stream.channels == pick.channels,
                Some(stream.index) == pick.stream_index,
                Reverse(position),
            );
            same_role.then_some((rank, stream.index))
        }))
    }
}

impl PickedTrack {
    fn is_index_only(&self) -> bool {
        self.language.is_empty()
            && self.title.is_empty()
            && self.codec.is_empty()
            && self.channels <= 0
            && !self.forced
            && !self.hearing_impaired
    }
}

/// Bloom's own default for a kind of track, from the settings.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DefaultTrack<'a> {
    /// The server's default stream.
    #[default]
    Server,
    /// The file's default flag.
    File,
    /// Subtitles only.
    Off,
    /// Subtitles only.
    Forced,
    Language(&'a str),
}

/// What the playback request itself asks for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TrackOverride {
    #[default]
    None,
    /// Subtitles only.
    Off,
    Stream(i32),
}

#[derive(Clone, Debug, Default)]
pub struct TrackRequest<'a> {
    pub picks: TrackPicks,
    pub default_audio: DefaultTrack<'a>,
    pub default_subtitle: DefaultTrack<'a>,
    pub audio_override: TrackOverride,
    pub subtitle_override: TrackOverride,
    pub ignore_server_preferences: bool,
}

/// What decided a track. The names go to the log.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TrackReason {
    Override,
    OverrideOff,
    Picked,
    PickedOff,
    Server,
    ServerDefaultTrack,
    ServerLanguage,
    ServerSignature,
    ServerForced,
    ServerForcedOff,
    ServerOff,
    GlobalLanguage,
    GlobalOff,
    GlobalForced,
    GlobalForcedOff,
    ProviderDefault,
    FileDefault,
    ForcedDefault,
    /// The first track.
    Fallback,
    FallbackOff,
    /// The file has no audio.
    None,
}

impl TrackReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Override => "override",
            Self::OverrideOff => "override-off",
            Self::Picked => "explicit",
            Self::PickedOff => "explicit-off",
            Self::Server => "server",
            Self::ServerDefaultTrack => "server-default-track",
            Self::ServerLanguage => "server-language",
            Self::ServerSignature => "server-signature",
            Self::ServerForced => "server-forced",
            Self::ServerForcedOff => "server-forced-off",
            Self::ServerOff => "server-off",
            Self::GlobalLanguage => "global-language",
            Self::GlobalOff => "global-off",
            Self::GlobalForced => "global-forced",
            Self::GlobalForcedOff => "global-forced-off",
            Self::ProviderDefault => "jellyfin-default",
            Self::FileDefault => "file-default",
            Self::ForcedDefault => "forced-default",
            Self::Fallback => "fallback",
            Self::FallbackOff => "fallback-off",
            Self::None => "none",
        }
    }
}

/// A decided track; no index means off, or that the file has none.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TrackChoice {
    pub index: Option<i32>,
    pub reason: TrackReason,
}

impl TrackChoice {
    fn stream(index: i32, reason: TrackReason) -> Self {
        Self {
            index: Some(index),
            reason,
        }
    }

    fn off(reason: TrackReason) -> Self {
        Self {
            index: None,
            reason,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResolvedTracks {
    pub audio: TrackChoice,
    pub subtitle: TrackChoice,
}

/// Picks the first audio and subtitle track. For each kind the first of these that fits wins:
///
/// 1. the request's own override;
/// 2. the user's pick for the season or movie, so that it always beats the server;
/// 3. the server's preferences on the source;
/// 4. Bloom's own defaults from the settings;
/// 5. the server's default stream, the file's default flag, then the first track (for subtitles a
///    forced one, then off).
pub fn resolve_tracks(source: &MediaSource, request: &TrackRequest<'_>) -> ResolvedTracks {
    let audio_streams: Vec<_> = source.audio_streams().collect();
    // Embedded tracks play from the file mpv already has open, so they win every tie by position.
    let mut subtitle_streams: Vec<_> = source.subtitle_streams().collect();
    subtitle_streams.sort_by_key(|stream| stream.is_external);

    let no_preferences = ServerTrackPreferences::default();
    let server = if request.ignore_server_preferences {
        &no_preferences
    } else {
        &source.server_track_preferences
    };

    let audio = match request.audio_override {
        TrackOverride::Stream(index) if index >= 0 && has_index(&audio_streams, index) => {
            Some(TrackChoice::stream(index, TrackReason::Override))
        }
        _ => None,
    }
    .or_else(|| {
        let index = request
            .picks
            .audio
            .find_stream(&audio_streams, TrackKind::Audio)?;
        Some(TrackChoice::stream(index, TrackReason::Picked))
    })
    .or_else(|| server_audio_choice(&audio_streams, server))
    .unwrap_or_else(|| {
        default_audio(
            &audio_streams,
            source.default_audio_stream_index,
            request.default_audio,
        )
    });

    let audio_language = audio_streams
        .iter()
        .find(|stream| Some(stream.index) == audio.index)
        .map_or("", |stream| stream.language.as_str());
    let subtitle = match request.subtitle_override {
        TrackOverride::Off => Some(TrackChoice::off(TrackReason::OverrideOff)),
        TrackOverride::Stream(index) if index >= 0 && has_index(&subtitle_streams, index) => {
            Some(TrackChoice::stream(index, TrackReason::Override))
        }
        _ => None,
    }
    .or_else(|| match &request.picks.subtitle {
        TrackPick::Off => Some(TrackChoice::off(TrackReason::PickedOff)),
        pick => {
            let index = pick.find_stream(&subtitle_streams, TrackKind::Subtitle)?;
            Some(TrackChoice::stream(index, TrackReason::Picked))
        }
    })
    .or_else(|| server_subtitle_choice(&subtitle_streams, server, audio_language))
    .unwrap_or_else(|| {
        default_subtitle(
            &subtitle_streams,
            source.default_subtitle_stream_index,
            request.default_subtitle,
        )
    });
    ResolvedTracks { audio, subtitle }
}

fn default_audio(
    streams: &[&MediaStream],
    provider: Option<i32>,
    wanted: DefaultTrack<'_>,
) -> TrackChoice {
    let file = || {
        let index = first_index(streams, |stream| stream.is_default)?;
        Some(TrackChoice::stream(index, TrackReason::FileDefault))
    };
    match wanted {
        DefaultTrack::File => file(),
        DefaultTrack::Language(language) => language_stream(streams, language, TrackKind::Audio)
            .map(|index| TrackChoice::stream(index, TrackReason::GlobalLanguage)),
        DefaultTrack::Server | DefaultTrack::Off | DefaultTrack::Forced => None,
    }
    .or_else(|| provider_default(streams, provider))
    .or_else(file)
    .unwrap_or_else(|| match first_index(streams, |_| true) {
        Some(index) => TrackChoice::stream(index, TrackReason::Fallback),
        None => TrackChoice::off(TrackReason::None),
    })
}

fn default_subtitle(
    streams: &[&MediaStream],
    provider: Option<i32>,
    wanted: DefaultTrack<'_>,
) -> TrackChoice {
    let file = || {
        let index = first_index(streams, |stream| stream.is_default)?;
        Some(TrackChoice::stream(index, TrackReason::FileDefault))
    };
    let forced = |reason| {
        let index = first_index(streams, |stream| stream.is_forced)?;
        Some(TrackChoice::stream(index, reason))
    };
    match wanted {
        DefaultTrack::Off => return TrackChoice::off(TrackReason::GlobalOff),
        DefaultTrack::Forced => {
            return forced(TrackReason::GlobalForced)
                .unwrap_or(TrackChoice::off(TrackReason::GlobalForcedOff));
        }
        DefaultTrack::File => file(),
        DefaultTrack::Language(language) => language_stream(streams, language, TrackKind::Subtitle)
            .map(|index| TrackChoice::stream(index, TrackReason::GlobalLanguage)),
        DefaultTrack::Server => None,
    }
    .or_else(|| provider_default(streams, provider))
    .or_else(file)
    .or_else(|| forced(TrackReason::ForcedDefault))
    .unwrap_or(TrackChoice::off(TrackReason::FallbackOff))
}

fn provider_default(streams: &[&MediaStream], provider: Option<i32>) -> Option<TrackChoice> {
    let index = provider.filter(|index| *index >= 0 && has_index(streams, *index))?;
    Some(TrackChoice::stream(index, TrackReason::ProviderDefault))
}

/// The best stream in a language from the settings. The file's default flag wins, then for
/// subtitles full dialogue over forced over hearing impaired, then stream order. Tags are compared
/// whole: `eng` does not find `en-US`.
pub fn language_stream(streams: &[&MediaStream], language: &str, kind: TrackKind) -> Option<i32> {
    let wanted = normalize_language(language);
    if wanted.is_empty() {
        return None;
    }
    let candidates = streams.iter().enumerate();
    best_index(candidates.filter_map(|(position, stream)| {
        let role = match (stream.is_default, kind) {
            (true, _) => 4,
            (false, TrackKind::Audio) => 0,
            (false, TrackKind::Subtitle) if stream.is_forced => 2,
            (false, TrackKind::Subtitle) if stream.is_hearing_impaired => 1,
            (false, TrackKind::Subtitle) => 3,
        };
        (normalize_language(&stream.language) == wanted)
            .then_some(((role, Reverse(position)), stream.index))
    }))
}

/// The server's audio track for this file: the one it resolved, else one in its language, where
/// Jellyfin's "play the default track" still puts the file's default first. `None` when the
/// server has no preference this file can meet.
pub fn server_audio_choice(
    streams: &[&MediaStream],
    server: &ServerTrackPreferences,
) -> Option<TrackChoice> {
    if let Some(index) = server.audio_stream_index
        && index >= 0
        && has_index(streams, index)
    {
        return Some(TrackChoice::stream(index, TrackReason::Server));
    }
    if server.audio_language.trim().is_empty() {
        return None;
    }
    if server.play_default_audio_track
        && let Some(index) = first_index(streams, |stream| stream.is_default)
    {
        return Some(TrackChoice::stream(index, TrackReason::ServerDefaultTrack));
    }
    let index = best_index(streams.iter().enumerate().filter_map(|(position, stream)| {
        let rank = match_language(&stream.language, &server.audio_language)?;
        Some((Reverse((rank, !stream.is_default, position)), stream.index))
    }))?;
    Some(TrackChoice::stream(index, TrackReason::ServerLanguage))
}

/// The server's subtitle track, given the language of the audio that plays. `None` when the
/// server has no preference this file can meet; a choice without an index is "off".
pub fn server_subtitle_choice(
    streams: &[&MediaStream],
    server: &ServerTrackPreferences,
    audio_language: &str,
) -> Option<TrackChoice> {
    let language = server.subtitle_language.trim();
    let forced_for_audio = || {
        let index = if server.show_forced_subtitles.unwrap_or(true) {
            server_subtitle_stream(streams, audio_language, |stream| stream.is_forced)
        } else {
            None
        };
        Some(match index {
            Some(index) => TrackChoice::stream(index, TrackReason::ServerForced),
            None => TrackChoice::off(TrackReason::ServerOff),
        })
    };
    let signature = signature_stream(streams, &server.subtitle_signature);
    let remembered = match server.subtitle_mode? {
        ServerSubtitleMode::Off => return forced_for_audio(),
        ServerSubtitleMode::Forced => {
            // Jellyfin's order: the subtitle language, no named language, the audio's, any.
            let forced = |stream: &MediaStream| stream.is_forced;
            let index = server_subtitle_stream(streams, language, forced)
                .or_else(|| {
                    first_index(streams, |stream| {
                        stream.is_forced && is_undetermined(&stream.language)
                    })
                })
                .or_else(|| server_subtitle_stream(streams, audio_language, forced))
                .or_else(|| first_index(streams, forced));
            return Some(match index {
                Some(index) => TrackChoice::stream(index, TrackReason::ServerForced),
                None => TrackChoice::off(TrackReason::ServerForcedOff),
            });
        }
        ServerSubtitleMode::Always => signature,
        ServerSubtitleMode::Auto => {
            // Audio already in the subtitle language needs only its forced track.
            if language.is_empty() || match_language(audio_language, language).is_some() {
                return forced_for_audio();
            }
            signature.filter(|stream| match_language(&stream.language, language).is_some())
        }
    };
    if let Some(index) = remembered
        .map(|stream| stream.index)
        .filter(|index| *index >= 0)
    {
        return Some(TrackChoice::stream(index, TrackReason::ServerSignature));
    }
    // Signs and songs do not translate the dialogue, so such a file cannot meet the preference.
    let index = server_subtitle_stream(streams, language, |stream| !is_partial_subtitle(stream))?;
    Some(TrackChoice::stream(index, TrackReason::ServerLanguage))
}

/// The closest language tag first, then full dialogue over forced, then plain over hearing
/// impaired, then stream order.
fn server_subtitle_stream(
    streams: &[&MediaStream],
    language: &str,
    accept: impl Fn(&MediaStream) -> bool,
) -> Option<i32> {
    best_index(streams.iter().enumerate().filter_map(|(position, stream)| {
        let rank = match_language(&stream.language, language)?;
        let key = (rank, stream.is_forced, stream.is_hearing_impaired, position);
        accept(stream).then_some((Reverse(key), stream.index))
    }))
}

fn signature_stream<'a>(
    streams: &[&'a MediaStream],
    signature: &ServerSubtitleSignature,
) -> Option<&'a MediaStream> {
    if signature.is_empty() {
        return None;
    }
    let source = if same_text(&signature.source, "downloaded") {
        "external"
    } else {
        &signature.source
    };
    streams.iter().copied().find(|stream| {
        let location = if stream.is_external {
            "external"
        } else {
            "embedded"
        };
        // Silo labels an untitled track by its language.
        let label = if stream.title.is_empty() {
            &stream.language
        } else {
            &stream.title
        };
        same_text(location, source)
            && same_text(&stream.language, &signature.language)
            && same_text(&stream.codec, &signature.codec)
            && (signature.label.trim().is_empty()
                || same_text(label, &signature.label)
                || same_text(&stream.display_title, &signature.label))
            && stream.is_forced == signature.forced
            && stream.is_hearing_impaired == signature.hearing_impaired
    })
}

fn has_index(streams: &[&MediaStream], index: i32) -> bool {
    streams.iter().any(|stream| stream.index == index)
}

/// The first matching stream's index, unless the provider sent none for it.
fn first_index(streams: &[&MediaStream], matches: impl Fn(&MediaStream) -> bool) -> Option<i32> {
    let stream = streams.iter().find(|stream| matches(stream))?;
    (stream.index >= 0).then_some(stream.index)
}

/// The index with the highest rank. Streams without an index cannot be selected.
fn best_index<R: Ord>(ranked: impl Iterator<Item = (R, i32)>) -> Option<i32> {
    ranked
        .filter(|(_, index)| *index >= 0)
        .max_by(|a, b| a.0.cmp(&b.0))
        .map(|(_, index)| index)
}

fn same_text(left: &str, right: &str) -> bool {
    case_fold(left.trim()) == case_fold(right.trim())
}

/// A subtitle with only part of the dialogue. Fansub releases rarely set the forced flag.
fn is_partial_subtitle(stream: &MediaStream) -> bool {
    stream.is_forced
        || names_partial_subtitle(&stream.title)
        || names_partial_subtitle(&stream.display_title)
}

fn names_partial_subtitle(title: &str) -> bool {
    has_word(title, &["sign", "signs", "song", "songs", "forced"])
}

fn is_commentary(stream: &MediaStream) -> bool {
    names_commentary(&stream.title) || names_commentary(&stream.display_title)
}

fn names_commentary(title: &str) -> bool {
    has_word(title, &["commentary"])
}

fn has_word(text: &str, words: &[&str]) -> bool {
    text.split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .any(|token| words.iter().any(|word| token.eq_ignore_ascii_case(word)))
}
