//! What there is to play and to pick before it: files with their tracks, chapters, extras, and the
//! collections a title belongs to.

use crate::ui::score::Score;
use crate::library::{Art, Detail, Kind, Library, Season, pixels};
use bloom_config::config::VersionPreference;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Track { pub name: String, pub detail: String }

/// One file of a movie or episode.
#[derive(Clone, Debug, Default)]
pub struct Version {
    /// How the server knows it. Empty in a saved library, as are the numbers of its streams.
    pub id: String, pub audio_ids: Vec<i32>, pub subtitle_ids: Vec<i32>, pub source: Option<std::sync::Arc<bloom_models::MediaSource>>,
    /// "4K · Dolby Vision".
    pub name: String,
    /// "MKV · 62 GB".
    pub detail: String,
    /// The same as single labels, for chips.
    pub quality: Vec<String>,
    pub height: u32, pub hdr: bool, pub bytes: u64,
    pub audio: Vec<Track>, pub subtitles: Vec<Track>,
    /// What plays unless someone picks otherwise.
    pub audio_at: usize, pub subtitle_at: Option<usize>,
}

#[derive(Clone)]
pub struct Chapter { pub name: String, pub start: f64, pub still: Option<Art> }

#[derive(Clone, Default)]
pub struct Media { pub versions: Vec<Version>, pub chapters: Vec<Chapter> }

/// What someone picked on a page. Tracks are kept by what they are, as another file or episode
/// numbers them differently.
#[derive(Clone, Debug, Default)]
pub struct Choice { pub version: Option<String>, pub audio: Option<Track>, pub subtitle: Option<Option<Track>> }

/// The files and tracks that play for a choice.
pub struct Picked<'a> { pub version: &'a Version, pub at: usize, pub audio: usize, pub subtitle: Option<usize> }

#[allow(dead_code, reason = "the servers know all of these, the invented library a few")]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ExtraKind { Trailer, Teaser, Featurette, Clip, BehindTheScenes, Bloopers, DeletedScene, Interview, Scene, Short, #[default] Other }

impl ExtraKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Trailer => "Trailer", Self::Teaser => "Teaser", Self::Featurette => "Featurette", Self::Clip => "Clip", Self::BehindTheScenes => "Behind the scenes", Self::Bloopers => "Bloopers",
            Self::DeletedScene => "Deleted scene", Self::Interview => "Interview", Self::Scene => "Scene", Self::Short => "Short", Self::Other => "Extra",
        }
    }
}

/// A trailer, featurette or deleted scene kept beside a title.
#[derive(Default)]
pub struct Extra { pub id: String, pub file: String, pub name: String, pub kind: ExtraKind, pub seconds: f64, pub still: Option<Art> }

impl Extra { pub fn title(&self) -> &str { if self.name.is_empty() { self.kind.label() } else { &self.name } } }

pub struct Backdrop { pub id: String, pub art: Art }

/// Titles that belong together, in the server's order.
#[derive(Default)]
pub struct Collection { pub id: String, pub connection: String, /// How the server reads its titles.
    pub kind: Option<bloom_models::CollectionKind>, /// How many titles it says it has.
    pub count: usize, pub name: String, pub overview: String, pub poster: Option<Art>, pub backdrop: Option<Art>, pub items: Vec<usize> }

/// Something that plays: a movie, or an episode by its season's and its own place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Target { pub title: usize, pub episode: Option<(usize, usize)> }

impl Target {
    /// What Play on a title means: the movie, or the episode to continue. A finished series starts over.
    pub fn of(library: &Library, title: usize) -> Self {
        let episode = library.details.get(&title).and_then(|detail| detail.next_at().or_else(|| {
            let season = detail.opening_season();
            detail.seasons.get(season).filter(|season| !season.episodes.is_empty()).map(|_| (season, 0))
        }));
        Self { title, episode }
    }
}

impl Detail {
    /// Where the episode to watch next is.
    pub fn next_at(&self) -> Option<(usize, usize)> {
        let (season, next) = self.next()?;
        Some((season, self.seasons[season].episodes.iter().position(|episode| episode.id == next.id)?))
    }

    pub fn trailer(&self) -> Option<usize> {
        [ExtraKind::Trailer, ExtraKind::Teaser].iter().find_map(|&kind| self.extras.iter().position(|extra| extra.kind == kind))
    }
}

