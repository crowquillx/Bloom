//! The library of `--test-mode`: an invented one or, with `BLOOM_LIBRARY_DIR`, a snapshot saved from
//! a real server, to check screens against real artwork. The colours in here are of the pictures
//! that are painted for it, not of the screens.

use crate::art::{Scene, paint};
use crate::id::{Id, Store};
use crate::library::{Airing, Art, Brand, Day, Detail, Discovery, Episode, Kind, Library, Offer, Person, Row, Season, Title, pixels, View, sort_name, today};
use crate::media::{Backdrop, Chapter, Collection, Extra, ExtraKind, Media, Stream, Track, Version};
use crate::theme::BRANDS;
use crate::ui::score::Score;
use jiff::civil::Date;
use rune::Pixels;
use serde::Deserialize;
use std::collections::HashMap;
use std::path::Path;

/// The saved library where there is one, and else the invented one.
pub fn load() -> Library {
    match std::env::var_os("BLOOM_LIBRARY_DIR") {
        Some(dir) => snapshot(Path::new(&dir)).unwrap_or_else(|error| {
            eprintln!("BLOOM_LIBRARY_DIR: {error}");
            invented()
        }),
        None => invented(),
    }
}

pub fn invented() -> Library {
    let mut titles = Store::default();
    for title in invented_titles() { titles.insert(title); }
    let own: Vec<Id<Title>> = titles.ids().collect();
    let pick = |keep: &dyn Fn(&Title) -> bool| own.iter().copied().filter(|&id| keep(&titles[id])).collect::<Vec<_>>();
    let row = |id: &str, title: &str, landscape, items| Row { id: id.into(), title: title.into(), landscape, items };
    let rows = vec![
        row("continue", "Continue Watching", true, pick(&|t| t.progress > 0.0 || t.unwatched > 0)),
        row("movies", "Recently Added Movies", false, pick(&|t| t.kind == Kind::Movie)),
        row("series", "Recently Added Series", false, pick(&|t| t.kind == Kind::Series)),
        row("tonight", "Watch Tonight", false, own.iter().rev().copied().collect()),
    ];
    let view = |name: &str, kind| {
        let mut items = pick(&|t| t.kind == kind);
        items.sort_by_key(|&id| sort_name(&titles[id].name));
        View { id: Id::new("", &name.to_lowercase()), name: name.into(), kind, total: items.len(), items }
    };
    let views = vec![view("Movies", Kind::Movie), view("Shows", Kind::Series)];
    let details: HashMap<_, _> = own.iter().enumerate().map(|(at, &id)| (id, detail(&titles[id], &own, at))).collect();
    let mut people = Store::default();
    for person in PEOPLE.iter().enumerate().map(|(at, (name, _))| Person {
        id: person_id(at), name: (*name).into(), life: "Born 4 May 1970 in Bergen, Norway".into(), titles: own.clone(), photo: None,
        biography: "Began in a travelling theatre company and came to the screen late, first behind the camera and then in front of it. ".repeat(4),
    }) { people.insert(person); }
    let series = pick(&|t| t.kind == Kind::Series);
    let calendar = [0_i64, 1, 3, 8].iter().enumerate().map(|(day, &after)| Day {
        date: today().saturating_add(jiff::Span::new().days(after)),
        airings: series.iter().skip(day % 2).enumerate().map(|(i, &title)| Airing {
            id: format!("airing-{day}-{i}"), title, episode: "Low Water".into(), number: format!("S2 E{}", day + i + 1), watched: false,
            time: if i == 0 { "21:00".into() } else { String::new() }, badge: if day == 2 { "Finale".into() } else { String::new() },
        }).collect(),
    }).collect();
    let offers: Vec<Id<Title>> = ["The Glass Tide", "Night Ferry", "Orchard Street", "Small Hours", "The Cartographers", "Winterlight", "Halfway Home", "Paper Moonrise"].iter().enumerate().map(|(i, name)| {
        let scene = Scene { sky: [0x102033 + 0x0a0412 * i as u32, 0x8a6a7a], sun: 0xffe0b0, ridge: 0x120c1c, seed: 300 + i as u32 };
        titles.insert(Title {
            id: Id::new("", &format!("request:{}:{i}", if i % 2 == 0 { "movie" } else { "tv" })), name: (*name).into(), kind: if i % 2 == 0 { Kind::Movie } else { Kind::Series }, years: "2026".into(),
            overview: "Everyone in town remembers the storm differently.".into(), offer: Some(Offer { status: if i == 2 { "Pending".into() } else { String::new() }, ..Offer::default() }),
            poster: Some(Art::Ready(paint(scene, 200, 300), (200.0, 300.0))), backdrop: Some(Art::Ready(paint(scene, 640, 360), (640.0, 360.0))), ..Title::default()
        })
    }).collect();
    let shelf = |id: &str, title: &str, items| Discovery { id: Id::new("", id), title: title.into(), items, ..Discovery::default() };
    let brands = ["Drama", "Mystery", "Comedy"].into_iter().zip(BRANDS);
    let discover = vec![
        shelf("trending", "Trending", offers.clone()), shelf("upcoming", "Upcoming movies", offers.iter().copied().step_by(2).collect()),
        Discovery { id: Id::new("", "genres"), title: "Genres".into(), brands: brands.map(|(name, colors)| Brand { id: Id::new("", &name.to_lowercase()), name: name.into(), colors: Some(colors), movies: Some(name.to_lowercase()), series: Some(name.to_lowercase()), ..Brand::default() }).collect(), ..Discovery::default() },
    ];
    let mut library = Library { titles, rows, views, details, people, calendar, discover, collections: Store::default(), picks: own.clone() };
    media(&mut library, &own, &offers);
    library
}

