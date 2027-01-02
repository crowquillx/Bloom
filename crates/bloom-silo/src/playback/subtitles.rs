//! Subtitle sync, and online subtitle search.

use bloom_models::dates::parse_instant;
use bloom_models::http::HttpMethod;
use bloom_models::provider::{
    PlaybackParseError, PlaybackProviderContext, PlaybackRequest, SubtitleDownload,
    SubtitleSearchResults, SubtitleSearchStatus, SubtitleSearchTarget,
};
use bloom_models::subtitle_search::{DownloadedSubtitle, SubtitleSearchResult};
use bloom_models::subtitle_sync::{
    SubtitleSyncCapability, SubtitleSyncJob, SubtitleSyncState, SubtitleSyncStatus, SubtitleTiming,
};
use serde_json::{Value, json};

use super::url::authorized;
use crate::encoding::{percent_encoded, query_value};
use crate::json::{self, Wire, identity, parse_object};

fn is_available(document: &impl Wire) -> bool {
    document.text("state") == "available" && document.flag("allowed")
}

// Sync

/// A key as the sync routes' path pattern accepts it: `stored-17`, or `external-` and 64 hex
/// digits.
pub(super) fn sync_key(key: &str) -> Option<&str> {
    let is_stored = key.strip_prefix("stored-").is_some_and(|id| {
        !id.is_empty() && !id.starts_with('0') && id.bytes().all(|byte| byte.is_ascii_digit())
    });
    let is_external = key.strip_prefix("external-").is_some_and(|hash| {
        hash.len() == 64
            && hash
                .bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    });
    (is_stored || is_external).then_some(key)
}

pub(super) fn sync_status_request() -> PlaybackRequest {
    PlaybackRequest {
        replay_safe: true,
        ..PlaybackRequest::get("/api/v2/subtitles/sync/status")
    }
}

pub(super) fn sync_capability(body: &[u8]) -> SubtitleSyncCapability {
    let status = parse_object(body).unwrap_or_default();
    let available = is_available(&status);
    SubtitleSyncCapability {
        available,
        auto_sync: available && status.flag("auto_sync"),
        external: available && status.flag("external"),
    }
}

/// A read, or a start. A repeated start returns the subtitle's active job, or starts another that
/// reaches the same timing, so a lost response may be replayed.
pub(super) fn sync_request(
    method: HttpMethod,
    file_id: &str,
    key: &str,
) -> Option<PlaybackRequest> {
    if file_id.trim().is_empty() {
        return None;
    }
    Some(PlaybackRequest {
        method,
        endpoint: format!(
            "/api/v2/subtitles/{}/sync/{}",
            percent_encoded(file_id),
            sync_key(key)?
        ),
        replay_safe: true,
        ..PlaybackRequest::default()
    })
}

/// Writes the identity timing. A replay after a lost response is refused because the ETag moved
/// on, which the caller settles with a read.
pub(super) fn timing_reset_request(
    file_id: &str,
    key: &str,
    etag: &str,
) -> Option<PlaybackRequest> {
    if etag.is_empty() {
        return None;
    }
    let mut request = sync_request(HttpMethod::Put, file_id, key)?;
    request.endpoint.push_str("/timing");
    request.body = Some(json!({ "offset_ms": 0, "scale": 1 }));
    request.if_match = Some(etag.to_owned());
    Some(request)
}

pub(super) fn sync_state(body: &[u8]) -> Option<SubtitleSyncState> {
    let document = parse_object(body)?;
    let subtitle = document.object("subtitle");
    let key = sync_key(subtitle.text("key"))?;
    let timing = subtitle.at("timing").as_object()?;
    let job = subtitle.object("sync");
    let status = match job.text("status") {
        "pending" => SubtitleSyncStatus::Pending,
        "running" => SubtitleSyncStatus::Running,
        "synced" => SubtitleSyncStatus::Synced,
        "already_synced" => SubtitleSyncStatus::AlreadySynced,
        "no_match" => SubtitleSyncStatus::NoMatch,
        "failed" => SubtitleSyncStatus::Failed,
        _ => SubtitleSyncStatus::None,
    };
    let failure = match job.text("failure") {
        "" => "",
        "subtitle_changed" => "subtitleChanged",
        "no_audio" => "noAudio",
        "unavailable" => "unavailable",
        _ => "error",
    };
    Some(SubtitleSyncState {
        key: key.to_owned(),
        media_file_id: identity(subtitle.at("media_file_id")),
        timing: SubtitleTiming {
            offset_ms: timing.number("offset_ms").unwrap_or_default().round() as i64,
            scale: timing
                .number("scale")
                .filter(|scale| *scale > 0.0)
                .unwrap_or(1.0),
        },
        job: SubtitleSyncJob {
            id: identity(job.at("id")),
            status,
            phase: job.owned("phase"),
            progress: job.number("progress").unwrap_or_default().clamp(0.0, 1.0),
            failure: failure.to_owned(),
        },
    })
}

// Search

/// The language picker holds ISO 639-2 codes and Silo takes BCP 47 tags, so a code with a
/// two-letter form is sent as that. Silo accepts any other ISO 639 code as it is.
fn bcp47(code: &str) -> String {
    let code = code.trim().to_lowercase();
    match code.as_str() {
        "eng" => "en",
        "jpn" => "ja",
        "spa" => "es",
        "fre" | "fra" => "fr",
        "ger" | "deu" => "de",
        "ita" => "it",
        "por" => "pt",
        "rus" => "ru",
        "chi" | "zho" => "zh",
        "kor" => "ko",
        "ara" => "ar",
        "hin" => "hi",
        "dut" | "nld" => "nl",
        "swe" => "sv",
        "nor" => "no",
        "dan" => "da",
        "fin" => "fi",
        "pol" => "pl",
        "tur" => "tr",
        "cze" | "ces" => "cs",
        "gre" | "ell" => "el",
        "heb" => "he",
        "ind" => "id",
        "tha" => "th",
        "vie" => "vi",
        _ => return code,
    }
    .to_owned()
}

