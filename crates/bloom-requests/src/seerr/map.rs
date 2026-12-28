//! Seerr's JSON as the shared discovery types.

use bloom_models::requests::{DiscoverRow, DiscoveryItem, RequestBackend, RequestItem, RequestMediaType, RequestStatus};
use serde_json::Value;

pub(super) fn text(value: &Value, key: &str) -> String { value[key].as_str().unwrap_or_default().to_owned() }

pub(super) fn int(value: &Value, key: &str) -> Option<i32> { value[key].as_i64().and_then(|number| number.try_into().ok()) }

pub(super) fn list<'a>(value: &'a Value, key: &str) -> &'a [Value] { value[key].as_array().map_or(&[], Vec::as_slice) }

/// The title's type; `fallback` where a list of one type leaves it out.
fn media_type(item: &Value, fallback: Option<RequestMediaType>) -> Option<RequestMediaType> {
    match item["mediaType"].as_str().unwrap_or_default() {
        "" => fallback,
        name => RequestMediaType::from_name(&name.to_ascii_lowercase()),
    }
}

/// People and collections are left out.
pub(super) fn titles(results: &[Value], fallback: Option<RequestMediaType>) -> Vec<DiscoveryItem> {
    results.iter().filter_map(|item| title(item, media_type(item, fallback)?)).collect()
}

pub(super) fn title(item: &Value, media_type: RequestMediaType) -> Option<DiscoveryItem> {
    let tmdb_id = item["id"].as_i64().filter(|id| *id > 0)?;
    let (name, date) = match media_type { RequestMediaType::Movie => ("title", "releaseDate"), RequestMediaType::Tv => ("name", "firstAirDate") };
    let (poster_path, backdrop_path) = (text(item, "posterPath"), text(item, "backdropPath"));
    Some(DiscoveryItem {
        name: text(item, name),
        overview: text(item, "overview"),
        production_year: text(item, date).split('-').next().and_then(|year| year.parse().ok()).unwrap_or_default(),
        image_url: tmdb_image(&poster_path, "w342"),
        backdrop_url: tmdb_image(&backdrop_path, "w1280"),
        poster_path, backdrop_path,
        status: media_status(&item["mediaInfo"]),
        ..DiscoveryItem::new(RequestBackend::Seerr, media_type, tmdb_id)
    })
}

/// Seerr's `MediaStatus`. 6 is blocklisted there since Jellyseerr 2, and was deleted before.
fn media_status(info: &Value) -> RequestStatus {
    match int(info, "status") {
        Some(2) => RequestStatus::Pending,
        Some(3) => RequestStatus::Processing,
        Some(4) => RequestStatus::Partial,
        Some(5) => RequestStatus::Available,
        Some(6 | 7) => RequestStatus::Deleted,
        _ => RequestStatus::default(),
    }
}

fn tmdb_image(path: &str, size: &str) -> String {
    if path.is_empty() || path.starts_with("http://") || path.starts_with("https://") { path.to_owned() }
    else { format!("https://image.tmdb.org/t/p/{size}{path}") }
}

pub(super) fn page(body: &Value, fallback: Option<RequestMediaType>) -> DiscoverRow {
    let page = int(body, "page").unwrap_or(1).max(1);
    DiscoverRow {
        items: titles(list(body, "results"), fallback),
        page, next_page: page.saturating_add(1), has_more: page < int(body, "totalPages").unwrap_or_default(),
        ..DiscoverRow::default()
    }
}

/// What a request list entry says of its title: requests name neither it nor its poster.
pub(super) fn requested_title(request: &Value) -> Option<(RequestMediaType, i64)> {
    let media = &request["media"];
    // Series carry the type as `mediaType` on the media, and as `type` on the request.
    let kind = media_type(media, RequestMediaType::from_name(request["type"].as_str().unwrap_or_default()))?;
    Some((kind, media["tmdbId"].as_i64().filter(|id| *id > 0)?))
}

pub(super) fn request(request: &Value, mut item: DiscoveryItem) -> RequestItem {
    let status = int(request, "status").unwrap_or_default();
    // A 4K request has its own copy to wait for.
    let media = if request["is4k"] == true { "status4k" } else { "status" };
    let state = request_state(status, int(&request["media"], media).unwrap_or_default());
    item.status = if state == "partially_available" { RequestStatus::Partial } else { state.into() };
    RequestItem {
        item,
        request_id: request["id"].as_i64().unwrap_or_default().to_string(),
        request_state: state.into(),
        requested_seasons: list(request, "seasons").iter().filter_map(|season| int(season, "seasonNumber")).collect(),
        created_at: text(request, "createdAt"),
        // Requesters may remove only their pending requests.
        can_cancel: status == 1,
    }
}

