use bloom_config::Paths;
use bloom_http::testing::{FakeHttp, Reply};
use bloom_rt::Timers;
use serde_json::json;

use super::*;

fn episode() -> Lookup {
    Lookup {
        item_id: "episode-1".into(),
        media_type: MediaType::Episode,
        season: Some(1),
        episode: Some(1),
        duration_ms: 3_600_000,
        provider_ids: ids(&[("Imdb", "tt0903747"), ("Tmdb", "1396")]),
        ..Lookup::default()
    }
}

fn ids(ids: &[(&str, &str)]) -> ProviderIds {
    ids.iter().map(|(name, id)| ((*name).to_owned(), (*id).to_owned())).collect()
}

fn ranges(segments: &[MediaSegment]) -> Vec<(MediaSegmentType, i64, i64)> {
    segments.iter().map(|segment| (segment.segment_type.clone(), segment.start_ms, segment.end_ms)).collect()
}

fn segment(kind: MediaSegmentType, source: &str, start: i64, end: i64) -> MediaSegment {
    episode().segment(kind, source, start * 1000, end * 1000)
}

/// The services over a fake network, asked in this order.
fn services(order: &[&str]) -> (FakeHttp, ExternalSegments, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let config = Config::open(Paths::under(dir.path()), Timers::manual());
    config.set_segment_provider_order(&order.iter().map(|name| (*name).to_owned()).collect::<Vec<_>>());
    let http = FakeHttp::new();
    (http.clone(), ExternalSegments::new(config, http.transport()), dir)
}

#[test]
fn parses_the_intro_db_v4_arrays() {
    let answer = json!({
        "tvdb_id": 81189, "type": "tv", "season": 1, "episode": 1,
        "intro": [{"start_ms": 30000, "end_ms": 90000}],
        "recap": [{"start_ms": 0, "end_ms": 25000}],
        "credits": [{"start_ms": 3300000, "end_ms": 3600000}],
        "preview": [{"start_ms": 3200000, "end_ms": 3250000}],
    });
    let segments = the_intro_db_segments(&answer, &episode());
    assert_eq!(
        ranges(&segments),
        [
            (MediaSegmentType::Intro, 30_000, 90_000),
            (MediaSegmentType::Recap, 0, 25_000),
            (MediaSegmentType::Outro, 3_300_000, 3_600_000),
            (MediaSegmentType::Preview, 3_200_000, 3_250_000),
        ]
    );
    assert_eq!(segments[0].source, "theintrodb");
    assert_eq!(segments[0].start_seconds(), 30.0);
    assert_eq!(segments[0].end_seconds(), 90.0);
}

#[test]
fn rejects_malformed_the_intro_db_timestamps() {
    let answer = json!({"intro": [
        {"end_ms": 10000},
        {"start_ms": 10000},
        {"start_ms": "bad", "end_ms": 10000},
        {"start_ms": 1000, "end_ms": false},
        {"start_ms": -1, "end_ms": 10000},
        {"start_ms": 1000, "end_ms": 1000},
        {"start_ms": 1.5, "end_ms": 10000},
        {"start_ms": 1000, "end_ms": 1e100},
        null,
        {"start_ms": 1234, "end_ms": 9876},
    ]});
    assert_eq!(ranges(&the_intro_db_segments(&answer, &episode())), [(MediaSegmentType::Intro, 1234, 9876)]);
}

#[test]
fn ignores_the_intro_db_answers_without_timestamps() {
    let versions =
        json!({"tvdb_id": 81189, "type": "tv", "versions": [{"duration_ms": 3600000, "submission_count": 10}]});
    let episodes = json!({"tvdb_id": 81189, "type": "tv", "episodes": [{"season": 1, "episode": 1, "intro": 10}]});
    assert_eq!(the_intro_db_segments(&versions, &episode()), []);
    assert_eq!(the_intro_db_segments(&episodes, &episode()), []);
}

#[test]
fn null_means_the_start_or_the_end_of_the_title() {
    let answer = json!({
        "recap": [{"start_ms": null, "end_ms": 10000}],
        "credits": [{"start_ms": 3300000, "end_ms": null}],
    });
    assert_eq!(
        ranges(&the_intro_db_segments(&answer, &episode())),
        [(MediaSegmentType::Recap, 0, 10_000), (MediaSegmentType::Outro, 3_300_000, 3_600_000)]
    );
}