fn snapshot(dir: &Path) -> Result<Library, Box<dyn std::error::Error>> {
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
    let season = |title: Id<Title>, s: SavedSeason| Season {
        id: Id::new("", &format!("{title}-{}", s.number)), number: s.number, name: s.name,
        episodes: s.episodes.into_iter().map(|e| Episode { still: art(&e.still, 780), id: Id::new("", &e.id), number: e.number, name: e.name, overview: e.overview,
            length: e.length, date: e.date, watched: e.watched, ..Episode::default() }).collect(), ..Season::default()
    };
    // The file knows its titles by their places.
    let places: Vec<Id<Title>> = file.titles.iter().map(|t| Id::new("", &t.id)).collect();
    let named = |items: Vec<usize>| items.into_iter().filter_map(|at| places.get(at).copied()).collect::<Vec<_>>();
    let mut library = Library {
        rows: file.rows.into_iter().map(|r| Row { id: r.id, title: r.title, landscape: r.landscape, items: named(r.items) }).collect(),
        views: file.views.into_iter().map(|v| View { id: Id::new("", &v.name.to_lowercase()), name: v.name, kind: if v.kind == "movies" { Kind::Movie } else { Kind::Series }, total: v.total, items: named(v.items) }).collect(),
        ..Library::default()
    };
    library.picks.clone_from(&places);
    for t in file.titles {
        library.titles.insert(Title {
            poster: art(&t.poster, 600), backdrop: art(&t.backdrop, 1920), still: art(&t.still, 960), logo: art(&t.logo, 800),
            id: Id::new("", &t.id), name: t.name, kind: if t.movie { Kind::Movie } else { Kind::Series }, years: t.years, rating: t.rating, length: t.length,
            score: t.score, quality: t.quality, overview: t.overview, episode: t.episode, progress: t.progress, left: t.left, unwatched: 0, watched: t.watched, ..Title::default()
        });
    }
    for d in file.details {
        let Some(&title) = places.get(d.title) else { continue };
        let people = d.people.into_iter().map(|p| {
            let id = Id::new("", &p.name);
            if !library.people.knows(id) { library.people.insert(Person { id, photo: art(&p.photo, 400), name: p.name, ..Person::default() }); }
            if !library.people[id].titles.contains(&title) { library.people[id].titles.push(title); }
            (id, p.role)
        }).collect();
        library.details.insert(title, Detail { tagline: d.tagline, genres: d.genres, similar: named(d.similar), seasons: d.seasons.into_iter().map(|s| season(title, s)).collect(), people, ..Detail::default() });
    }
    for day in file.calendar {
        let airings = day.items.into_iter().map(|a| Airing {
            title: intern(&mut library, Title { id: Id::new("", &a.series_id), name: a.name, kind: Kind::Series, poster: art(&a.poster, 600), ..Title::default() }),
            number: match (a.season, a.number) { (Some(season), Some(number)) => format!("S{season} E{number}"), (Some(season), None) => format!("Season {season}"), _ => String::new() },
            badge: a.badges.first().map(|badge| match badge.as_str() { "series_premiere" => "Series premiere", "season_premiere" => "Season premiere", "finale" => "Finale", _ => "" }.into()).unwrap_or_default(),
            id: a.id, episode: a.episode, time: a.time, watched: a.watched,
        }).collect();
        library.calendar.push(Day { date: day.date, airings });
    }
    for shelf in file.discover {
        let items = shelf.items.into_iter().map(|o| intern(&mut library, Title {
            offer: Some(Offer { status: if o.available == "available" { "Available".into() } else { o.status }, ..Offer::default() }),
            kind: if o.movie { Kind::Movie } else { Kind::Series }, id: Id::new("", &o.id), name: o.name, years: o.year, overview: o.overview,
            poster: art(&o.poster, 500), backdrop: art(&o.backdrop, 1280), ..Title::default()
        })).collect();
        let brands = shelf.brands.into_iter().map(|b| Brand {
            colors: match b.colors.as_slice() { [from, to] => hex(from).zip(hex(to)).map(|(from, to)| [from, to]), _ => None }, logo: art(&b.logo, 500), movies: (shelf.id != "networks").then(|| b.id.clone()), series: (shelf.id != "studios").then(|| b.id.clone()), id: Id::new("", &b.id), name: b.name, kind: None,
        }).collect();
        library.discover.push(Discovery { id: Id::new("", &shelf.id), title: shelf.title, items, brands, ..Discovery::default() });
    }
    Ok(library)
}