/// Seerr's `MediaRequestStatus` (1 pending, 2 approved, 3 declined, 4 failed, 5 completed) together
/// with how much of the title is there.
fn request_state(request: i32, media: i32) -> &'static str {
    match (request, media) {
        (_, 5) | (5, _) => "available",
        (_, 4) => "partially_available",
        (1, _) => "pending",
        (2, 3) => "processing",
        (2, _) => "approved",
        (3, _) => "declined",
        (4, _) => "failed",
        _ => "",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn titles_take_the_fields_of_their_type() {
        let movie = json!({"id": 603, "mediaType": "movie", "title": "The Matrix", "name": "wrong", "releaseDate": "1999-03-30",
            "firstAirDate": "2001-01-01", "overview": "Wake up.", "posterPath": "/p.jpg", "backdropPath": "/b.jpg", "mediaInfo": {"status": 5}});
        let item = title(&movie, RequestMediaType::Movie).unwrap();
        assert_eq!((item.name.as_str(), item.production_year, item.overview.as_str()), ("The Matrix", 1999, "Wake up."));
        assert_eq!((item.image_url.as_str(), item.backdrop_url.as_str()),
            ("https://image.tmdb.org/t/p/w342/p.jpg", "https://image.tmdb.org/t/p/w1280/b.jpg"));
        assert_eq!((item.poster_path.as_str(), item.status.clone(), item.item_id().as_str()), ("/p.jpg", RequestStatus::Available, "request:movie:603"));
        assert_eq!((item.requestable, item.backend), (None, RequestBackend::Seerr));

        let show = title(&json!({"id": 1396, "name": "Breaking Bad", "firstAirDate": "", "posterPath": null}), RequestMediaType::Tv).unwrap();
        assert_eq!((show.name.as_str(), show.production_year, show.image_url.as_str(), show.status), ("Breaking Bad", 0, "", RequestStatus::default()));
        assert_eq!(title(&json!({"id": 0, "title": "x"}), RequestMediaType::Movie), None);
    }

    #[test]
    fn lists_keep_movies_and_shows_only() {
        let results = [json!({"id": 1, "mediaType": "person"}), json!({"id": 2, "mediaType": "TV"}), json!({"id": 3}), json!("x"), json!({"mediaType": "movie"})];
        assert_eq!(titles(&results, None).iter().map(|item| item.tmdb_id).collect::<Vec<_>>(), [2]);
        assert_eq!(titles(&results, Some(RequestMediaType::Movie)).iter().map(|item| item.tmdb_id).collect::<Vec<_>>(), [2, 3]);
    }

    #[test]
    fn every_media_status_has_its_token() {
        let of = |status: i32| media_status(&json!({"status": status}));
        assert_eq!([1, 2, 3, 4, 5, 6, 7, 99].map(of), [RequestStatus::default(), RequestStatus::Pending, RequestStatus::Processing,
            RequestStatus::Partial, RequestStatus::Available, RequestStatus::Deleted, RequestStatus::Deleted, RequestStatus::default()]);
    }

    #[test]
    fn a_request_combines_its_status_with_the_medias() {
        for (request, media, state) in [(1, 2, "pending"), (2, 3, "processing"), (2, 2, "approved"), (3, 1, "declined"), (4, 1, "failed"),
            (2, 4, "partially_available"), (2, 5, "available"), (5, 1, "available"), (0, 0, "")] {
            assert_eq!(request_state(request, media), state, "{request} {media}");
        }
        let wire = json!({"id": 12, "status": 2, "is4k": true, "createdAt": "2026-01-02", "seasons": [{"seasonNumber": 1}, {"seasonNumber": 3}],
            "media": {"mediaType": "tv", "tmdbId": 9, "status": 5, "status4k": 4}});
        assert_eq!(requested_title(&wire), Some((RequestMediaType::Tv, 9)));
        let item = request(&wire, DiscoveryItem::new(RequestBackend::Seerr, RequestMediaType::Tv, 9));
        assert_eq!((item.request_id.as_str(), item.request_state.as_str(), item.item.status.clone()), ("12", "partially_available", RequestStatus::Partial));
        assert_eq!((item.requested_seasons, item.created_at.as_str(), item.can_cancel), (vec![1, 3], "2026-01-02", false));
    }

    #[test]
    fn pages_say_whether_more_follows() {
        let row = page(&json!({"page": 2, "totalPages": 3, "results": []}), None);
        assert_eq!((row.page, row.next_page, row.has_more), (2, 3, true));
        let row = page(&json!({"page": 3, "totalPages": 3, "results": []}), None);
        assert!(!row.has_more);
        assert_eq!(page(&json!({}), None).next_page, 2);
    }
}
