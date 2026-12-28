//! Searching and downloading subtitles through the server.

use std::collections::HashMap;
use std::sync::mpsc;
use std::time::Duration;

use bloom_config::logging::category::PLAYBACK;
use bloom_http::{CancelToken, Response};
use bloom_models::provider::{
    PlaybackRequest, PlaybackSelection, SubtitleDownload, SubtitleSearchResults, SubtitleSearchTarget,
};
use bloom_models::{
    DownloadedSubtitle, MediaSource, MediaStream, MediaStreamKind, PlaybackTrack, SubtitleSearchResult,
};
use bloom_policy::language::normalize_language;
use url::Url;

use super::{Playback, json, options, text_or};
use crate::error::{Result, ServiceError};

/// How often and how long apart the item is read until a download shows up in it: Jellyfin saves
/// the file at once, but lists it only after refreshing the item.
pub const DOWNLOAD_READS: u32 = 6;
pub const DOWNLOAD_READ_INTERVAL: Duration = Duration::from_secs(2);

const NOT_AVAILABLE: &str = "Subtitle search is not available on this server.";
const LISTED_LATER: &str = "The subtitle was downloaded and will be listed the next time this plays.";
const REPLACED: &str = "The subtitle was downloaded, but the server lists no new subtitle in that language. It may have \
                        replaced a subtitle file of the same name; it will be listed the next time this plays.";

impl Playback {
    pub fn supports_subtitle_search(&self) -> bool {
        self.provider().supports_subtitle_search()
    }

    /// Whether this profile can search now. Jellyfin has no such document; the account's rights
    /// decide, and while they are unknown the server does.
    pub fn can_search_subtitles(&self, cancel: &CancelToken) -> Result<bool> {
        if !self.supports_subtitle_search() {
            return Ok(false);
        }
        let Some(request) = self.provider().create_subtitle_search_status_request(&self.context()?) else {
            return Ok(self.session.facts().can_manage_subtitles.unwrap_or(true));
        };
        let response = self.search_request(&request, cancel)?;
        Ok(self.provider().parse_subtitle_search_status(&response.body).is_some_and(|status| status.available))
    }

    pub fn search_subtitles(
        &self,
        target: &SubtitleSearchTarget,
        language: &str,
        cancel: &CancelToken,
    ) -> Result<SubtitleSearchResults> {
        self.require_subtitle_search()?;
        let request = self
            .provider()
            .create_subtitle_search_request(&self.context()?, target, language)
            .ok_or_else(|| ServiceError::refused("Subtitles cannot be searched for this file."))?;
        let response = self.search_request(&request, cancel)?;
        self.provider()
            .parse_subtitle_search_response(&response.body)
            .map_err(|error| ServiceError::refused(text_or(error.0, "The server sent an unreadable subtitle list.")))
    }

    /// Has the server download a result, and answers how to load it. This may take several reads
    /// of the item, two seconds apart.
    pub fn download_subtitle(
        &self,
        target: &SubtitleSearchTarget,
        result: &SubtitleSearchResult,
        cancel: &CancelToken,
    ) -> Result<DownloadedSubtitle> {
        self.require_subtitle_search()?;
        let provider = self.provider();
        let context = self.context()?;
        let request = provider
            .create_subtitle_download_request(&context, target, result)
            .ok_or_else(|| ServiceError::refused("This subtitle cannot be downloaded."))?;
        let response = self.search_request(&request, cancel)?;
        match provider.parse_subtitle_download_response(&context, target, result, &response.body) {
            Ok(SubtitleDownload::Ready(subtitle)) if subtitle.is_valid() => Ok(subtitle),
            Ok(SubtitleDownload::Ready(_)) => Err(ServiceError::refused(LISTED_LATER)),
            Ok(SubtitleDownload::NeedsPlaybackInfo) => self.find_download(target, result, cancel),
            Err(error) => Err(ServiceError::refused(text_or(error.0, "The subtitle could not be downloaded."))),
        }
    }

    fn require_subtitle_search(&self) -> Result<()> {
        if self.supports_subtitle_search() { Ok(()) } else { Err(ServiceError::Unsupported(NOT_AVAILABLE.into())) }
    }

    /// Reads the item until it lists the download.
    fn find_download(
        &self,
        target: &SubtitleSearchTarget,
        result: &SubtitleSearchResult,
        cancel: &CancelToken,
    ) -> Result<DownloadedSubtitle> {
        let mut listed = Listed::default();
        for attempt in 0..DOWNLOAD_READS {
            if attempt > 0 && !self.pause(DOWNLOAD_READ_INTERVAL, cancel) {
                return Err(ServiceError::SessionChanged);
            }
            listed = self.look_for_download(target, result, cancel)?;
            if let Some(subtitle) = listed.new {
                return Ok(*subtitle);
            }
        }
        Err(ServiceError::refused(if listed.had_language { REPLACED } else { LISTED_LATER }))
    }

