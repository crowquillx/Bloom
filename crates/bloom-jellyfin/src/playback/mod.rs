//! Streams, playback info, reports and online subtitles.

mod descriptor;
mod profile;
mod urls;

use bloom_models::dates::parse_instant;
use bloom_models::http::HttpMethod;
use bloom_models::media::MediaRef;
use bloom_models::playback::PlaybackDescriptor;
use bloom_models::provider::{
    PlaybackParseError, PlaybackProvider, PlaybackProviderContext, PlaybackReport,
    PlaybackReportEvent, PlaybackReportRequest, PlaybackRequest, PlaybackSelection,
    SubtitleDownload, SubtitleSearchResults, SubtitleSearchTarget,
};
use bloom_models::streams::{MediaSource, PlaybackInfo};
use bloom_models::subtitle_search::SubtitleSearchResult;
use serde_json::{Map, Value, json};
use url::Url;

use crate::mapper;
use crate::query::pct;
use crate::wire::{self, Wire, ms_to_ticks};

/// Playback against Jellyfin's session and playback info routes.
#[derive(Clone, Copy, Debug, Default)]
pub struct JellyfinPlayback;

impl PlaybackProvider for JellyfinPlayback {
    fn create_descriptor(
        &self,
        context: &PlaybackProviderContext,
        media: &MediaRef,
        source: &MediaSource,
        selection: PlaybackSelection,
        playback_session_id: &str,
    ) -> Option<PlaybackDescriptor> {
        descriptor::create(context, media, source, selection, playback_session_id)
    }

    fn create_trickplay_tile_url(
        &self,
        context: &PlaybackProviderContext,
        item_id: &str,
        width: i32,
        tile_index: i32,
    ) -> Option<Url> {
        urls::trickplay_tile(context, item_id, width, tile_index)
    }

    fn create_playback_info_request(
        &self,
        context: &PlaybackProviderContext,
        media: &MediaRef,
        _source: Option<&MediaSource>,
    ) -> Option<PlaybackRequest> {
        if media.item_id.is_empty() || context.profile_id.is_empty() {
            return None;
        }
        let body = json!({
            "UserId": context.profile_id,
            "MaxStreamingBitrate": profile::MAX_STREAMING_BITRATE,
            "DeviceProfile": profile::device_profile(),
        });
        Some(PlaybackRequest::post(
            format!("/Items/{}/PlaybackInfo", pct(&media.item_id)),
            Some(body),
        ))
    }

    fn parse_playback_info_response(
        &self,
        _context: &PlaybackProviderContext,
        _media: &MediaRef,
        response: &Value,
        _source: Option<&MediaSource>,
    ) -> Result<PlaybackInfo, PlaybackParseError> {
        let info = mapper::playback_info(response);
        if info.media_sources.is_empty() {
            return Err(PlaybackParseError(
                "Jellyfin playback info did not contain media sources".into(),
            ));
        }
        Ok(info)
    }

    fn supports_subtitle_search(&self) -> bool {
        true
    }

    fn create_subtitle_search_request(
        &self,
        _context: &PlaybackProviderContext,
        target: &SubtitleSearchTarget,
        language: &str,
    ) -> Option<PlaybackRequest> {
        // Without `isPerfectMatch` every result comes back, and `IsHashMatch` marks the ones that
        // match the file.
        let endpoint = remote_subtitles(target, &language.trim().to_lowercase())?;
        Some(PlaybackRequest {
            replay_safe: true,
            ..PlaybackRequest::get(endpoint)
        })
    }

    fn parse_subtitle_search_response(
        &self,
        body: &[u8],
    ) -> Result<SubtitleSearchResults, PlaybackParseError> {
        let Ok(Value::Array(results)) = wire::parse(body) else {
            return Err(PlaybackParseError(
                "The server sent an unreadable subtitle list.".into(),
            ));
        };
        let results = results
            .iter()
            .map(search_result)
            .filter(SubtitleSearchResult::is_valid)
            .collect();
        Ok(SubtitleSearchResults {
            results,
            warnings: Vec::new(),
        })
    }

    fn create_subtitle_download_request(
        &self,
        _context: &PlaybackProviderContext,
        target: &SubtitleSearchTarget,
        result: &SubtitleSearchResult,
    ) -> Option<PlaybackRequest> {
        // Not safe to replay: a second one could spend the viewer's quota with the subtitle service.
        Some(PlaybackRequest::post(
            remote_subtitles(target, &result.id)?,
            None,
        ))
    }

