//! What there is to play and to pick before it: files with their tracks, chapters, extras, and the
//! collections a title belongs to.

use crate::id::Id;
use crate::library::{Art, Detail, Episode, Kind, Library, Season, Title};
use bloom_config::config::VersionPreference;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Track { pub name: String, pub detail: String }

/// A track of one file, with the number that the server and the player give it there.
#[derive(Clone, Debug, Default)]
pub struct Stream { pub track: Track, pub index: i32 }

/// The tracks of a file that has them under `indexes`.
pub fn streams(tracks: Vec<Track>, indexes: impl IntoIterator<Item = i32>) -> Vec<Stream> { tracks.into_iter().zip(indexes).map(|(track, index)| Stream { track, index }).collect() }

/// One file of a movie or episode.
#[derive(Clone, Debug, Default)]
pub struct Version {
    /// How the server knows it. Empty in a saved library.
    pub id: String, pub source: Option<std::sync::Arc<bloom_models::MediaSource>>,
    /// "4K · Dolby Vision".
    pub name: String,
    /// "MKV · 62 GB".
    pub detail: String,
    /// The same as single labels, for chips.
    pub quality: Vec<String>,
    pub height: u32, pub hdr: bool, pub bytes: u64,
    pub audio: Vec<Stream>, pub subtitles: Vec<Stream>,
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
pub struct Collection {
    pub id: Id<Collection>,
    /// How the server reads its titles.
    pub kind: Option<bloom_models::CollectionKind>,
    /// How many titles it says it has.
    pub count: usize,
    pub name: String, pub overview: String, pub poster: Option<Art>, pub backdrop: Option<Art>, pub items: Vec<Id<Title>>,
}

/// Something that plays: a movie, or an episode of one of its series' seasons.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Target { pub title: Id<Title>, pub episode: Option<(Id<Season>, Id<Episode>)> }

impl Target {
    /// What Play on a title means: the movie, or the episode to continue. A finished series starts over.
    pub fn of(library: &Library, title: Id<Title>) -> Self {
        let first = |detail: &Detail| { let season = detail.opening_season()?; Some((season.id, season.episodes.first()?.id)) };
        Self { title, episode: library.details.get(&title).and_then(|detail| detail.next_at().or_else(|| first(detail))) }
    }

    pub fn movie(title: Id<Title>) -> Self { Self { title, episode: None } }
}

impl Detail {
    /// The names of what [`next`](Self::next) says.
    pub fn next_at(&self) -> Option<(Id<Season>, Id<Episode>)> { self.next().map(|(season, episode)| (season.id, episode.id)) }

    pub fn trailer(&self) -> Option<usize> {
        [ExtraKind::Trailer, ExtraKind::Teaser].iter().find_map(|&kind| self.extras.iter().position(|extra| extra.kind == kind))
    }
}

impl Library {
    pub fn episode(&self, what: Target) -> Option<(&Season, &Episode)> { let (season, episode) = what.episode?; self.details.get(&what.title)?.episode(season, episode) }

    pub fn episode_mut(&mut self, what: Target) -> Option<&mut Episode> { let (season, episode) = what.episode?; self.details.get_mut(&what.title)?.episode_mut(season, episode) }

    pub fn media(&self, what: Target) -> Option<&Media> {
        if what.episode.is_some() { return self.episode(what).map(|(_, episode)| &episode.media); }
        self.details.get(&what.title).map(|detail| &detail.media)
    }

    pub fn media_mut(&mut self, what: Target) -> Option<&mut Media> {
        if what.episode.is_some() { return self.episode_mut(what).map(|episode| &mut episode.media); }
        self.details.get_mut(&what.title).map(|detail| &mut detail.media)
    }

    /// The server's name for what plays, and its connection. A series alone is not one thing to play.
    pub fn playable(&self, what: Target) -> Option<(&'static str, &'static str)> {
        let title = self.titles.get(what.title)?;
        let id = match what.episode { Some(_) => self.episode(what)?.1.id.id(), None if title.kind == Kind::Movie || title.is_part() => title.id.id(), None => return None };
        Some((id, title.id.connection()))
    }

    pub fn choice(&self, what: Target) -> Option<&Choice> {
        let detail = self.details.get(&what.title)?;
        what.episode.map_or(Some(&detail.choice), |(season, episode)| detail.episode(season, episode).map(|(season, _)| &season.choice))
    }

    pub fn choice_mut(&mut self, what: Target) -> Option<&mut Choice> {
        let detail = self.details.get_mut(&what.title)?;
        let Some((season, episode)) = what.episode else { return Some(&mut detail.choice) };
        let season = detail.episode(season, episode)?.0.id;
        detail.season_mut(season).map(|season| &mut season.choice)
    }

    /// `None` when the server has not said what there is to play.
    pub fn picked(&self, what: Target, preference: VersionPreference) -> Option<Picked<'_>> {
        let (media, choice) = (self.media(what)?, self.choice(what)?);
        let at = choice.version.as_ref().and_then(|name| media.versions.iter().position(|version| version.name == *name)).unwrap_or_else(|| preferred(&media.versions, preference));
        let version = media.versions.get(at)?;
        let find = |streams: &[Stream], wanted: &Track| streams.iter().position(|stream| stream.track == *wanted).or_else(|| streams.iter().position(|stream| stream.track.name == wanted.name));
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
        let mut library = crate::demo::invented();
        let what = Target::of(&library, Id::new("", "salt"));
        library.choice_mut(what).unwrap().audio = Some(Track { name: "English".into(), detail: "FLAC 2.0".into() });
        library.choice_mut(what).unwrap().subtitle = Some(None);
        let picked = library.picked(what, VersionPreference::Smallest).unwrap();
        assert_eq!((picked.at, picked.audio, picked.subtitle), (1, 0, None));
    }
}