impl Library {
    pub fn episode(&self, what: Target) -> Option<(&Season, &crate::library::Episode)> {
        let (season, episode) = what.episode?;
        let season = self.details.get(&what.title)?.seasons.get(season)?;
        Some((season, season.episodes.get(episode)?))
    }

    pub fn episode_mut(&mut self, what: Target) -> Option<&mut crate::library::Episode> {
        let (season, episode) = what.episode?;
        self.details.get_mut(&what.title)?.seasons.get_mut(season)?.episodes.get_mut(episode)
    }

    pub fn media(&self, what: Target) -> Option<&Media> {
        if what.episode.is_some() { return self.episode(what).map(|(_, episode)| &episode.media); }
        self.details.get(&what.title).map(|detail| &detail.media)
    }

    pub fn media_mut(&mut self, what: Target) -> Option<&mut Media> {
        if what.episode.is_some() { return self.episode_mut(what).map(|episode| &mut episode.media); }
        self.details.get_mut(&what.title).map(|detail| &mut detail.media)
    }

    /// The server's name for what plays, and its connection. A series alone is not one thing to play.
    pub fn playable(&self, what: Target) -> Option<(String, String)> {
        let title = self.titles.get(what.title)?;
        let id = match what.episode { Some(_) => self.episode(what)?.1.id.clone(), None if title.kind == Kind::Movie || title.is_part() => title.id.clone(), None => return None };
        Some((id, title.connection.clone()))
    }

    pub fn choice(&self, what: Target) -> Option<&Choice> {
        let detail = self.details.get(&what.title)?;
        what.episode.map_or(Some(&detail.choice), |(season, _)| detail.seasons.get(season).map(|season| &season.choice))
    }

    pub fn choice_mut(&mut self, what: Target) -> Option<&mut Choice> {
        let detail = self.details.get_mut(&what.title)?;
        match what.episode { Some((season, _)) => detail.seasons.get_mut(season).map(|season| &mut season.choice), None => Some(&mut detail.choice) }
    }

    /// `None` when the server has not said what there is to play.
    pub fn picked(&self, what: Target, preference: VersionPreference) -> Option<Picked<'_>> {
        let (media, choice) = (self.media(what)?, self.choice(what)?);
        let at = choice.version.as_ref().and_then(|name| media.versions.iter().position(|version| version.name == *name)).unwrap_or_else(|| preferred(&media.versions, preference));
        let version = media.versions.get(at)?;
        let find = |tracks: &[Track], wanted: &Track| tracks.iter().position(|track| track == wanted).or_else(|| tracks.iter().position(|track| track.name == wanted.name));
        Some(Picked {
            version, at, audio: choice.audio.as_ref().and_then(|wanted| find(&version.audio, wanted)).unwrap_or(version.audio_at),
            subtitle: match &choice.subtitle { Some(None) => None, Some(Some(wanted)) => find(&version.subtitles, wanted).or(version.subtitle_at), None => version.subtitle_at },
        })
    }
}

/// The version that plays when nobody says. The first of equals, in the server's order.
fn preferred(versions: &[Version], preference: VersionPreference) -> usize {
    let places = (0..versions.len()).rev();
    let best = |v: &Version| (v.height, v.hdr, v.bytes);
    // A file of unknown size never counts as the smallest.
    let size = |v: &Version| if v.bytes == 0 { u64::MAX } else { v.bytes };
    match preference {
        VersionPreference::Smallest => (0..versions.len()).min_by_key(|&at| (size(&versions[at]), versions[at].height)),
        _ => places.max_by_key(|&at| best(&versions[at])),
    }.unwrap_or(0)
}

/// "2h 08m" or "52m" in minutes.
pub fn minutes(length: &str) -> Option<u32> {
    let mut total = 0;
    for part in length.split_whitespace() {
        let value = |unit| part.strip_suffix(unit).and_then(|n| n.parse::<u32>().ok());
        total += value('h').map(|h| h * 60).or_else(|| value('m'))?;
    }
    (total > 0).then_some(total)
}

