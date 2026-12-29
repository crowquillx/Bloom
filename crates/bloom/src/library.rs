//! What Home shows: titles, their artwork and the rows they sit in.
//!
//! `--test-mode` uses an invented library. `BLOOM_LIBRARY_DIR` renders a snapshot saved from a real
//! server, to check screens against real artwork.

use crate::ui::score::Score;
use crate::art::{Scene, paint};
pub use crate::media::{Backdrop, Choice, Collection, Extra, Media, Target, Track, minutes};
use crate::live::pictures::Picture;
use crate::screens::discover::Paging;
use crate::ui::page::Reading;
use bloom_models::MediaItem;
use bloom_models::requests::{BrowseKind, RequestMediaType};
use jiff::civil::Date;
use rune::Pixels;
use serde::Deserialize;
use std::cell::OnceCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Kind { #[default] Movie, Series }

#[derive(Clone, Default)]
pub struct Title {
    pub id: String, pub name: String, pub kind: Kind, pub years: String,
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
    /// The server it is on. Empty in a saved library.
    pub connection: String,
    /// The series, when this stands for one of its episodes or seasons.
    pub series: String,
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
    fn file(dir: &Path, name: &str, max_w: u32) -> Option<Self> {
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
pub struct View { pub id: String, pub connection: String, pub name: String, pub kind: Kind, pub total: usize, pub items: Vec<usize> }

#[derive(Clone, Default)]
pub struct Episode {
    pub id: String, pub number: u32, pub name: String, pub overview: String, pub length: String, pub date: String,
    pub watched: bool, pub progress: f32, pub still: Option<Art>,
    pub favorite: bool, pub score: String, pub media: Media,
    /// Into [`Library::people`], with the role in this episode.
    pub people: Vec<(usize, String)>,
    pub item: Option<Rc<MediaItem>>,
}
/// Season 0 holds the specials.
#[derive(Default)]
pub struct Season { pub id: String, pub number: u32, pub name: String, pub episodes: Vec<Episode>, /// Its episodes share one choice of tracks.
    pub choice: Choice,
    /// How many of its episodes are unwatched, before they were read.
    pub left: usize,
    /// Its episodes are still on their way, or could not be read.
    pub reading: Option<Reading> }
#[derive(Default)]
pub struct Person {
    pub id: String, pub connection: String, pub name: String, pub photo: Option<Art>, pub biography: String,
    /// "Born 4 May 1970 in Oslo".
    pub life: String,
    /// Library titles they are in.
    pub titles: Vec<usize>,
}

/// One episode on the calendar.
pub struct Airing {
    pub id: String, pub title: usize, pub episode: String, pub number: String,
    /// On the viewer's clock; empty when only the day is known.
    pub time: String,
    /// "Finale", "Season premiere".
    pub badge: String, pub watched: bool,
}
pub struct Day { pub date: Date, pub airings: Vec<Airing> }

/// A genre, studio or network to browse.
#[derive(Clone, Default)]
pub struct Brand {
    pub id: String, pub name: String, pub logo: Option<Art>, pub colors: Option<[u32; 2]>, pub kind: Option<BrowseKind>,
    /// What its movies and its series are browsed by; `None` where it has none.
    pub movies: Option<String>, pub series: Option<String>,
}
/// A Discover shelf: titles to request, or brands to browse.
#[derive(Default)]
pub struct Discovery {
    pub id: String, pub title: String, pub items: Vec<usize>, pub brands: Vec<Brand>,
    /// Which brands belong here.
    pub kind: Option<BrowseKind>,
    pub paging: Paging,
}

/// What a title's own page adds to its card.
#[derive(Default)]
pub struct Detail { /// The title's own answer was here, not only what a card of one of its episodes says.
    pub whole: bool, /// What the server goes on with: a season and its episode.
    pub up_next: Option<(String, String)>, pub tagline: String, pub genres: Vec<String>, pub seasons: Vec<Season>, /// Set while there is no season because the list of them could not be read, or is asked for again.
    pub no_seasons: Option<Reading>, /// Into [`Library::people`], with the role in this title.
    pub people: Vec<(usize, String)>, pub similar: Vec<usize>,
    /// Shown in turn behind the page, after the title's own backdrop.
    pub backdrops: Vec<Backdrop>,
    /// What the server says others think, and what was asked elsewhere.
    pub scores: Vec<Score>, pub outside: Vec<Score>,
    /// "S2 E5 airs Thu, Jan 8".
    pub airs: String,
    /// A movie's files and chapters; a series has them on its episodes.
    pub media: Media, pub choice: Choice,
    pub extras: Vec<Extra>,
    /// Into [`Library::collections`].
    pub collections: Vec<usize>,
    /// Titles the library lacks, to ask for.
    pub requests: Vec<usize> }

impl Detail {
    /// The server's scores, then the ones of sources it does not know.
    pub fn all_scores(&self) -> impl Iterator<Item = &Score> { self.scores.iter().chain(self.outside.iter().filter(|other| !self.scores.iter().any(|score| score.is_from(other)))) }

    /// The season and episode to watch next: where the server goes on, or after that if it was watched
    /// since, or the first unwatched one. Specials never come up by themselves.
    pub fn next(&self) -> Option<(usize, &Episode)> {
        let known = self.up_next.as_ref().and_then(|(_, id)| self.seasons.iter().enumerate().find_map(|(at, season)| Some((at, season.episodes.iter().position(|episode| episode.id == *id)?))));
        let on = known.and_then(|(from, place)| self.seasons.iter().enumerate().skip(from).filter(|(at, season)| season.number > 0 || *at == from)
            .find_map(|(at, season)| Some((at, season.episodes.iter().skip(if at == from { place } else { 0 }).find(|episode| !episode.watched)?))));
        if on.is_some() { return on; }
        self.seasons.iter().enumerate().filter(|(_, season)| season.number > 0)
            .find_map(|(at, season)| Some((at, season.episodes.iter().find(|episode| !episode.watched)?)))
    }

    /// The season a page opens on: the one to continue, else the first real one.
    pub fn opening_season(&self) -> usize {
        // Before a season's episodes are read, its count says whether there is something left.
        let named = || self.up_next.as_ref().and_then(|(id, _)| self.seasons.iter().position(|season| season.id == *id));
        let left = || self.seasons.iter().position(|season| season.number > 0 && season.episodes.is_empty() && season.left > 0);
        self.next().map(|next| next.0).or_else(named).or_else(left).or_else(|| self.seasons.iter().position(|season| season.number > 0)).unwrap_or(0)
    }
}

pub struct Row { pub id: String, pub title: String, pub landscape: bool, pub items: Vec<usize> }

#[derive(Default)]
pub struct Library { pub(crate) known: HashMap<String, usize>, pub titles: Vec<Title>, pub rows: Vec<Row>, pub views: Vec<View>, pub details: HashMap<usize, Detail>,
    pub people: Vec<Person>, pub calendar: Vec<Day>, pub discover: Vec<Discovery>, pub collections: Vec<Collection>,
    /// Titles from all over the library, for Home to feature and Search to suggest.
    pub picks: Vec<usize> }

impl Title {
    /// Stands for an episode or season; its page is its series'.
    pub fn is_part(&self) -> bool { !self.series.is_empty() }
}

impl Library {
    /// The series a card of one of its episodes or seasons belongs to, if it is known.
    pub fn series(&self, card: usize) -> Option<&Title> { let t = &self.titles[card]; self.known.get(&format!("{}\n{}", t.connection, t.series)).map(|&at| &self.titles[at]) }

    pub fn load() -> Self {
        match std::env::var_os("BLOOM_LIBRARY_DIR") {
            Some(dir) => Self::snapshot(Path::new(&dir)).unwrap_or_else(|error| {
                eprintln!("BLOOM_LIBRARY_DIR: {error}");
                Self::demo()
            }),
            None => Self::demo(),
        }
    }

    pub fn demo() -> Self {
        let mut titles = demo_titles();
        let pick = |keep: &dyn Fn(&Title) -> bool| (0..titles.len()).filter(|&i| keep(&titles[i])).collect::<Vec<_>>();
        let row = |id: &str, title: &str, landscape, items| Row { id: id.into(), title: title.into(), landscape, items };
        let rows = vec![
            row("continue", "Continue Watching", true, pick(&|t| t.progress > 0.0 || t.unwatched > 0)),
            row("movies", "Recently Added Movies", false, pick(&|t| t.kind == Kind::Movie)),
            row("series", "Recently Added Series", false, pick(&|t| t.kind == Kind::Series)),
            row("tonight", "Watch Tonight", false, (0..titles.len()).rev().collect()),
        ];
        let view = |name: &str, kind| {
            let mut items = pick(&|t| t.kind == kind);
            items.sort_by_key(|&i| sort_name(&titles[i].name));
            View { id: name.to_lowercase(), connection: String::new(), name: name.into(), kind, total: items.len(), items }
        };
        let views = vec![view("Movies", Kind::Movie), view("Shows", Kind::Series)];
        let details: HashMap<_, _> = (0..titles.len()).map(|i| (i, demo_detail(&titles, i))).collect();
        let people = DEMO_PEOPLE.iter().enumerate().map(|(at, (name, _))| Person {
            id: format!("person-{at}"), name: (*name).into(), life: "Born 4 May 1970 in Bergen, Norway".into(), titles: (0..titles.len()).collect(), photo: None, connection: String::new(),
            biography: "Began in a travelling theatre company and came to the screen late, first behind the camera and then in front of it. ".repeat(4),
        }).collect();
        let series = pick(&|t| t.kind == Kind::Series);
        let calendar = [0_i64, 1, 3, 8].iter().enumerate().map(|(day, &after)| Day {
            date: today().saturating_add(jiff::Span::new().days(after)),
            airings: series.iter().skip(day % 2).enumerate().map(|(i, &title)| Airing {
                id: format!("airing-{day}-{i}"), title, episode: "Low Water".into(), number: format!("S2 E{}", day + i + 1), watched: false,
                time: if i == 0 { "21:00".into() } else { String::new() }, badge: if day == 2 { "Finale".into() } else { String::new() },
            }).collect(),
        }).collect();
        let offers: Vec<usize> = ["The Glass Tide", "Night Ferry", "Orchard Street", "Small Hours", "The Cartographers", "Winterlight", "Halfway Home", "Paper Moonrise"].iter().enumerate().map(|(i, name)| {
            let scene = Scene { sky: [0x102033 + 0x0a0412 * i as u32, 0x8a6a7a], sun: 0xffe0b0, ridge: 0x120c1c, seed: 300 + i as u32 };
            titles.push(Title {
                id: format!("request:{}:{i}", if i % 2 == 0 { "movie" } else { "tv" }), name: (*name).into(), kind: if i % 2 == 0 { Kind::Movie } else { Kind::Series }, years: "2026".into(),
                overview: "Everyone in town remembers the storm differently.".into(), offer: Some(Offer { status: if i == 2 { "Pending".into() } else { String::new() }, ..Offer::default() }),
                poster: Some(Art::Ready(paint(scene, 200, 300), (200.0, 300.0))), backdrop: Some(Art::Ready(paint(scene, 640, 360), (640.0, 360.0))), ..Title::default()
            });
            titles.len() - 1
        }).collect();
        let shelf = |id: &str, title: &str, items| Discovery { id: id.into(), title: title.into(), items, ..Discovery::default() };
        let brands = [("Drama", [0x7c3aed, 0x312e81]), ("Mystery", [0x0f766e, 0x134e4a]), ("Comedy", [0xd97706, 0x78350f])];
        let discover = vec![
            shelf("trending", "Trending", offers.clone()), shelf("upcoming", "Upcoming movies", offers.iter().copied().step_by(2).collect()),
            Discovery { id: "genres".into(), title: "Genres".into(), brands: brands.iter().map(|(name, colors)| Brand { id: name.to_lowercase(), name: (*name).into(), colors: Some(*colors), movies: Some(name.to_lowercase()), series: Some(name.to_lowercase()), ..Brand::default() }).collect(), ..Discovery::default() },
        ];
        let mut library = Self { titles, rows, views, details, people, calendar, discover, collections: Vec::new(), known: HashMap::new(), picks: Vec::new() };
        crate::media::demo(&mut library, &offers);
        library
    }

    fn snapshot(dir: &Path) -> Result<Self, Box<dyn std::error::Error>> {
        #[derive(Deserialize)]
        struct File { titles: Vec<Saved>, rows: Vec<SavedRow>, views: Vec<SavedView>, details: Vec<SavedDetail>, #[serde(default)] calendar: Vec<SavedDay>, #[serde(default)] discover: Vec<SavedShelf> }
        #[derive(Deserialize)]
        struct SavedDay { date: Date, items: Vec<SavedAiring> }
        #[derive(Deserialize)]
        struct SavedAiring { id: String, series_id: String, name: String, episode: String, season: Option<u32>, number: Option<u32>, time: String, badges: Vec<String>, watched: bool, poster: String }
        #[derive(Deserialize)]
        struct SavedShelf { id: String, title: String, items: Vec<SavedOffer>, #[serde(default)] brands: Vec<SavedBrand> }
        #[derive(Deserialize)]
        struct SavedOffer { id: String, name: String, movie: bool, year: String, overview: String, poster: String, backdrop: String, status: String, available: String }
        #[derive(Deserialize)]
        struct SavedBrand { id: String, name: String, logo: String, colors: Vec<String> }
        #[derive(Deserialize)]
        struct SavedRow { id: String, title: String, landscape: bool, items: Vec<usize> }
        #[derive(Deserialize)]
        struct SavedView { name: String, kind: String, total: usize, items: Vec<usize> }
        #[derive(Deserialize)]
        struct SavedDetail { title: usize, tagline: String, genres: Vec<String>, seasons: Vec<SavedSeason>, people: Vec<SavedPerson>, similar: Vec<usize> }
        #[derive(Deserialize)]
        struct SavedSeason { number: u32, name: String, episodes: Vec<SavedEpisode> }
        #[derive(Deserialize)]
        struct SavedEpisode { id: String, number: u32, name: String, overview: String, length: String, date: String, watched: bool, still: String }
        #[derive(Deserialize)]
        struct SavedPerson { name: String, role: String, photo: String }
        #[derive(Deserialize)]
        struct Saved {
            id: String, name: String, movie: bool, years: String, rating: String, length: String, score: String, quality: Vec<String>,
            overview: String, episode: String, progress: f32, left: String, watched: bool, poster: String, backdrop: String, still: String, logo: String,
        }
        let file: File = serde_json::from_slice(&std::fs::read(dir.join("library.json"))?)?;
        let art = |name: &str, max_w| Art::file(dir, name, max_w);
        let season = |s: SavedSeason| Season {
            number: s.number, name: s.name,
            episodes: s.episodes.into_iter().map(|e| Episode { still: art(&e.still, 780), id: e.id, number: e.number, name: e.name, overview: e.overview,
                length: e.length, date: e.date, watched: e.watched, ..Episode::default() }).collect(), ..Season::default()
        };
        let mut library = Self {
            titles: file.titles.into_iter().map(|t| Title {
                poster: art(&t.poster, 600), backdrop: art(&t.backdrop, 1920), still: art(&t.still, 960), logo: art(&t.logo, 800),
                id: t.id, name: t.name, kind: if t.movie { Kind::Movie } else { Kind::Series }, years: t.years, rating: t.rating, length: t.length,
                score: t.score, quality: t.quality, overview: t.overview, episode: t.episode, progress: t.progress, left: t.left, unwatched: 0, watched: t.watched, ..Title::default()
            }).collect(),
            rows: file.rows.into_iter().map(|r| Row { id: r.id, title: r.title, landscape: r.landscape, items: r.items }).collect(),
            views: file.views.into_iter().map(|v| View { id: v.name.to_lowercase(), connection: String::new(), name: v.name, kind: if v.kind == "movies" { Kind::Movie } else { Kind::Series }, total: v.total, items: v.items }).collect(),
            details: HashMap::new(), people: Vec::new(), calendar: Vec::new(), discover: Vec::new(), collections: Vec::new(), known: HashMap::new(), picks: Vec::new(),
        };
        for d in file.details {
            let people = d.people.into_iter().map(|p| {
                let at = library.people.iter().position(|known| known.name == p.name).unwrap_or_else(|| {
                    library.people.push(Person { id: p.name.clone(), photo: art(&p.photo, 400), name: p.name, ..Person::default() });
                    library.people.len() - 1
                });
                if !library.people[at].titles.contains(&d.title) { library.people[at].titles.push(d.title); }
                (at, p.role)
            }).collect();
            library.details.insert(d.title, Detail { tagline: d.tagline, genres: d.genres, similar: d.similar, seasons: d.seasons.into_iter().map(season).collect(), people, ..Detail::default() });
        }
        for day in file.calendar {
            let airings = day.items.into_iter().map(|a| Airing {
                title: library.intern(Title { id: a.series_id, name: a.name, kind: Kind::Series, poster: art(&a.poster, 600), ..Title::default() }),
                number: match (a.season, a.number) { (Some(season), Some(number)) => format!("S{season} E{number}"), (Some(season), None) => format!("Season {season}"), _ => String::new() },
                badge: a.badges.first().map(|badge| match badge.as_str() { "series_premiere" => "Series premiere", "season_premiere" => "Season premiere", "finale" => "Finale", _ => "" }.into()).unwrap_or_default(),
                id: a.id, episode: a.episode, time: a.time, watched: a.watched,
            }).collect();
            library.calendar.push(Day { date: day.date, airings });
        }
        for shelf in file.discover {
            let items = shelf.items.into_iter().map(|o| library.intern(Title {
                offer: Some(Offer { status: if o.available == "available" { "Available".into() } else { o.status }, ..Offer::default() }),
                kind: if o.movie { Kind::Movie } else { Kind::Series }, id: o.id, name: o.name, years: o.year, overview: o.overview,
                poster: art(&o.poster, 500), backdrop: art(&o.backdrop, 1280), ..Title::default()
            })).collect();
            let brands = shelf.brands.into_iter().map(|b| Brand {
                colors: match b.colors.as_slice() { [from, to] => hex(from).zip(hex(to)).map(|(from, to)| [from, to]), _ => None }, logo: art(&b.logo, 500), movies: (shelf.id != "networks").then(|| b.id.clone()), series: (shelf.id != "studios").then(|| b.id.clone()), id: b.id, name: b.name, kind: None,
            }).collect();
            library.discover.push(Discovery { id: shelf.id, title: shelf.title, items, brands, ..Discovery::default() });
        }
        Ok(library)
    }

    /// Where a title is kept, once however many shelves it is on.
    pub fn intern(&mut self, title: Title) -> usize {
        if let Some(at) = self.titles.iter().position(|known| known.id == title.id) { return at; }
        self.titles.push(title);
        self.titles.len() - 1
    }
}

/// What happens in the episode a series continues with.
pub fn next_overview(library: &Library, title: usize) -> Option<&str> { Some(library.details.get(&title)?.next()?.1.overview.as_str()).filter(|text| !text.is_empty()) }

pub fn today() -> Date { jiff::Zoned::now().date() }

fn hex(color: &str) -> Option<u32> { u32::from_str_radix(color.strip_prefix('#')?, 16).ok() }

/// Titles sort without their leading article.
pub fn sort_name(name: &str) -> String {
    let lower = name.to_lowercase();
    ["the ", "a ", "an "].iter().find_map(|article| lower.strip_prefix(article)).unwrap_or(&lower).to_owned()
}

const DEMO_PEOPLE: [(&str, &str); 7] = [("Ines Varga", "Marit"), ("Tomas Reyes", "The Surveyor"), ("Ada Lindqvist", "Dr. Holm"), ("Joon Park", "Wells"), ("Priya Nair", "Oona"), ("Marcus Bell", "Captain Ferris"), ("Lena Fischer", "Director")];

fn demo_detail(titles: &[Title], at: usize) -> Detail {
    let title = &titles[at];
    let names = ["First Light", "What the Tide Keeps", "Rain Check", "The Long Way", "Kindling", "Dead Air", "Number Eleven", "Home Again"];
    let scene = |seed: usize| Scene { sky: [0x1b2440 + 0x050309 * seed as u32, 0xc07a5a], sun: 0xffd9a0, ridge: 0x1a0f24, seed: seed as u32 };
    let seasons = if title.kind == Kind::Movie { 0 } else { 2 + at % 2 };
    Detail {
        tagline: "Every map is a promise.".into(), genres: vec!["Drama".into(), "Mystery".into()],
        seasons: (1..=seasons).map(|season| Season { number: season as u32, name: format!("Season {season}"), episodes: names.iter().enumerate().map(|(i, name)| Episode {
            id: format!("{}-{season}-{i}", title.id), number: i as u32 + 1, name: (*name).into(), length: "52m".into(), date: format!("2024-0{season}-1{i}"),
            overview: "The caravan stops for water and finds a door in the sand, already open.".into(),
            watched: season == 1 && i < 3, progress: if season == 1 && i == 3 { 0.4 } else { 0.0 }, still: Some(Art::Ready(paint(scene(season * 10 + i), 320, 180), (320.0, 180.0))), ..Episode::default()
        }).collect(), ..Season::default() }).collect(),
        people: DEMO_PEOPLE.iter().enumerate().map(|(at, (_, role))| (at, (*role).to_owned())).collect(),
        similar: (1..7).map(|step| (at + step) % titles.len()).collect(), ..Detail::default()
    }
}

fn demo_titles() -> Vec<Title> {
    use Kind::{Movie, Series};
    let scene = |a, b, sun, ridge, seed| Scene { sky: [a, b], sun, ridge, seed };
    type Row = (&'static str, &'static str, Kind, &'static str, &'static str, &'static str, &'static str, &'static [&'static str],
        &'static str, &'static str, f32, &'static str, u32, bool, Scene);
    let rows: Vec<Row> = vec![
        ("salt", "The Salt Road", Series, "2024 – Present", "TV-MA", "52m", "8.7", &["4K", "Dolby Vision", "Atmos"],
            "A disgraced cartographer leads the last caravan across a drying sea, where every map she once drew has become a lie and the wells are kept by people who remember her name.",
            "S2 E5 · The Ninth Well", 0.62, "19 min left", 4, false, scene(0x1b1440, 0xe58a5a, 0xffd9a0, 0x1a0f24, 11)),
        ("aurora", "Aurora Station", Movie, "2025", "PG-13", "2h 08m", "7.9", &["4K", "HDR10"],
            "When the polar night does not end, the crew of a listening post begins to hear tomorrow's transmissions.",
            "", 0.34, "1h 24m left", 0, false, scene(0x03122b, 0x2fa39a, 0xb8ffe2, 0x04101c, 23)),
        ("paper", "Paper Lanterns", Series, "2021 – 2024", "TV-14", "44m", "8.2", &["HD", "5.1"],
            "Three generations run a night market that only appears when someone in the city is grieving.",
            "S3 E1 · Rain Check", 0.0, "", 10, false, scene(0x2a0f2e, 0xc9485b, 0xffc27a, 0x1c0a1c, 37)),
        ("quiet", "A Quiet Orbit", Movie, "2023", "PG", "1h 51m", "8.4", &["4K", "Dolby Vision"],
            "A retired pilot and a boy who has stopped speaking repair a satellite that nobody else believes is there.",
            "", 0.0, "", 0, true, scene(0x070b24, 0x4b5fb8, 0xf4f0ff, 0x080a18, 41)),
        ("harrow", "Harrow Lane", Series, "2022 – Present", "TV-MA", "58m", "8.9", &["4K", "HDR10+"],
            "One street, one winter, eleven households, and the detective who grew up in all of them.",
            "S2 E8 · Number Eleven", 0.18, "47 min left", 2, false, scene(0x10201f, 0x86a08c, 0xf3ecc9, 0x0d1615, 53)),
        ("tidal", "Tidal", Movie, "2024", "R", "2h 21m", "7.6", &["4K", "Atmos"],
            "The sea leaves for nine hours. A salvage crew has until it comes back.",
            "", 0.0, "", 0, false, scene(0x0a2436, 0x4d93a8, 0xffe9bf, 0x07161f, 67)),
        ("copper", "Copper Sky", Movie, "2022", "PG-13", "1h 58m", "7.4", &["HD"],
            "A crop-duster is hired to fly the same field every dawn and never look down.",
            "", 0.0, "", 0, true, scene(0x3a1712, 0xe3a04f, 0xfff0c4, 0x24100c, 71)),
        ("violet", "Violet Hour", Series, "2025 – Present", "TV-14", "39m", "8.1", &["4K", "HDR10"],
            "The last radio drama company in the country is broadcasting to a town that was drowned in 1961.",
            "S1 E4 · Dead Air", 0.0, "", 6, false, scene(0x1a1246, 0x9a63c9, 0xffd3ec, 0x140c2c, 83)),
        ("north", "North of Nowhere", Movie, "2021", "PG", "1h 43m", "7.8", &["HD", "5.1"],
            "Two rival surveyors must agree on a border before the thaw erases it.",
            "", 0.0, "", 0, false, scene(0x27415c, 0xbfd3dd, 0xffffff, 0x1b2c3a, 97)),
        ("ember", "Ember & Ash", Series, "2019 – 2023", "TV-MA", "55m", "8.5", &["4K"],
            "A fire lookout, a forger and forty years of unanswered letters.",
            "S4 E2 · Kindling", 0.0, "", 0, true, scene(0x220a0a, 0xd4532a, 0xffcf7a, 0x170707, 101)),
        ("glass", "Glass Gardens", Movie, "2025", "PG", "1h 36m", "8.0", &["4K", "Dolby Vision", "Atmos"],
            "A botanist inherits a greenhouse where every plant grows a different season.",
            "", 0.0, "", 0, false, scene(0x0c2a22, 0x7fc08a, 0xfffbd0, 0x0a1c15, 113)),
        ("static", "Static Bloom", Movie, "2020", "PG-13", "2h 02m", "7.2", &["HD"],
            "A signal engineer finds a garden in the noise.",
            "", 0.0, "", 0, false, scene(0x2b1038, 0xe0679a, 0xffe1c9, 0x1a0a24, 127)),
    ];
    std::thread::scope(|scope| {
        // Tests look at places, not at pictures.
        let small = if cfg!(test) { 10 } else { 1 };
        let painting: Vec<_> = rows.iter().map(|row| { let scene = row.14; scope.spawn(move || (paint(scene, 1600 / small, 900 / small), paint(scene, 400 / small, 600 / small))) }).collect();
        rows.iter().zip(painting).map(|(&(id, name, kind, years, rating, length, score, quality, overview, episode, progress, left, unwatched, watched, _), painting)| {
                let (backdrop, poster) = painting.join().expect("painting cannot fail");
                let wide = |pixels: &Pixels| Some(Art::Ready(pixels.clone(), (1600.0, 900.0)));
                let quality = quality.iter().map(|&q| q.to_owned()).collect();
                Title { id: id.into(), name: name.into(), kind, years: years.into(), rating: rating.into(), length: length.into(), score: score.into(),
                    quality, overview: overview.into(), episode: episode.into(), progress, left: left.into(), unwatched, watched,
                    poster: Some(Art::Ready(poster, (400.0, 600.0))), still: wide(&backdrop), backdrop: wide(&backdrop), ..Title::default() }
        }).collect()
    })
}
