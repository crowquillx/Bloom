//! Segments from public databases, for what a server does not know.

use bloom_config::Config;
use bloom_config::logging::category::MEDIA_SEGMENTS;
use bloom_http::{HttpTransport, Request, RequestOptions};
use bloom_models::{MediaSegment, MediaSegmentType, MediaType, ProviderIds};
use serde_json::Value;
use url::Url;

const THE_INTRO_DB: &str = "theintrodb";
const INTRO_DB: &str = "introdb";

/// The types a title should have; the services are asked while one of them is missing.
const WANTED: [MediaSegmentType; 4] =
    [MediaSegmentType::Intro, MediaSegmentType::Outro, MediaSegmentType::Recap, MediaSegmentType::Preview];

/// What identifies a title to the services. For an episode the provider IDs are its series'.
#[derive(Clone, Debug, Default)]
pub(crate) struct Lookup {
    pub item_id: String,
    pub media_type: MediaType,
    pub season: Option<i32>,
    pub episode: Option<i32>,
    pub duration_ms: i64,
    /// How the server numbers the episodes, such as `dvd`.
    pub episode_order: String,
    pub provider_ids: ProviderIds,
}

impl Lookup {
    fn provider_id(&self, name: &str) -> Option<&str> {
        self.provider_ids.get(name).map(|id| id.trim()).filter(|id| !id.is_empty())
    }

    fn segment(&self, segment_type: MediaSegmentType, source: &str, start_ms: i64, end_ms: i64) -> MediaSegment {
        MediaSegment {
            item_id: self.item_id.clone(),
            segment_type,
            source: source.to_owned(),
            start_ms,
            end_ms,
            ..MediaSegment::default()
        }
    }
}

pub(crate) struct ExternalSegments {
    config: Config,
    /// Carries no sign-in: these services must not see one.
    transport: HttpTransport,
}

impl ExternalSegments {
    pub fn new(config: Config, transport: HttpTransport) -> Self {
        Self { config, transport }
    }

    /// Asks the services in the viewer's order until every type is there.
    pub fn complete(&self, lookup: &Lookup, mut segments: Vec<MediaSegment>) -> Vec<MediaSegment> {
        for service in self.config.segment_provider_order() {
            if is_complete(&segments) {
                break;
            }
            let found = match service.trim().to_lowercase().replace(['-', '_'], "").as_str() {
                THE_INTRO_DB => {
                    self.read(the_intro_db_url(lookup)).map(|answer| the_intro_db_segments(&answer, lookup))
                }
                INTRO_DB => self.read(intro_db_url(lookup)).map(|answer| intro_db_segments(&answer, lookup)),
                _ => {
                    log::debug!(target: MEDIA_SEGMENTS, "Skipping an unknown media segment provider");
                    None
                }
            };
            segments = merge(segments, found.unwrap_or_default());
        }
        segments
    }

    /// Asks once: segments are not worth a wait.
    fn read(&self, url: Option<Url>) -> Option<Value> {
        let answer = self.transport.send(&RequestOptions::default(), Request::get(url?));
        answer
            .inspect_err(|error| log::debug!(target: MEDIA_SEGMENTS, "External segments are unavailable: {error}"))
            .ok()?
            .json()
            .ok()
    }
}

fn the_intro_db_url(lookup: &Lookup) -> Option<Url> {
    let numbers = match lookup.media_type {
        MediaType::Movie => None,
        MediaType::Episode => Some((
            lookup.season.filter(|season| (0..=1000).contains(season))?,
            lookup.episode.filter(|episode| (0..=10_000).contains(episode))?,
        )),
        _ => return None,
    };
    let (key, id) = [("tvdb_id", "Tvdb"), ("tmdb_id", "Tmdb"), ("imdb_id", "Imdb")]
        .into_iter()
        .find_map(|(key, name)| Some((key, lookup.provider_id(name)?)))?;
    let mut url = Url::parse("https://api.theintrodb.org/v4/media").ok()?;
    let mut query = url.query_pairs_mut();
    query.append_pair(key, id);
    if let Some((season, episode)) = numbers {
        query.append_pair("season", &season.to_string()).append_pair("episode", &episode.to_string());
        let order = lookup.episode_order.trim();
        if !order.is_empty() {
            query.append_pair("mapping", order);
        }
    }
    if lookup.duration_ms > 0 {
        query.append_pair("duration_ms", &lookup.duration_ms.to_string());
    }
    drop(query);
    Some(url)
}