/// Invented media for the invented library. Pictures are borrowed from other titles, so nothing
/// more has to be painted.
pub fn demo(library: &mut Library, offers: &[usize]) {
    let count = library.details.len().min(offers.first().copied().unwrap_or(usize::MAX));
    let track = |name: &str, detail: &str| Track { name: name.into(), detail: detail.into() };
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
    for at in 0..count {
        let still = |step: usize| pixels(&library.titles[(at + step) % count].backdrop).map(|picture| Art::Ready(picture.clone(), (1600.0, 900.0)));
        let backdrops = [3, 5].iter().filter_map(|&step| Some(Backdrop { id: format!("{at}-{step}"), art: still(step)? })).collect();
        let chapters = |every: f64, pictures: bool| names.iter().enumerate().map(|(i, name)| Chapter { name: (*name).into(), start: i as f64 * every, still: if pictures { still(i) } else { None } }).collect::<Vec<_>>();
        let movie = library.titles[at].kind == Kind::Movie;
        let running = library.titles[at].years.ends_with("Present");
        let extra = |name: &str, kind, seconds, step| Extra { name: name.into(), kind, seconds, still: still(step), ..Extra::default() };
        let extras = vec![
            extra("", ExtraKind::Trailer, 151.0, 0), extra("Building the Listening Post", ExtraKind::BehindTheScenes, 1320.0, 2),
            extra("The Second Lantern", ExtraKind::DeletedScene, 94.0, 4), extra("Ines Varga on Marit", ExtraKind::Interview, 612.0, 6),
        ];
        // Every third movie has chapters without pictures, as many files do.
        let media = if movie { Media { versions: versions(10), chapters: chapters(860.0, at % 3 != 2) } } else { Media::default() };
        let mut episodes: Vec<Vec<Media>> = library.details[&at].seasons.iter().map(|season| season.episodes.iter().map(|_| Media { versions: versions(1), chapters: chapters(380.0, true) }).collect()).collect();
        let Some(detail) = library.details.get_mut(&at) else { continue };
        (detail.backdrops, detail.media, detail.extras, detail.requests) = (backdrops, media, extras, offers.to_vec());
        detail.scores = vec![Score::new("IMDb", library.titles[at].score.clone(), 0.0), Score::new("Rotten Tomatoes", format!("{}%", 78 + at), 78.0 + at as f64)];
        if running { detail.airs = "S3 E1 airs Thu, Jan 7".into(); }
        detail.people.push((4, "Writer".into()));
        for (season, media) in detail.seasons.iter_mut().zip(&mut episodes) {
            for (episode, media) in season.episodes.iter_mut().zip(media.drain(..)) {
                (episode.media, episode.score) = (media, "8.3".into());
                episode.people = detail.people.iter().take(5).cloned().collect();
            }
        }
    }
    let mut collection = |id: &str, name: &str, overview: &str, step: usize| {
        let items: Vec<usize> = (0..count).filter(|at| at % step == 1).rev().collect();
        let art = |art: &Option<Art>, size| pixels(art).map(|picture| Art::Ready(picture.clone(), size));
        let Some(first) = items.first().map(|&at| &library.titles[at]) else { return };
        let (poster, backdrop) = (art(&first.poster, (400.0, 600.0)), art(&first.backdrop, (1600.0, 900.0)));
        for at in &items { if let Some(detail) = library.details.get_mut(at) { detail.collections.push(library.collections.len()); } }
        library.collections.push(Collection { id: id.into(), name: name.into(), overview: overview.into(), poster, backdrop, items, ..Collection::default() });
    };
    collection("polar", "Polar Nights", "Stories that take place where the sun does not rise for months, and where the people who stay have their reasons.", 2);
    collection("first", "First Features", "", 5);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lengths_are_read() {
        assert_eq!((minutes("2h 08m"), minutes("52m"), minutes("3h"), minutes(""), minutes("soon")), (Some(128), Some(52), Some(180), None, None));
    }

    #[test]
    fn the_preference_picks_a_version() {
        let version = |height, bytes| Version { height, bytes, ..Version::default() };
        let list = [version(1080, 9), version(2160, 40), version(2160, 40), version(720, 0)];
        assert_eq!((preferred(&list, VersionPreference::HighestQuality), preferred(&list, VersionPreference::Smallest)), (1, 0));
    }

    #[test]
    fn a_choice_finds_the_same_track_in_another_file() {
        let mut library = Library::demo();
        let what = Target::of(&library, 0);
        library.choice_mut(what).unwrap().audio = Some(Track { name: "English".into(), detail: "FLAC 2.0".into() });
        library.choice_mut(what).unwrap().subtitle = Some(None);
        let picked = library.picked(what, VersionPreference::Smallest).unwrap();
        assert_eq!((picked.at, picked.audio, picked.subtitle), (1, 0, None));
    }
}
