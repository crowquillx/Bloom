//! Ratings from outside the media server: what to ask MDBList, Wikidata and AniList, how to read
//! their answers, and how the results join the server's own. No I/O; the services layer sends.

use crate::json::{at, text};
use bloom_models::ServerRating;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::time::Duration;

/// Ratings are decoration, so a stalled request is given up early.
pub const TIMEOUT: Duration = Duration::from_secs(15);

/// Wikidata asks for one.
pub const USER_AGENT: &str = concat!("Bloom/", env!("CARGO_PKG_VERSION"));

pub const ANILIST_URL: &str = "https://graphql.anilist.co";

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Rating {
    pub source: String,
    /// The server's name for the source, such as `IMDb`.
    pub name: Option<String>,
    /// The number in the source's own scale, such as 8.2 out of 10.
    pub value: Option<f64>,
    /// The number out of 100.
    pub score: Option<f64>,
    /// The server's own text for it.
    pub display: Option<String>,
    pub votes: Option<i64>,
    pub url: Option<String>,
    pub from_server: bool,
}

impl Rating {
    /// What ratings are deduplicated by, and logos are picked by.
    pub fn source_key(&self) -> String { source_key(&self.source) }

    fn comparable(&self) -> i64 { self.score.or(self.value).unwrap_or_default().round() as i64 }

    fn from_json(value: &Value) -> Self {
        let number = |key| at(value, &[key]).as_f64();
        let string = |key| at(value, &[key]).as_str().filter(|text| !text.is_empty()).map(str::to_owned);
        Self {
            source: text(at(value, &["source"])).to_owned(),
            name: None,
            value: number("value"),
            score: number("score"),
            display: string("display"),
            votes: at(value, &["votes"]).as_i64(),
            url: string("url"),
            from_server: false,
        }
    }
}

impl From<&ServerRating> for Rating {
    fn from(rating: &ServerRating) -> Self {
        let sent = |text: &String| Some(text.clone()).filter(|text| !text.is_empty());
        Self {
            source: rating.source.clone(),
            name: sent(&rating.name),
            score: Some(rating.score),
            display: sent(&rating.display),
            from_server: true,
            ..Self::default()
        }
    }
}

/// One key for every spelling the servers, MDBList and AniList use. An unknown source keeps its
/// own name, lowercased.
pub fn source_key(source: &str) -> String {
    // Ordered: the first spelling found decides.
    const ALIASES: [(&str, &str); 14] = [
        ("tomatoesaudience", "audience"), ("popcorn", "audience"), ("tomatoes", "tomatoes"), ("imdb", "imdb"),
        ("metacriticuser", "metacriticuser"), ("metacritic", "metacritic"), ("tmdb", "tmdb"), ("trakt", "trakt"),
        ("letterboxd", "letterboxd"), ("myanimelist", "mal"), ("anilist", "anilist"), ("rogerebert", "rogerebert"),
        ("kinopoisk", "kinopoisk"), ("douban", "douban"),
    ];
    let name = source.trim().to_lowercase().replace([' ', '_', '-'], "");
    ALIASES.iter().find(|(spelling, _)| name.contains(spelling)).map_or(name, |(_, key)| (*key).to_owned())
}

/// Adds AniList's rating to MDBList's, or replaces MDBList's copy of it when it is higher.
pub fn with_anilist(mut ratings: Vec<Rating>, anilist: Option<Rating>) -> Vec<Rating> {
    let Some(anilist) = anilist else { return ratings };
    match ratings.iter_mut().find(|rating| rating.source.eq_ignore_ascii_case("anilist")) {
        Some(known) => if anilist.comparable() > known.comparable() { *known = anilist; },
        None => ratings.push(anilist),
    }
    ratings
}

/// The server's ratings first, in its order, then the others for sources it does not show.
pub fn with_server(server: &[ServerRating], external: Vec<Rating>) -> Vec<Rating> {
    let shown: HashSet<String> = server.iter().map(|rating| source_key(&rating.source)).collect();
    let external = external.into_iter().filter(|rating| !shown.contains(&rating.source_key()));
    server.iter().map(Rating::from).chain(external).collect()
}

/// The MDBList address for a title. TMDB wins over IMDb; `kind` is `movie` or `show`. It holds
/// the API key, so never log it.
pub fn mdblist_url(api_key: &str, imdb_id: &str, tmdb_id: &str, kind: &str) -> Option<String> {
    if api_key.is_empty() { return None; }
    let path = match (tmdb_id, imdb_id) {
        ("", "") => return None,
        ("", imdb) => format!("imdb/{}", encode(imdb)),
        (tmdb, _) => format!("tmdb/{}/{}", encode(kind), encode(tmdb)),
    };
    Some(format!("https://api.mdblist.com/{path}?apikey={}", encode(api_key)))
}

pub fn parse_mdblist(answer: &Value) -> Vec<Rating> {
    at(answer, &["ratings"]).as_array().into_iter().flatten().map(Rating::from_json).collect()
}

/// Asks Wikidata for the AniList id behind an IMDb id.
pub fn wikidata_url(imdb_id: &str) -> Option<String> {
    // The id goes inside a quoted SPARQL string.
    if imdb_id.is_empty() || !imdb_id.chars().all(|c| c.is_ascii_alphanumeric()) { return None; }
    let query = format!("SELECT ?anilistId WHERE {{ ?item wdt:P345 \"{imdb_id}\" . ?item wdt:P8729 ?anilistId . }} LIMIT 1");
    Some(format!("https://query.wikidata.org/sparql?query={}&format=json", encode(&query)))
}