/// Keeps a title once, however many shelves it is on.
fn intern(library: &mut Library, title: Title) -> Id<Title> { if library.titles.knows(title.id) { title.id } else { library.titles.insert(title) } }

fn hex(color: &str) -> Option<u32> { u32::from_str_radix(color.strip_prefix('#')?, 16).ok() }

const PEOPLE: [(&str, &str); 7] = [("Ines Varga", "Marit"), ("Tomas Reyes", "The Surveyor"), ("Ada Lindqvist", "Dr. Holm"), ("Joon Park", "Wells"), ("Priya Nair", "Oona"), ("Marcus Bell", "Captain Ferris"), ("Lena Fischer", "Director")];

fn person_id(at: usize) -> Id<Person> { Id::new("", &format!("person-{at}")) }

/// `at` is the title's own place in `all`.
fn detail(title: &Title, all: &[Id<Title>], at: usize) -> Detail {
    let names = ["First Light", "What the Tide Keeps", "Rain Check", "The Long Way", "Kindling", "Dead Air", "Number Eleven", "Home Again"];
    let scene = |seed: usize| Scene { sky: [0x1b2440 + 0x050309 * seed as u32, 0xc07a5a], sun: 0xffd9a0, ridge: 0x1a0f24, seed: seed as u32 };
    let seasons = if title.kind == Kind::Movie { 0 } else { 2 + at % 2 };
    Detail {
        tagline: "Every map is a promise.".into(), genres: vec!["Drama".into(), "Mystery".into()],
        seasons: (1..=seasons).map(|season| Season { id: Id::new("", &format!("{}-{season}", title.id)), number: season as u32, name: format!("Season {season}"), episodes: names.iter().enumerate().map(|(i, name)| Episode {
            id: Id::new("", &format!("{}-{season}-{i}", title.id)), number: i as u32 + 1, name: (*name).into(), length: "52m".into(), date: format!("2024-0{season}-1{i}"),
            overview: "The caravan stops for water and finds a door in the sand, already open.".into(),
            watched: season == 1 && i < 3, progress: if season == 1 && i == 3 { 0.4 } else { 0.0 }, still: Some(Art::Ready(paint(scene(season * 10 + i), 320, 180), (320.0, 180.0))), ..Episode::default()
        }).collect(), ..Season::default() }).collect(),
        people: PEOPLE.iter().enumerate().map(|(at, (_, role))| (person_id(at), (*role).to_owned())).collect(),
        similar: (1..7).map(|step| all[(at + step) % all.len()]).collect(), ..Detail::default()
    }
}

fn invented_titles() -> Vec<Title> {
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
                Title { id: Id::new("", id), name: name.into(), kind, years: years.into(), rating: rating.into(), length: length.into(), score: score.into(),
                    quality, overview: overview.into(), episode: episode.into(), progress, left: left.into(), unwatched, watched,
                    poster: Some(Art::Ready(poster, (400.0, 600.0))), still: wide(&backdrop), backdrop: wide(&backdrop), ..Title::default() }
        }).collect()
    })
}