    fn look_for_download(
        &self,
        target: &SubtitleSearchTarget,
        result: &SubtitleSearchResult,
        cancel: &CancelToken,
    ) -> Result<Listed> {
        let provider = self.provider();
        let context = self.context()?;
        let request = provider
            .create_playback_info_request(&context, &target.media, None)
            .ok_or_else(|| ServiceError::refused("The downloaded subtitle could not be found."))?;
        let answer = json(&self.search_request(&PlaybackRequest { replay_safe: true, ..request }, cancel)?);
        let info = provider.parse_playback_info_response(&context, &target.media, &answer, None).unwrap_or_default();
        let playing =
            |source: &&MediaSource| target.media_version_id.is_empty() || source.id == target.media_version_id;
        let Some(source) = info.media_sources.iter().find(playing) else { return Ok(Listed::default()) };

        // Only what the player can load on its own counts.
        let session = &target.playback_session_id;
        let described =
            provider.create_descriptor(&context, &target.media, source, PlaybackSelection::default(), session);
        let mut loadable: HashMap<i32, (PlaybackTrack, Url)> = described
            .into_iter()
            .flat_map(|descriptor| descriptor.subtitle_tracks)
            .filter(|track| track.is_external)
            .filter_map(|track| Some((track.source_index?, (track.clone(), track.external_url?))))
            .collect();
        let (new, had_language) = new_streams(source, &target.known_subtitle_streams, &result.language);
        // The last one is the newest.
        let found = new.into_iter().rev().find_map(|stream| Some((stream, loadable.remove(&stream.index)?)));
        let new = found.map(|(stream, (track, url))| {
            let named = !track.display_title.trim().is_empty();
            Box::new(DownloadedSubtitle {
                url: Some(url),
                title: if named { track.display_title } else { result.title.clone() },
                language: stream.language.clone(),
                format: result.format.clone(),
                source_index: Some(stream.index),
                stream_title: stream.title.clone(),
                codec: stream.codec.clone(),
                is_forced: stream.is_forced,
                is_hearing_impaired: stream.is_hearing_impaired,
                ..DownloadedSubtitle::default()
            })
        });
        Ok(Listed { new, had_language })
    }

    /// Waits on the app's clock. False once canceled.
    fn pause(&self, delay: Duration, cancel: &CancelToken) -> bool {
        /// How soon a cancellation is noticed.
        const STEP: Duration = Duration::from_millis(50);
        let (elapsed, over) = mpsc::channel();
        let _timer = self.service.0.auth.timers().after(delay, move || {
            let _ = elapsed.send(());
        });
        while !cancel.is_canceled() && self.session.is_current() {
            if over.recv_timeout(STEP).is_ok() {
                return true;
            }
        }
        false
    }

    fn search_request(&self, request: &PlaybackRequest, cancel: &CancelToken) -> Result<Response> {
        self.send(request, options(), cancel).map_err(|error| {
            log::warn!(target: PLAYBACK, "Subtitle search request failed: {error}");
            let status = error.http_status();
            error.with_message(|message| search_failure(status, message))
        })
    }
}

/// What one read of the item says about a download.
#[derive(Default)]
struct Listed {
    new: Option<Box<DownloadedSubtitle>>,
    /// An external subtitle in its language was there before.
    had_language: bool,
}

/// The external subtitles of `language` that `known` does not hold, by index, and whether it holds
/// one of that language. Streams are compared by what they are, because refreshing the item can
/// move their indexes; of two that look the same, the lower index is taken for the known one.
fn new_streams<'a>(source: &'a MediaSource, known: &[MediaStream], language: &str) -> (Vec<&'a MediaStream>, bool) {
    let wanted = normalize_language(language);
    let mut known_count: HashMap<_, usize> = HashMap::new();
    for stream in known.iter().filter(|stream| stream.is_external) {
        *known_count.entry(look(stream)).or_default() += 1;
    }
    let mut external: Vec<_> = source
        .media_streams
        .iter()
        .filter(|stream| stream.kind == MediaStreamKind::Subtitle && stream.is_external)
        .collect();
    external.sort_by_key(|stream| stream.index);
    let mut had_language = false;
    external.retain(|stream| {
        let in_language = !wanted.is_empty() && normalize_language(&stream.language) == wanted;
        match known_count.get_mut(&look(stream)).filter(|left| **left > 0) {
            Some(left) => {
                *left -= 1;
                had_language |= in_language;
                false
            }
            None => in_language,
        }
    });
    (external, had_language)
}

/// Everything that tells two subtitle streams apart, except the index.
fn look(stream: &MediaStream) -> (String, bool, bool, String, String) {
    (
        normalize_language(&stream.language),
        stream.is_forced,
        stream.is_hearing_impaired,
        stream.codec.trim().to_lowercase(),
        stream.title.trim().to_lowercase(),
    )
}

fn search_failure(status: Option<u16>, message: &str) -> String {
    match status {
        Some(401 | 403) => "This account is not allowed to search for or download subtitles.",
        Some(404) => "The server could not find this file.",
        Some(408 | 504) => "The subtitle provider did not answer in time. Try again.",
        Some(429) => "The subtitle provider is busy. Try again in a moment.",
        Some(501 | 503) => "Subtitle search is not available on this server right now.",
        _ if message.is_empty() => "Subtitle search failed.",
        _ => message,
    }
    .to_owned()
}
