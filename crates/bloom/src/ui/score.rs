//! What a source of ratings thinks of a title, with the source's own mark.

use super::Ui;
use bloom_config::ratings::{Rating, source_key};
use rune::{El, Pixels, SurfaceFit, el, row};
use std::cell::RefCell;
use std::collections::HashMap;

#[derive(Clone, Debug, PartialEq)]
pub struct Score {
    /// Picks the mark and tells sources apart.
    key: String,
    pub name: String, pub shown: String,
    value: f64,
}

impl Score {
    pub fn new(name: &str, shown: String, value: f64) -> Self { Self { key: source_key(name), name: name.into(), shown, value } }

    /// `None` where the source has no rating yet.
    pub fn of(rating: &Rating) -> Option<Self> {
        let (key, value) = (rating.source_key(), rating.score.or(rating.value).unwrap_or_default());
        let shown = match &rating.display { Some(text) => text.clone(), None => shown(&key, rating.value.or(rating.score).unwrap_or_default())? };
        let name = match (key.as_str(), &rating.name) {
            ("imdb", _) => "IMDb".into(), ("tomatoes", _) => "Rotten Tomatoes".into(), ("audience", _) => "Audience".into(), ("metacritic", _) => "Metacritic".into(),
            ("metacriticuser", _) => "Metacritic users".into(), ("mal", _) => "MyAnimeList".into(), ("anilist", _) => "AniList".into(), (_, Some(name)) => name.clone(), _ => rating.source.clone(),
        };
        Some(Self { key, name, shown, value })
    }

    pub fn is_from(&self, other: &Self) -> bool { self.key == other.key }

    pub fn view(&self, u: &Ui) -> El {
        let m = &u.m;
        let chip = row().role("img").label(format!("{} {}", self.name, self.shown)).center().gap(m.space_xs * 1.5).px(m.space_s * 1.5).h((m.caption * 1.8).round()).radius(m.radius_s).fill(u.c.fill).border(1.0, u.c.border);
        let chip = match self.logo((m.caption * 1.15).round()) {
            Some(logo) => chip.child(logo),
            None => chip.child(u.caption(self.name.as_str()).color(u.c.text_2)),
        };
        chip.child(u.caption(self.shown.as_str()).color(u.c.text))
    }

    /// The source's mark at that height, where Bloom has one.
    pub fn logo(&self, tall: f32) -> Option<El> {
        let (name, file) = MARKS.iter().find(|mark| mark.0 == self.mark())?;
        let (pixels, (w, h)) = picture(name, file)?;
        Some(el().size((w * tall / h).round(), tall).pixels_fit(&pixels, SurfaceFit::Fill))
    }

    fn mark(&self) -> &str {
        match (self.key.as_str(), self.value) {
            // Without the number, the plain mark.
            ("tomatoes", value) if value > 0.0 && value < 60.0 => "tomatoes_rotten",
            ("tomatoes", value) if value >= 75.0 => "tomatoes_certified",
            ("audience", value) if value > 0.0 && value < 60.0 => "audience_rotten",
            ("metacriticuser", _) => "metacritic",
            (key, _) => key,
        }
    }
}

fn shown(key: &str, value: f64) -> Option<String> {
    if !value.is_finite() || value <= 0.0 { return None; }
    Some(match key { "tomatoes" | "audience" | "rogerebert" => format!("{value:.0}%"), _ if value.fract() == 0.0 => format!("{value:.0}"), _ => format!("{value:.1}") })
}

macro_rules! marks { ($($name:literal)*) => { &[$(($name, include_bytes!(concat!("../../assets/ratings/", $name, ".png")))),*] } }
const MARKS: &[(&str, &[u8])] = marks!["anilist" "audience" "audience_rotten" "douban" "imdb" "kinopoisk" "letterboxd" "mal" "metacritic" "rogerebert" "tmdb" "tomatoes" "tomatoes_certified" "tomatoes_rotten" "trakt"];

type Mark = Option<(Pixels, (f32, f32))>;
thread_local! { static PICTURES: RefCell<HashMap<&'static str, Mark>> = RefCell::default(); }

fn picture(name: &'static str, file: &[u8]) -> Mark {
    PICTURES.with_borrow_mut(|all| all.entry(name).or_insert_with(|| {
        let image = image::load_from_memory(file).ok()?.into_rgba8();
        let size = (image.width() as f32, image.height() as f32);
        Some((Pixels::from_rgba(image.width(), image.height(), image.into_raw()), size))
    }).clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rating(source: &str, score: Option<f64>, value: Option<f64>) -> Rating { Rating { source: source.into(), score, value, ..Rating::default() } }

    #[test]
    fn each_source_has_its_own_scale_and_mark() {
        let of = |rating: Rating| Score::of(&rating).map(|score| (score.name.clone(), score.shown.clone(), score.mark().to_owned()));
        let is = |name: &str, shown: &str, mark: &str| Some((name.to_owned(), shown.to_owned(), mark.to_owned()));
        assert_eq!(of(rating("imdb", Some(82.0), Some(8.2))), is("IMDb", "8.2", "imdb"));
        assert_eq!(of(rating("tomatoes", Some(91.0), None)), is("Rotten Tomatoes", "91%", "tomatoes_certified"));
        assert_eq!(of(rating("popcorn", None, Some(41.0))), is("Audience", "41%", "audience_rotten"));
        assert_eq!(of(rating("letterboxd", Some(0.0), None)), None);
        let own = Rating { display: Some("0%".into()), name: Some("Critics' pick".into()), ..rating("critics", Some(0.0), None) };
        assert_eq!(of(own), is("Critics' pick", "0%", "critics"));
        assert!(MARKS.iter().all(|(name, file)| picture(name, file).is_some()));
    }
}
