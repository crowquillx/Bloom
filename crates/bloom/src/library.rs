//! What Home shows: titles, their artwork and the rows they sit in.

use crate::id::{Id, Named, Store};
use crate::ui::score::Score;
pub use crate::media::{Backdrop, Choice, Collection, Extra, Media, Target, Track, minutes};
use crate::live::pictures::Picture;
use crate::screens::discover::Paging;
use crate::ui::page::Reading;
use bloom_models::MediaItem;
use bloom_models::requests::{BrowseKind, RequestMediaType};
use jiff::civil::Date;
use rune::Pixels;
use std::cell::OnceCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Kind { #[default] Movie, Series }

#[derive(Clone, Default)]
pub struct Title {
    /// The server's own, or that of a backend for what no library has.
    pub id: Id<Title>,
    pub name: String, pub kind: Kind, pub years: String,
    pub rating: String, pub length: String, pub score: String,
    pub quality: Vec<String>, pub overview: String,
    /// Episode in progress or up next, and its name.
    pub episode: String,
    pub progress: f32, pub left: String, pub unwatched: u32, pub watched: bool,
    pub poster: Option<Art>, pub backdrop: Option<Art>,
    /// The episode's own picture; its series' backdrop otherwise.
    pub still: Option<Art>,
    pub logo: Option<Art>,
    /// Stars from 1 to 5, or 1 and -1 for like and dislike; 0 is none.
    pub own_rating: i8,
    pub favorite: bool, pub in_watchlist: bool,
    /// The viewer asked not to be shown it.
    pub not_interested: bool,
    /// Not in the library, but the server can be asked for it.
    pub offer: Option<Offer>,
    /// The series, when this stands for one of its episodes or seasons.
    pub series: Option<Id<Title>>,
    /// What the server said, for actions that send it back.
    pub item: Option<Rc<MediaItem>>,
}

/// What stands of a request: empty until someone asks.
#[derive(Clone, Debug, Default)]
pub struct Offer {
    pub status: String,
    /// What to ask for, by its TMDB ID. A saved library has none.
    pub ask: Option<(RequestMediaType, i64)>,
    /// The title's ID in the library, once it is there.
    pub owned: String,
    /// The request this card stands for, and whether it can be withdrawn.
    pub mine: Option<(String, bool)>,
}

/// A picture and its size, decoded the first time a view needs it.
#[derive(Clone)]
pub enum Art {
    Ready(Pixels, (f32, f32)),
    /// On a server.
    Remote(Rc<Picture>),
    File { path: PathBuf, max_w: u32, image: OnceCell<Option<(Pixels, (f32, f32))>> },
}

impl Art {
    pub fn file(dir: &Path, name: &str, max_w: u32) -> Option<Self> {
        (!name.is_empty()).then(|| Self::File { path: dir.join("img").join(name), max_w, image: OnceCell::new() })
    }

    pub fn get(&self) -> Option<(&Pixels, (f32, f32))> {
        match self {
            Self::Ready(pixels, size) => Some((pixels, *size)),
            Self::Remote(picture) => picture.get(),
            Self::File { path, max_w, image } => image.get_or_init(|| {
                let mut image = image::load_from_memory(&std::fs::read(path).ok()?).ok()?;
                if image.width() > *max_w { image = image.thumbnail(*max_w, u32::MAX); }
                let (w, h) = (image.width(), image.height());
                Some((Pixels::from_rgba(w, h, image.into_rgba8().into_raw()), (w as f32, h as f32)))
            }).as_ref().map(|(pixels, size)| (pixels, *size)),
        }
    }
}

/// A backdrop to be blurred behind a page, for which a small one will do.
pub fn behind(art: &Option<Art>) -> Option<&Pixels> {
    let found = match art.as_ref()? { Art::Remote(picture) => picture.small().get(), art => art.get() };
    found.map(|found| found.0)
}

pub fn pixels(art: &Option<Art>) -> Option<&Pixels> { art.as_ref()?.get().map(|found| found.0) }

/// One library, or every library of a kind.
#[derive(Clone)]
pub struct View { pub id: Id<View>, pub name: String, pub kind: Kind, pub total: usize, pub items: Vec<Id<Title>> }

#[derive(Clone, Default)]
pub struct Episode {
    pub id: Id<Episode>, pub number: u32, pub name: String, pub overview: String, pub length: String, pub date: String,
    pub watched: bool, pub progress: f32, pub still: Option<Art>,
    pub favorite: bool, pub score: String, pub media: Media,
    /// Each with the role in this episode.
    pub people: Vec<(Id<Person>, String)>,
    pub item: Option<Rc<MediaItem>>,
}
/// Season 0 holds the specials.
#[derive(Default)]
pub struct Season {
    pub id: Id<Season>, pub number: u32, pub name: String, pub episodes: Vec<Episode>,
    /// Its episodes share one choice of tracks.
    pub choice: Choice,
    /// How many of its episodes are unwatched, before they were read.
    pub left: usize,
    /// Its episodes are still on their way, or could not be read.
    pub reading: Option<Reading>,
}
#[derive(Default)]
pub struct Person {
    pub id: Id<Person>, pub name: String, pub photo: Option<Art>, pub biography: String,
    /// "Born 4 May 1970 in Oslo".
    pub life: String,
    /// Library titles they are in.
    pub titles: Vec<Id<Title>>,
}

/// One episode on the calendar.
pub struct Airing {
    pub id: String, pub title: Id<Title>, pub episode: String, pub number: String,
    /// On the viewer's clock; empty when only the day is known.
    pub time: String,
    /// "Finale", "Season premiere".
    pub badge: String, pub watched: bool,
}
pub struct Day { pub date: Date, pub airings: Vec<Airing> }

/// A genre, studio or network to browse.
#[derive(Clone, Default)]
pub struct Brand {
    pub id: Id<Brand>, pub name: String, pub logo: Option<Art>, pub colors: Option<[u32; 2]>, pub kind: Option<BrowseKind>,
    /// What its movies and its series are browsed by; `None` where it has none.
    pub movies: Option<String>, pub series: Option<String>,
}
/// A Discover shelf: titles to request, or brands to browse.
#[derive(Default)]
pub struct Discovery {
    pub id: Id<Discovery>, pub title: String, pub items: Vec<Id<Title>>, pub brands: Vec<Brand>,
    /// Which brands belong here.
    pub kind: Option<BrowseKind>,
    pub paging: Paging,
}

/// What a title's own page adds to its card.
#[derive(Default)]
pub struct Detail {
    /// The title's own answer was here, not only what a card of one of its episodes says.
    pub whole: bool,
    /// What the server goes on with: a season and its episode.
    pub up_next: Option<(Id<Season>, Id<Episode>)>,
    pub tagline: String, pub genres: Vec<String>, pub seasons: Vec<Season>,
    /// Set while there is no season because the list of them could not be read, or is asked for again.
    pub no_seasons: Option<Reading>,
    /// Each with the role in this title.
    pub people: Vec<(Id<Person>, String)>,
    pub similar: Vec<Id<Title>>,
    /// Shown in turn behind the page, after the title's own backdrop.
    pub backdrops: Vec<Backdrop>,
    /// What the server says others think, and what was asked elsewhere.
    pub scores: Vec<Score>, pub outside: Vec<Score>,
    /// "S2 E5 airs Thu, Jan 8".
    pub airs: String,
    /// A movie's files and chapters; a series has them on its episodes.
    pub media: Media, pub choice: Choice,
    pub extras: Vec<Extra>,
    pub collections: Vec<Id<Collection>>,
    /// Titles the library lacks, to ask for.
    pub requests: Vec<Id<Title>>,
}

impl Detail {
    /// The server's scores, then the ones of sources it does not know.
    pub fn all_scores(&self) -> impl Iterator<Item = &Score> { self.scores.iter().chain(self.outside.iter().filter(|other| !self.scores.iter().any(|score| score.is_from(other)))) }

    pub fn season(&self, id: Id<Season>) -> Option<&Season> { self.seasons.iter().find(|season| season.id == id) }
    pub fn season_mut(&mut self, id: Id<Season>) -> Option<&mut Season> { self.seasons.iter_mut().find(|season| season.id == id) }

    /// An episode and the season it is in. That is `season` where it has the episode, as a server may
    /// list a special in several; else another, as a server may name its seasons anew.
    pub fn episode(&self, season: Id<Season>, episode: Id<Episode>) -> Option<(&Season, &Episode)> {
        let (season, place) = self.place(season, episode)?;
        Some((&self.seasons[season], &self.seasons[season].episodes[place]))
    }

    pub fn episode_mut(&mut self, season: Id<Season>, episode: Id<Episode>) -> Option<&mut Episode> {
        let (season, place) = self.place(season, episode)?;
        Some(&mut self.seasons[season].episodes[place])
    }

    fn place(&self, season: Id<Season>, episode: Id<Episode>) -> Option<(usize, usize)> {
        let of = |other: bool| self.seasons.iter().enumerate().filter(move |(_, known)| (known.id != season) == other);
        of(false).chain(of(true)).find_map(|(at, known)| Some((at, known.episodes.iter().position(|known| known.id == episode)?)))
    }

    /// The season that has this episode.
    pub fn season_with(&self, episode: Id<Episode>) -> Option<&Season> { self.seasons.iter().find(|season| season.episodes.iter().any(|known| known.id == episode)) }

    /// The season and episode to watch next: where the server goes on, or after that if it was watched
    /// since, or the first unwatched one. Specials never come up by themselves.
    pub fn next(&self) -> Option<(&Season, &Episode)> {
        let known = self.up_next.and_then(|(_, id)| self.seasons.iter().enumerate().find_map(|(at, season)| Some((at, season.episodes.iter().position(|episode| episode.id == id)?))));
        let on = known.and_then(|(from, place)| self.seasons.iter().enumerate().skip(from).filter(|(at, season)| season.number > 0 || *at == from)
            .find_map(|(at, season)| Some((season, season.episodes.iter().skip(if at == from { place } else { 0 }).find(|episode| !episode.watched)?))));
        if on.is_some() { return on; }
        self.seasons.iter().filter(|season| season.number > 0).find_map(|season| Some((season, season.episodes.iter().find(|episode| !episode.watched)?)))
    }

    /// The season a page opens on: the one to continue, else the first real one.
    pub fn opening_season(&self) -> Option<&Season> {
        // Before a season's episodes are read, its count says whether there is something left.
        let named = || self.up_next.and_then(|(id, _)| self.season(id));
        let left = || self.seasons.iter().find(|season| season.number > 0 && season.episodes.is_empty() && season.left > 0);
        self.next().map(|next| next.0).or_else(named).or_else(left).or_else(|| self.seasons.iter().find(|season| season.number > 0)).or(self.seasons.first())
    }
}

pub struct Row { pub id: String, pub title: String, pub landscape: bool, pub items: Vec<Id<Title>> }

#[derive(Default)]
pub struct Library {
    pub titles: Store<Title>, pub people: Store<Person>, pub collections: Store<Collection>,
    pub details: HashMap<Id<Title>, Detail>,
    pub rows: Vec<Row>, pub views: Vec<View>, pub calendar: Vec<Day>, pub discover: Vec<Discovery>,
    /// Titles from all over the library, for Home to feature and Search to suggest.
    pub picks: Vec<Id<Title>>,
}

impl Named for Title { fn id(&self) -> Id<Self> { self.id } }
impl Named for Person { fn id(&self) -> Id<Self> { self.id } }
impl Named for Collection { fn id(&self) -> Id<Self> { self.id } }

impl Title {
    /// Stands for an episode or season; its page is its series'.
    pub fn is_part(&self) -> bool { self.series.is_some() }
}

impl Library {
    /// The series a card of one of its episodes or seasons belongs to, if it is known.
    pub fn series(&self, card: Id<Title>) -> Option<&Title> { self.titles.get(self.titles[card].series?) }

    pub fn view(&self, id: Id<View>) -> Option<&View> { self.views.iter().find(|view| view.id == id) }
}

/// What happens in the episode a series continues with.
pub fn next_overview(library: &Library, title: Id<Title>) -> Option<&str> { Some(library.details.get(&title)?.next()?.1.overview.as_str()).filter(|text| !text.is_empty()) }

pub fn today() -> Date { jiff::Zoned::now().date() }

/// Titles sort without their leading article.
pub fn sort_name(name: &str) -> String {
    let lower = name.to_lowercase();
    ["the ", "a ", "an "].iter().find_map(|article| lower.strip_prefix(article)).unwrap_or(&lower).to_owned()
}