#[test]
fn drops_open_ended_segments_without_a_duration() {
    let answer = json!({"intro": [{}], "credits": [{"start_ms": 1000, "end_ms": null}]});
    assert_eq!(the_intro_db_segments(&answer, &Lookup { duration_ms: 0, ..episode() }), []);
}

#[test]
fn parses_intro_db_segments() {
    let answer = json!({
        "intro": {"start_sec": 5.5, "end_sec": 75.0, "confidence": 0.91, "submission_count": 8},
        "outro": {"start_ms": 3300000, "end_ms": 3600000},
    });
    let segments = intro_db_segments(&answer, &episode());
    assert_eq!(
        ranges(&segments),
        [(MediaSegmentType::Intro, 5500, 75_000), (MediaSegmentType::Outro, 3_300_000, 3_600_000)]
    );
    assert_eq!((segments[0].source.as_str(), segments[0].submission_count), ("introdb", 8));
    assert_eq!(segments[0].confidence, 0.91);
}

#[test]
fn parses_intro_db_clock_times() {
    let answer = json!({"intro": {"start_sec": "1:05", "end_sec": "0:02:15"}});
    assert_eq!(ranges(&intro_db_segments(&answer, &episode())), [(MediaSegmentType::Intro, 65_000, 135_000)]);
    let milliseconds = json!({"intro": {"start_ms": "65000", "end_ms": "0:02:15"}});
    assert_eq!(ranges(&intro_db_segments(&milliseconds, &episode())), [(MediaSegmentType::Intro, 65_000, 135_000)]);
}

#[test]
fn drops_intro_db_segments_with_invalid_text() {
    let answer = json!({"intro": {"start_sec": "not-a-time", "end_sec": "1:00"}});
    assert_eq!(intro_db_segments(&answer, &episode()), []);
    assert_eq!(intro_db_segments(&json!({}), &episode()), []);
}

#[test]
fn merging_keeps_the_servers_segments_and_fills_missing_types() {
    let server = segment(MediaSegmentType::Intro, "jellyfin", 10, 70);
    let outro = segment(MediaSegmentType::Outro, "theintrodb", 3300, 3600);
    let external = vec![segment(MediaSegmentType::Intro, "theintrodb", 30, 90), outro.clone()];
    assert_eq!(merge(vec![server.clone()], external), [server, outro]);
}

#[test]
fn merging_keeps_repeated_ranges_of_a_type() {
    // Silo can return several ranges of one type, such as an intro after a cold open and another
    // midway.
    let server =
        vec![segment(MediaSegmentType::Intro, "scanner", 60, 90), segment(MediaSegmentType::Intro, "", 1300, 1330)];
    let external = vec![
        segment(MediaSegmentType::Intro, "theintrodb", 0, 30),
        segment(MediaSegmentType::Outro, "theintrodb", 1700, 1750),
        segment(MediaSegmentType::Outro, "theintrodb", 3500, 3600),
    ];
    assert!(!is_complete(&server));
    let merged = merge(server.clone(), external.clone());
    assert_eq!(merged, [server.clone(), external[1..].to_vec()].concat());
    // Merging the result again repeats nothing.
    assert_eq!(merge(server, merged.clone()), merged);
    // A later service adds nothing for a type an earlier one filled.
    let later = vec![segment(MediaSegmentType::Outro, "introdb", 3400, 3600)];
    assert_eq!(merge(merged.clone(), later), merged);
}