/// Invented media for the invented library. Pictures are borrowed from other titles, so nothing
/// more has to be painted.
fn media(library: &mut Library, own: &[Id<Title>], offers: &[Id<Title>]) {
    let count = own.len();
    let track = |name: &str, detail: &str| Stream { track: Track { name: name.into(), detail: detail.into() }, index: 0 };
    let version = |name: &str, detail: &str, quality: &[&str], height, hdr, bytes| Version {
        name: name.into(), detail: detail.into(), quality: quality.iter().map(|&label| label.into()).collect(), height, hdr, bytes,
        audio: vec![track("English", if hdr { "TrueHD Atmos 7.1" } else { "E-AC-3 5.1" }), track("French", "E-AC-3 5.1"), track("Commentary", "AAC stereo")],
        subtitles: vec![track("English", "PGS"), track("English, hearing impaired", "SRT"), track("French", "SRT"), track("Spanish", "SRT")], audio_at: 0, subtitle_at: None, ..Version::default()
    };
    let versions = |scale: u64| vec![
        version("4K · Dolby Vision", &format!("MKV · {} GB", 6 * scale), &["4K", "Dolby Vision", "Atmos"], 2160, true, 6_000_000_000 * scale),
        version("1080p", &format!("MKV · {:.1} GB", scale as f32 * 1.4), &["1080p", "5.1"], 1080, false, 1_400_000_000 * scale),
    ];
    let names = ["Cold Open", "The Listening Post", "First Contact", "Two Shifts", "The Long Dark", "Static", "A Door in the Ice", "Dawn"];
    for (at, &id) in own.iter().enumerate() {
        let still = |step: usize| pixels(&library.titles[own[(at + step) % count]].backdrop).map(|picture| Art::Ready(picture.clone(), (1600.0, 900.0)));
        let backdrops = [3, 5].iter().filter_map(|&step| Some(Backdrop { id: format!("{at}-{step}"), art: still(step)? })).collect();
        let chapters = |every: f64, pictures: bool| names.iter().enumerate().map(|(i, name)| Chapter { name: (*name).into(), start: i as f64 * every, still: if pictures { still(i) } else { None } }).collect::<Vec<_>>();
        let movie = library.titles[id].kind == Kind::Movie;
        let running = library.titles[id].years.ends_with("Present");
        let extra = |name: &str, kind, seconds, step| Extra { name: name.into(), kind, seconds, still: still(step), ..Extra::default() };
        let extras = vec![
            extra("", ExtraKind::Trailer, 151.0, 0), extra("Building the Listening Post", ExtraKind::BehindTheScenes, 1320.0, 2),
            extra("The Second Lantern", ExtraKind::DeletedScene, 94.0, 4), extra("Ines Varga on Marit", ExtraKind::Interview, 612.0, 6),
        ];
        // Every third movie has chapters without pictures, as many files do.
        let media = if movie { Media { versions: versions(10), chapters: chapters(860.0, at % 3 != 2) } } else { Media::default() };
        let mut episodes: Vec<Vec<Media>> = library.details[&id].seasons.iter().map(|season| season.episodes.iter().map(|_| Media { versions: versions(1), chapters: chapters(380.0, true) }).collect()).collect();
        let Some(detail) = library.details.get_mut(&id) else { continue };
        (detail.backdrops, detail.media, detail.extras, detail.requests) = (backdrops, media, extras, offers.to_vec());
        detail.scores = vec![Score::new("IMDb", library.titles[id].score.clone(), 0.0), Score::new("Rotten Tomatoes", format!("{}%", 78 + at), 78.0 + at as f64)];
        if running { detail.airs = "S3 E1 airs Thu, Jan 7".into(); }
        detail.people.push((Id::<Person>::new("", "person-4"), "Writer".into()));
        for (season, media) in detail.seasons.iter_mut().zip(&mut episodes) {
            for (episode, media) in season.episodes.iter_mut().zip(media.drain(..)) {
                (episode.media, episode.score) = (media, "8.3".into());
                episode.people = detail.people.iter().take(5).cloned().collect();
            }
        }
    }
    let mut collection = |id: &str, name: &str, overview: &str, step: usize| {
        let id = Id::new("", id);
        let items: Vec<Id<Title>> = own.iter().copied().skip(1).step_by(step).rev().collect();
        let art = |art: &Option<Art>, size| pixels(art).map(|picture| Art::Ready(picture.clone(), size));
        let Some(first) = items.first().map(|&at| &library.titles[at]) else { return };
        let (poster, backdrop) = (art(&first.poster, (400.0, 600.0)), art(&first.backdrop, (1600.0, 900.0)));
        for at in &items { if let Some(detail) = library.details.get_mut(at) { detail.collections.push(id); } }
        library.collections.insert(Collection { id, name: name.into(), overview: overview.into(), poster, backdrop, items, ..Collection::default() });
    };
    collection("polar", "Polar Nights", "Stories that take place where the sun does not rise for months, and where the people who stay have their reasons.", 2);
    collection("first", "First Features", "", 5);
}