pub(super) fn search_status_request() -> PlaybackRequest {
    PlaybackRequest {
        replay_safe: true,
        ..PlaybackRequest::get("/api/v2/subtitles/providers/status")
    }
}

/// `None` when the body is no status document.
pub(super) fn search_status(body: &[u8]) -> Option<SubtitleSearchStatus> {
    let status = parse_object(body).filter(|status| status.has("state"))?;
    Some(SubtitleSearchStatus {
        // The state is configuration, not health.
        available: is_available(&status) && status.flag("enabled"),
        providers: status
            .texts("providers")
            .into_iter()
            .filter(|provider| !provider.is_empty())
            .collect(),
    })
}

pub(super) fn search_request(
    target: &SubtitleSearchTarget,
    language: &str,
) -> Option<PlaybackRequest> {
    let language = bcp47(language);
    if target.media_version_id.is_empty() || language.is_empty() {
        return None;
    }
    let body = json!({ "media_file_id": target.media_version_id, "languages": [language] });
    Some(PlaybackRequest {
        // A read, although it is a POST.
        replay_safe: true,
        ..PlaybackRequest::post("/api/v2/subtitles/search", Some(body))
    })
}

pub(super) fn search_results(body: &[u8]) -> Result<SubtitleSearchResults, PlaybackParseError> {
    let document = parse_object(body)
        .filter(|document| document.at("results").is_array())
        .ok_or_else(|| {
            PlaybackParseError("The server sent an unreadable subtitle list.".to_owned())
        })?;
    Ok(SubtitleSearchResults {
        results: document
            .list("results")
            .iter()
            // Silo reports no file match, forced or translated flags; they stay false.
            .map(|wire| SubtitleSearchResult {
                id: identity(wire.at("id")),
                provider: wire.owned("provider"),
                language: wire.owned("language"),
                title: wire.owned("release_name"),
                format: wire.text("format").to_lowercase(),
                downloads: json::int64(wire.at("downloads")).unwrap_or_default(),
                score: wire.number("score").unwrap_or_default(),
                hearing_impaired: wire.flag("hearing_impaired"),
                uploaded_at: parse_instant(wire.text("upload_date")),
                ..SubtitleSearchResult::default()
            })
            .filter(SubtitleSearchResult::is_valid)
            .collect(),
        warnings: document
            .texts("warnings")
            .iter()
            .map(|warning| warning.trim().to_owned())
            .filter(|warning| !warning.is_empty())
            .collect(),
    })
}

/// Never replayed: the server would fetch from the provider again.
pub(super) fn download_request(
    target: &SubtitleSearchTarget,
    result: &SubtitleSearchResult,
) -> Option<PlaybackRequest> {
    let complete = [
        &target.media_version_id,
        &result.id,
        &result.provider,
        &result.language,
    ]
    .iter()
    .all(|value| !value.is_empty());
    // The result's fields go back exactly as the search sent them.
    complete.then(|| {
        PlaybackRequest::post(
            "/api/v2/subtitles/download",
            Some(json!({
                "media_file_id": target.media_version_id,
                "provider": result.provider,
                "subtitle_id": result.id,
                "language": result.language,
                "release_name": result.title,
                "score": json::number(result.score),
                "hearing_impaired": result.hearing_impaired,
            })),
        )
    })
}

pub(super) fn downloaded(
    context: &PlaybackProviderContext,
    target: &SubtitleSearchTarget,
    result: &SubtitleSearchResult,
    body: &[u8],
) -> Result<SubtitleDownload, PlaybackParseError> {
    let document = parse_object(body).unwrap_or_default();
    let stored = document.object("subtitle");
    let stored_id = identity(stored.at("id"));
    if stored_id.is_empty() {
        return Err(PlaybackParseError(
            "The server did not return the downloaded subtitle.".to_owned(),
        ));
    }
    let text = |key: &str, fallback: &str| match stored.at(key) {
        Value::String(own) => own.clone(),
        _ => fallback.to_owned(),
    };
    let format = text("format", &result.format).to_lowercase();
    // The session's sidecar route serves a stored subtitle of its file when the URL pins its ID;
    // the number in the path is then only for display. Without a session there is no URL, and the
    // subtitle appears in the next session's inventory.
    let has_session = !target.playback_session_id.is_empty() && !target.media_version_id.is_empty();
    let url = has_session.then(|| {
        // ASS is served raw, every other text format as WebVTT.
        let extension = match format.trim() {
            "ass" | "ssa" => "ass",
            _ => "vtt",
        };
        format!(
            "/api/v2/stream/{}/subtitles/0.{extension}?file_id={}&downloaded_subtitle_id={}",
            percent_encoded(&target.playback_session_id),
            query_value(&target.media_version_id),
            query_value(&stored_id),
        )
    });
    Ok(SubtitleDownload::Ready(DownloadedSubtitle {
        url: url.and_then(|url| authorized(context, &url)),
        title: text("release_name", &result.title),
        language: text("language", &result.language),
        sync_key: sync_key(&format!("stored-{stored_id}"))
            .unwrap_or_default()
            .to_owned(),
        is_hearing_impaired: stored
            .at("hearing_impaired")
            .as_bool()
            .unwrap_or(result.hearing_impaired),
        stored_id,
        format,
        ..DownloadedSubtitle::default()
    }))
}