#[test]
fn asks_the_intro_db_for_the_best_known_id() {
    struct Case {
        name: &'static str,
        ids: &'static [(&'static str, &'static str)],
        kind: MediaType,
        numbers: (Option<i32>, Option<i32>),
        duration: i64,
        /// The query, or nothing when no request goes out.
        query: Option<&'static str>,
    }
    let case = |name, ids, kind, numbers, duration, query| Case { name, ids, kind, numbers, duration, query };
    let hour = 3_600_000;
    let first = (Some(1), Some(1));
    let tvdb: &[_] = &[("Tvdb", "81189")];
    let cases = [
        case(
            "tvdb first",
            &[("Tvdb", " 81189 "), ("Tmdb", "1396"), ("Imdb", "tt0903747")],
            MediaType::Episode,
            first,
            hour,
            Some("tvdb_id=81189&season=1&episode=1&mapping=altdvd&duration_ms=3600000"),
        ),
        case(
            "tmdb next",
            &[("Tvdb", ""), ("Tmdb", "1396"), ("Imdb", "tt0903747")],
            MediaType::Episode,
            first,
            hour,
            Some("tmdb_id=1396&season=1&episode=1&mapping=altdvd&duration_ms=3600000"),
        ),
        case(
            "imdb last",
            &[("Imdb", "tt0903747")],
            MediaType::Episode,
            first,
            0,
            Some("imdb_id=tt0903747&season=1&episode=1&mapping=altdvd"),
        ),
        case(
            "special",
            tvdb,
            MediaType::Episode,
            (Some(0), Some(1)),
            0,
            Some("tvdb_id=81189&season=0&episode=1&mapping=altdvd"),
        ),
        case(
            "episode zero",
            tvdb,
            MediaType::Episode,
            (Some(1), Some(0)),
            0,
            Some("tvdb_id=81189&season=1&episode=0&mapping=altdvd"),
        ),
        case("movie", &[("Tvdb", "169")], MediaType::Movie, first, 7_200_000, Some("tvdb_id=169&duration_ms=7200000")),
        case("no season", tvdb, MediaType::Episode, (None, Some(1)), 0, None),
        case("no episode", tvdb, MediaType::Episode, (Some(1), None), 0, None),
        case("negative season", tvdb, MediaType::Episode, (Some(-1), Some(1)), 0, None),
        case("invalid season", tvdb, MediaType::Episode, (Some(1001), Some(1)), 0, None),
        case("invalid episode", tvdb, MediaType::Episode, (Some(1), Some(10_001)), 0, None),
        case("no ID", &[("Tvdb", " ")], MediaType::Movie, (None, None), 0, None),
        case("other type", tvdb, MediaType::Series, (None, None), 0, None),
    ];
    for case in cases {
        let (http, services, _dir) = services(&["theintrodb"]);
        http.handle(|_| {
            let body = r#"{"tvdb_id":81189,"type":"tv","intro":[{"start_ms":1000,"end_ms":60000}]}"#;
            Some(Reply::json(200, body))
        });
        let lookup = Lookup {
            item_id: "item-1".into(),
            media_type: case.kind,
            season: case.numbers.0,
            episode: case.numbers.1,
            duration_ms: case.duration,
            episode_order: "altdvd".into(),
            provider_ids: ids(case.ids),
        };
        let segments = services.complete(&lookup, Vec::new());
        let requests = http.requests();
        let sent: Vec<_> = requests.iter().map(|request| request.url.as_str()).collect();
        let expected = case.query.map(|query| format!("https://api.theintrodb.org/v4/media?{query}"));
        assert_eq!(sent, expected.iter().map(String::as_str).collect::<Vec<_>>(), "{}", case.name);
        assert_eq!(segments.len(), sent.len(), "{}", case.name);
        for request in &requests {
            assert_eq!(request.method, bloom_http::Method::Get);
            assert!(!request.headers.contains("Authorization") && !request.headers.contains("X-Emby-Token"));
            assert_eq!(segments[0].item_id, "item-1");
        }
    }
}

#[test]
fn the_next_service_is_asked_after_an_error() {
    for status in [400, 404, 429, 500] {
        let (http, services, _dir) = services(&["theintrodb", "introdb"]);
        http.on("GET", "/v4/media", Reply::json(status, r#"{"error":"unavailable"}"#));
        http.on("GET", "/segments", Reply::json(200, r#"{"recap":{"start_ms":1000,"end_ms":10000}}"#));
        let lookup = Lookup { provider_ids: ids(&[("Tvdb", "81189"), ("Imdb", "tt0903747")]), ..episode() };
        let intro = segment(MediaSegmentType::Intro, "server", 2, 60);
        let segments = services.complete(&lookup, vec![intro.clone()]);
        let urls: Vec<_> = http.requests().iter().map(|request| Url::parse(&request.url).unwrap()).collect();
        assert_eq!(urls.len(), 2, "status {status}");
        assert_eq!(urls[0].path(), "/v4/media");
        assert_eq!(urls[1].host_str(), Some("api.introdb.app"));
        assert_eq!(urls[1].query(), Some("imdb_id=tt0903747&season=1&episode=1"));
        assert_eq!(segments, [intro, segment(MediaSegmentType::Recap, "introdb", 1, 10)]);
    }
}