pub fn parse_wikidata(answer: &Value) -> Option<i64> {
    let first = at(answer, &["results", "bindings"]).get(0)?;
    text(at(first, &["anilistId", "value"])).parse().ok()
}

/// The JSON body to post to [`ANILIST_URL`].
pub fn anilist_query(id: i64) -> Value {
    json!({
        "query": "query($id:Int){ Media(id:$id,type:ANIME){ id averageScore meanScore siteUrl } }",
        "variables": { "id": id },
    })
}

pub fn parse_anilist(answer: &Value) -> Option<Rating> {
    let media = at(answer, &["data", "Media"]);
    let score = ["averageScore", "meanScore"].iter().filter_map(|key| at(media, &[key]).as_f64()).find(|score| *score > 0.0)?;
    let url = at(media, &["siteUrl"]).as_str().map(str::to_owned);
    Some(Rating { source: "AniList".into(), value: Some(score), score: Some(score), url, ..Rating::default() })
}

fn encode(text: &str) -> String {
    let mut out = String::new();
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) { out.push(byte as char); } else { out += &format!("%{byte:02X}"); }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn external(source: &str, value: f64) -> Rating { Rating { source: source.into(), value: Some(value), ..Rating::default() } }
    fn server(source: &str, score: f64, display: &str) -> ServerRating {
        ServerRating { source: source.into(), score, display: display.into(), ..ServerRating::default() }
    }

    #[test]
    fn server_ratings_lead_external_ratings() {
        let mdblist = parse_mdblist(&json!({"ratings": [
            {"source": "imdb", "value": 8.2}, {"source": "tomatoes", "value": 80}, {"source": "metacritic", "value": 76},
        ]}));
        let merged = with_server(&[server("rottenTomatoesCritic", 83.0, "83%"), server("imdb", 83.0, "8.3")], mdblist.clone());
        assert_eq!(merged.len(), 3);
        assert_eq!(merged[0].source, "rottenTomatoesCritic");
        assert_eq!(merged[1].display.as_deref(), Some("8.3"));
        assert_eq!(merged[2].source, "metacritic");
        assert!(merged[0].from_server && !merged[2].from_server);
        assert_eq!((merged[0].source_key(), merged[2].source_key()), ("tomatoes".into(), "metacritic".into()));
        let external_only = with_server(&[], mdblist);
        assert_eq!((external_only.len(), external_only[1].source_key()), (3, "tomatoes".into()));

        // A server already showing MyAnimeList hides MDBList's copy.
        assert_eq!(with_server(&[server("mal", 81.0, "8.1")], vec![external("myanimelist", 8.0)]).len(), 1);
    }

    #[test]
    fn one_alias_table_for_every_spelling_of_a_source() {
        for (source, key) in [
            ("rottenTomatoesAudience", "audience"), ("popcorn", "audience"), ("Rotten Tomatoes", "tomatoes"),
            ("myanimelist", "mal"), ("MAL", "mal"), ("metacriticuser", "metacriticuser"), ("metacritic", "metacritic"),
            ("AniList", "anilist"), ("plugin_score", "pluginscore"),
        ] { assert_eq!(source_key(source), key); }
    }

    #[test]
    fn the_higher_anilist_rating_wins() {
        let anilist = |score| Some(external("AniList", score));
        assert_eq!(with_anilist(vec![external("anilist", 70.0)], anilist(75.0))[0].value, Some(75.0));
        assert_eq!(with_anilist(vec![external("anilist", 80.0)], anilist(75.0))[0].value, Some(80.0));
        assert_eq!(with_anilist(vec![external("imdb", 8.0)], anilist(75.0)).len(), 2);
        assert_eq!(with_anilist(vec![external("imdb", 8.0)], None).len(), 1);
    }

    #[test]
    fn requests_and_answers() {
        assert_eq!(mdblist_url("k y", "tt1", "42", "movie").unwrap(), "https://api.mdblist.com/tmdb/movie/42?apikey=k%20y");
        assert_eq!(mdblist_url("k", "tt1", "", "show").unwrap(), "https://api.mdblist.com/imdb/tt1?apikey=k");
        assert!(mdblist_url("", "tt1", "42", "movie").is_none() && mdblist_url("k", "", "", "movie").is_none());
        assert!(wikidata_url("tt0245429").unwrap().contains("wdt%3AP345%20%22tt0245429%22"));
        assert!(wikidata_url("").is_none() && wikidata_url("a\" . }").is_none());
        assert_eq!(parse_wikidata(&json!({"results": {"bindings": [{"anilistId": {"value": "199"}}]}})), Some(199));
        assert_eq!(parse_wikidata(&json!({"results": {"bindings": []}})), None);
        let media = |average: i64, mean: i64| json!({"data": {"Media": {"averageScore": average, "meanScore": mean, "siteUrl": "https://anilist.co/1"}}});
        assert_eq!(parse_anilist(&media(86, 80)).unwrap().score, Some(86.0));
        assert_eq!(parse_anilist(&media(0, 80)).unwrap().score, Some(80.0));
        assert_eq!(parse_anilist(&media(0, 0)), None);
    }
}