fn intro_db_url(lookup: &Lookup) -> Option<Url> {
    if lookup.media_type != MediaType::Episode {
        return None;
    }
    let (season, episode) =
        (lookup.season.filter(|season| *season > 0)?, lookup.episode.filter(|episode| *episode > 0)?);
    let mut url = Url::parse("https://api.introdb.app/segments").ok()?;
    url.query_pairs_mut()
        .append_pair("imdb_id", lookup.provider_id("Imdb")?)
        .append_pair("season", &season.to_string())
        .append_pair("episode", &episode.to_string());
    Some(url)
}

/// Lists of ranges in whole milliseconds. A `null` start is the beginning, a `null` end the end;
/// a missing or odd one makes the range unusable.
fn the_intro_db_segments(answer: &Value, lookup: &Lookup) -> Vec<MediaSegment> {
    let time = |range: &Value, key: &str, open: i64| match range.get(key)? {
        Value::Null => Some(open),
        value => value
            .as_i64()
            .or_else(|| value.as_f64().filter(|ms| ms.fract() == 0.0 && ms.abs() < 1e15).map(|ms| ms as i64)),
    };
    let kinds = [
        ("intro", MediaSegmentType::Intro),
        ("recap", MediaSegmentType::Recap),
        ("credits", MediaSegmentType::Outro),
        ("preview", MediaSegmentType::Preview),
    ];
    let mut segments = Vec::new();
    for (key, kind) in kinds {
        for range in answer[key].as_array().into_iter().flatten() {
            if let (Some(start), Some(end)) = (time(range, "start_ms", 0), time(range, "end_ms", lookup.duration_ms))
                && start >= 0
                && end > start
            {
                segments.push(lookup.segment(kind.clone(), THE_INTRO_DB, start, end));
            }
        }
    }
    segments
}

/// One range of each type, in seconds or milliseconds, as a number or as text such as `1:05`.
fn intro_db_segments(answer: &Value, lookup: &Lookup) -> Vec<MediaSegment> {
    let kinds =
        [("intro", MediaSegmentType::Intro), ("recap", MediaSegmentType::Recap), ("outro", MediaSegmentType::Outro)];
    let read = |(key, kind): (&str, MediaSegmentType)| {
        let range = &answer[key];
        let start = seconds(&range["start_sec"], &range["start_ms"])?;
        let end = seconds(&range["end_sec"], &range["end_ms"])?;
        let ms = |seconds: f64| (seconds * 1000.0).round() as i64;
        (start >= 0.0 && end > start).then(|| MediaSegment {
            confidence: range["confidence"].as_f64().unwrap_or_default(),
            submission_count: range["submission_count"].as_i64().and_then(|n| n.try_into().ok()).unwrap_or_default(),
            ..lookup.segment(kind, INTRO_DB, ms(start), ms(end))
        })
    };
    kinds.into_iter().filter_map(read).collect()
}

fn seconds(seconds: &Value, milliseconds: &Value) -> Option<f64> {
    let (value, unit) = if seconds.is_null() { (milliseconds, 1000.0) } else { (seconds, 1.0) };
    match value {
        Value::Number(number) => Some(number.as_f64()? / unit),
        // A clock time is in seconds under either name.
        Value::String(text) if text.contains(':') => clock_seconds(text),
        Value::String(text) => Some(text.trim().parse::<f64>().ok().filter(|number| number.is_finite())? / unit),
        _ => None,
    }
}

/// `mm:ss` or `hh:mm:ss`.
fn clock_seconds(text: &str) -> Option<f64> {
    let parts: Vec<f64> = text
        .split(':')
        .map(|part| part.trim().parse::<f64>().ok().filter(|number| number.is_finite() && *number >= 0.0))
        .collect::<Option<_>>()?;
    matches!(parts.len(), 2 | 3).then(|| parts.iter().fold(0.0, |total, part| total * 60.0 + part))
}

/// Adds the candidates of every wanted type that `base` lacks, with all their ranges.
fn merge(mut base: Vec<MediaSegment>, candidates: Vec<MediaSegment>) -> Vec<MediaSegment> {
    let missing: Vec<_> =
        WANTED.into_iter().filter(|kind| !base.iter().any(|segment| segment.segment_type == *kind)).collect();
    base.extend(candidates.into_iter().filter(|segment| missing.contains(&segment.segment_type)));
    base
}

pub(crate) fn is_complete(segments: &[MediaSegment]) -> bool {
    WANTED.iter().all(|kind| segments.iter().any(|segment| segment.segment_type == *kind))
}

#[cfg(test)]
mod tests;