    fn parse_subtitle_download_response(
        &self,
        _context: &PlaybackProviderContext,
        _target: &SubtitleSearchTarget,
        _result: &SubtitleSearchResult,
        _body: &[u8],
    ) -> Result<SubtitleDownload, PlaybackParseError> {
        // 204: the server saved the file beside the media and refreshes the item. Playback info
        // then lists it as an external stream.
        Ok(SubtitleDownload::NeedsPlaybackInfo)
    }

    fn create_report_request(&self, report: &PlaybackReport) -> Option<PlaybackReportRequest> {
        Some(report_request(report))
    }
}

fn remote_subtitles(target: &SubtitleSearchTarget, name: &str) -> Option<String> {
    let item = &target.media.item_id;
    (!item.is_empty() && !name.is_empty())
        .then(|| format!("/Items/{}/RemoteSearch/Subtitles/{}", pct(item), pct(name)))
}

fn search_result(wire: &Value) -> SubtitleSearchResult {
    SubtitleSearchResult {
        id: wire.text("Id"),
        provider: wire.text("ProviderName"),
        language: wire.text("ThreeLetterISOLanguageName"),
        title: wire.text("Name"),
        format: wire.str("Format").to_lowercase(),
        downloads: wire.long("DownloadCount"),
        score: wire.number("CommunityRating"),
        hearing_impaired: wire.flag("HearingImpaired"),
        forced: wire.flag("Forced"),
        machine_translated: wire.flag("MachineTranslated"),
        ai_translated: wire.flag("AiTranslated"),
        hash_match: wire.flag("IsHashMatch"),
        uploaded_at: parse_instant(wire.str("DateCreated")),
    }
}

fn report_request(report: &PlaybackReport) -> PlaybackReportRequest {
    let endpoint = match report.event {
        PlaybackReportEvent::Start => "/Sessions/Playing",
        PlaybackReportEvent::Progress
        | PlaybackReportEvent::Pause
        | PlaybackReportEvent::Resume => "/Sessions/Playing/Progress",
        PlaybackReportEvent::Stop => "/Sessions/Playing/Stopped",
    };
    let mut body = Map::from_iter([("ItemId".to_owned(), json!(report.media.item_id))]);
    let mut set = |key: &str, value: Option<Value>| {
        if let Some(value) = value {
            body.insert(key.into(), value);
        }
    };
    let text = |text: &str| Some(text).filter(|text| !text.is_empty()).map(Value::from);
    set(
        "PositionTicks",
        report
            .position_ms
            .filter(|ms| *ms >= 0)
            .map(|ms| ms_to_ticks(ms).into()),
    );
    set("MediaSourceId", text(&report.media_version_id));
    set("PlaySessionId", text(&report.playback_session_id));
    // `PlaybackStopInfo` has no more fields than these.
    let stopped = report.event == PlaybackReportEvent::Stop;
    if !stopped {
        let index = |id: &str| {
            id.trim()
                .parse::<i32>()
                .ok()
                .filter(|index| *index >= 0)
                .map(Value::from)
        };
        set("CanSeek", Some(report.can_seek.into()));
        set("IsPaused", Some(report.is_paused.into()));
        set("IsMuted", Some(report.is_muted.into()));
        set(
            "PlayMethod",
            Some(play_method(&report.playback_method).into()),
        );
        set(
            "RepeatMode",
            text(&report.repeat_mode).or(Some("RepeatNone".into())),
        );
        set(
            "PlaybackOrder",
            text(&report.playback_order).or(Some("Default".into())),
        );
        set("AudioStreamIndex", index(&report.audio_track_id));
        set("SubtitleStreamIndex", index(&report.subtitle_track_id));
    }
    let request = PlaybackRequest {
        method: HttpMethod::Post,
        endpoint: endpoint.into(),
        body: Some(body.into()),
        ..Default::default()
    };
    // While something plays, an expired session must not end it.
    PlaybackReportRequest {
        request,
        defer_session_expiry: !stopped,
    }
}

fn play_method(method: &str) -> &'static str {
    match method.trim().to_lowercase().as_str() {
        "transcode" => "Transcode",
        "directstream" => "DirectStream",
        _ => "DirectPlay",
    }
}
