//! Ratings from outside the media server: MDBList with the user's own key, and AniList for
//! animation. They only decorate a page, so whatever fails is left out.

use bloom_config::ratings::{ANILIST_URL, Rating, TIMEOUT, USER_AGENT, anilist_query, mdblist_url, parse_anilist, parse_mdblist, parse_wikidata, wikidata_url, with_anilist};
use bloom_http::{HttpTransport, Request, RequestOptions};
use bloom_models::MediaItem;
use std::sync::LazyLock;
use std::thread;

static TRANSPORT: LazyLock<HttpTransport> = LazyLock::new(HttpTransport::system);

pub fn read(item: &MediaItem, mdblist_key: &str) -> Vec<Rating> { read_with(&TRANSPORT, item, mdblist_key) }

fn read_with(transport: &HttpTransport, item: &MediaItem, mdblist_key: &str) -> Vec<Rating> {
    let id = |of: &str| item.provider_ids.iter().find(|(name, _)| name.eq_ignore_ascii_case(of)).map_or("", |(_, id)| id.as_str());
    let (imdb, tmdb) = (id("imdb"), id("tmdb"));
    // Reading a rating twice changes nothing, though AniList is asked with a POST.
    let ask = |request: Request| transport.send(&RequestOptions::idempotent().attempt_timeout(TIMEOUT), request.header("User-Agent", USER_AGENT)).ok()?.json().ok();
    let animated = item.genres.iter().any(|genre| ["anime", "animation"].contains(&genre.to_lowercase().as_str()));
    thread::scope(|scope| {
        let anilist = scope.spawn(|| {
            let id = parse_wikidata(&ask(Request::get(wikidata_url(imdb).filter(|_| animated)?))?)?;
            parse_anilist(&ask(Request::post(ANILIST_URL, Vec::new()).json(&anilist_query(id)))?)
        });
        let listed = mdblist_url(mdblist_key, imdb, tmdb, if item.is_movie() { "movie" } else { "show" }).and_then(|url| ask(Request::get(url)));
        with_anilist(listed.map(|answer| parse_mdblist(&answer)).unwrap_or_default(), anilist.join().ok().flatten())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use bloom_http::testing::{FakeHttp, Reply};

    #[test]
    fn asks_only_what_is_allowed_and_useful() {
        let server = FakeHttp::new();
        server.on("GET", "/tmdb/movie/603", Reply::json(200, r#"{"ratings":[{"source":"imdb","value":8.7,"score":87},{"source":"trakt","value":null,"score":null}]}"#))
            .on("GET", "/sparql", Reply::json(200, r#"{"results":{"bindings":[{"anilistId":{"value":"21"}}]}}"#))
            .on("POST", "/", Reply::json(200, r#"{"data":{"Media":{"id":21,"averageScore":84}}}"#));
        let provider_ids = [("Imdb", "tt0133093"), ("Tmdb", "603")].map(|(name, id)| (name.to_owned(), id.to_owned())).into();
        let mut item = MediaItem { provider_ids, media_type: bloom_models::MediaType::Movie, ..MediaItem::default() };
        let read = |item: &MediaItem, key: &str| read_with(&server.transport(), item, key).into_iter().map(|rating| rating.source).collect::<Vec<_>>();
        assert!(read(&item, "").is_empty() && server.requests().is_empty(), "without a key and for no animation nobody is asked");
        assert_eq!(read(&item, "key"), ["imdb", "trakt"]);
        item.genres = vec!["Animation".into()];
        assert_eq!(read(&item, ""), ["AniList"]);
        assert!(server.requests().iter().all(|request| request.headers.get("User-Agent") == Some(USER_AGENT)));
    }
}
