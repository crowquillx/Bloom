//! What servers answer, as the screens show it.

use super::pictures::Picture;
use crate::library::{self, Airing, Art, Episode, Kind, Library, Person, Season, Title};
use crate::media::{self, Backdrop, Chapter, Collection, Track, Version};
use crate::ui::page::Reading;
use crate::ui::score::Score;
use bloom_config::config::{Config, TrackSelection};
use bloom_models::artwork::{ArtworkKind, ArtworkRef};
use bloom_models::dates::{parse_calendar_date, parse_instant};
use bloom_models::streams::{MediaSource, MediaStream};
use bloom_models::{AiringBadge, MediaItem, MediaType};
use bloom_policy::hdr::HdrKind;
use bloom_policy::tracks::{DefaultTrack, TrackRequest, resolve_tracks};
use std::rc::Rc;

const POSTER: (u32, u32) = (480, 720);
const STILL: (u32, u32) = (854, 480);
const BACKDROP: (u32, u32) = (1920, 1080);
const LOGO: (u32, u32) = (800, 320);
const PHOTO: (u32, u32) = (300, 300);

fn art(size: (u32, u32), wanted: &[&Option<ArtworkRef>]) -> Option<Art> {
    // The last choice first, as each one stands in for the one before.
    wanted.iter().rev().filter_map(|art| art.as_ref()).fold(None, |other, art| Some(Picture::or(art.clone().with_width(size.0 as i32), size, other))).map(Art::Remote)
}

pub fn backdrop(picture: &Option<ArtworkRef>) -> Option<Art> { art(BACKDROP, &[picture]) }
pub fn logo(picture: &Option<ArtworkRef>) -> Option<Art> { art(LOGO, &[picture]) }
pub fn still(picture: &Option<ArtworkRef>) -> Option<Art> { art(STILL, &[picture]) }

/// "S1 E2 · Rix Road" for an episode; a movie needs no line.
pub fn line(item: &MediaItem) -> String {
    if !item.is_episode() { return String::new(); }
    [number(item.parent_index_number, item.index_number), item.name.clone()].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" · ")
}

/// "2h 08m".
pub fn length(ms: i64) -> String {
    match (ms + 30_000) / 60_000 { n if n >= 60 => format!("{}h {:02}m", n / 60, n % 60), n if n > 0 => format!("{n}m"), _ => String::new() }
}

fn runtime(item: &MediaItem) -> String { length(if item.duration_ms > 0 { item.duration_ms } else { i64::from(item.runtime_minutes) * 60_000 }) }

fn year(date: &str) -> Option<i32> { date.get(..4)?.parse().ok().filter(|year| *year > 0) }

fn years(item: &MediaItem) -> String {
    let Some(from) = Some(item.production_year).filter(|year| *year > 0).or_else(|| year(&item.premiere_date)) else { return String::new() };
    if !item.is_series() { return from.to_string(); }
    let status = if item.show_status.is_empty() { &item.status } else { &item.show_status };
    match year(&item.end_date) {
        Some(to) if to != from => format!("{from} – {to}"),
        Some(_) => from.to_string(),
        None if matches!(status.to_lowercase().as_str(), "ended" | "canceled" | "cancelled") => from.to_string(),
        None => format!("{from} – Present"),
    }
}

fn number(season: Option<i32>, episode: Option<i32>) -> String {
    match (season, episode) { (Some(season), Some(episode)) => format!("S{season} E{episode}"), (None, Some(episode)) => format!("Episode {episode}"), _ => String::new() }
}

fn one_decimal(score: f64) -> String { if score > 0.0 { format!("{score:.1}") } else { String::new() } }

pub fn resolution(name: &str) -> String {
    let lower = name.trim().to_lowercase();
    match lower.as_str() { "2160p" | "2160" | "4k" | "uhd" => "4K".into(), "480p" | "576p" | "sd" => "SD".into(), "hd" => "HD".into(), _ => lower }
}

fn dynamic_range(name: &str) -> String {
    match name.trim().to_lowercase().replace(['_', '-', ' '], "").as_str() {
        "" | "sdr" | "false" | "none" => String::new(),
        "dolbyvision" | "dovi" | "dv" => "Dolby Vision".into(), "hdr10+" | "hdr10plus" => "HDR10+".into(), "hdr10" => "HDR10".into(), "hlg" => "HLG".into(), "hdr" | "true" => "HDR".into(),
        _ => name.trim().to_owned(),
    }
}

fn quality(item: &MediaItem) -> Vec<String> {
    let known = &item.media_summary;
    let mut chips = vec![resolution(&known.resolution), dynamic_range(&known.hdr)];
    if known.audio.to_lowercase().contains("atmos") { chips.push("Atmos".into()); }
    chips.retain(|chip| !chip.is_empty());
    chips
}

/// What TMDB calls it.
pub fn tmdb(item: &MediaItem) -> Option<i64> { item.provider_ids.iter().find(|id| id.0.eq_ignore_ascii_case("tmdb"))?.1.trim().parse().ok().filter(|id| *id > 0) }

fn rating(item: &MediaItem) -> i8 {
    let state = &item.user_state;
    i8::try_from(if state.user_rating != 0 { state.user_rating } else { state.user_likes }).unwrap_or(0)
}

/// An episode has no logo of its own, and its series' is not mentioned.
fn series_logo(item: &MediaItem) -> Option<ArtworkRef> {
    let part = (item.is_episode() || item.is_season()) && !item.series_id.is_empty();
    part.then(|| ArtworkRef::new(item.connection_id(), item.series_id.as_str(), ArtworkKind::Logo, ""))
}

/// A movie or series; or an episode or season, which shows its series and says which one it is.
pub fn title(item: &MediaItem) -> Title {
    let (episode, season) = (item.is_episode(), item.is_season());
    let part = episode || season;
    let pictures = &item.artwork;
    let progress = if item.duration_ms > 0 { (item.user_state.position_ms as f32 / item.duration_ms as f32).clamp(0.0, 1.0) } else { 0.0 };
    let score = if item.community_rating > 0.0 { item.community_rating } else if item.ratings.imdb > 0.0 { item.ratings.imdb } else { item.ratings.tmdb };
    let named = |line: String| [line, item.name.clone()].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" · ");
    Title {
        id: item.item_id().into(), connection: item.connection_id().into(), series: if part { item.series_id.clone() } else { String::new() },
        name: if part && !item.series_name.is_empty() { item.series_name.clone() } else { item.name.clone() },
        kind: if item.is_movie() { Kind::Movie } else { Kind::Series }, years: years(item), rating: item.official_rating.clone(), length: runtime(item), score: one_decimal(score),
        quality: quality(item), overview: item.overview.clone(), episode: if episode { named(number(item.parent_index_number, item.index_number)) } else if season { item.name.clone() } else { String::new() },
        progress, left: if progress > 0.0 { crate::screens::tracks::left(&runtime(item), progress) } else { String::new() },
        unwatched: u32::try_from(item.user_state.unplayed_item_count).unwrap_or(0), watched: item.user_state.watched,
        poster: if part { art(POSTER, &[&pictures.series_primary, &pictures.parent_primary, &pictures.primary]) } else { art(POSTER, &[&pictures.primary]) },
        backdrop: art(BACKDROP, &[&pictures.backdrop, &pictures.series_thumb, &pictures.thumb]),
        still: if part { art(STILL, &[&pictures.thumb, &pictures.backdrop, &pictures.series_thumb, &pictures.parent_thumb]) } else { art(STILL, &[&pictures.thumb, &pictures.backdrop]) },
        logo: art(LOGO, &[&pictures.logo, &series_logo(item)]), own_rating: rating(item), favorite: item.user_state.favorite, in_watchlist: item.user_state.in_watchlist, not_interested: item.user_state.not_interested,
        offer: None, item: Some(Rc::new(item.clone())),
    }
}

/// Puts the old picture in place of the same one that is not here yet, or of none.
fn keep_picture(old: &mut Option<Art>, new: &mut Option<Art>) {
    if match (&*old, &*new) { (Some(Art::Remote(old)), Some(Art::Remote(new))) => old.source == new.source, (Some(_), None) => true, _ => false } { std::mem::swap(old, new); }
}

/// Keeps what was known and the new answer leaves out, and pictures that are already here.
fn renew(old: &mut Title, mut new: Title) {
    for (old, new) in [(&mut old.years, &mut new.years), (&mut old.rating, &mut new.rating), (&mut old.length, &mut new.length), (&mut old.score, &mut new.score), (&mut old.overview, &mut new.overview)] {
        if new.is_empty() { std::mem::swap(old, new); }
    }
    if new.quality.is_empty() { new.quality = std::mem::take(&mut old.quality); }
    for (old, new) in [(&mut old.poster, &mut new.poster), (&mut old.backdrop, &mut new.backdrop), (&mut old.still, &mut new.still), (&mut old.logo, &mut new.logo)] { keep_picture(old, new); }
    *old = new;
}

impl Library {
    /// Where this title is kept, with what the server says about it now.
    pub fn put(&mut self, item: &MediaItem) -> usize { self.keep(title(item)) }

    pub fn keep(&mut self, title: Title) -> usize {
        let key = format!("{}\n{}", title.connection, title.id);
        if let Some(&at) = self.known.get(&key) { renew(&mut self.titles[at], title); return at; }
        self.titles.push(title);
        self.known.insert(key, self.titles.len() - 1);
        self.titles.len() - 1
    }

    /// The same for something that says little about the title, so what is known stays.
    pub fn meet(&mut self, title: Title) -> usize {
        let Some(&at) = self.known.get(&format!("{}\n{}", title.connection, title.id)) else { return self.keep(title) };
        let old = &mut self.titles[at];
        for (old, new) in [(&mut old.name, title.name), (&mut old.years, title.years), (&mut old.overview, title.overview)] { if old.is_empty() { *old = new; } }
        for (old, new) in [(&mut old.poster, title.poster), (&mut old.backdrop, title.backdrop), (&mut old.logo, title.logo)] { if old.is_none() { *old = new; } }
        at
    }

    /// The same for what a title was the last time: anything known by now is newer.
    pub fn recall(&mut self, item: &MediaItem) -> usize {
        let title = title(item);
        match self.known.get(&format!("{}\n{}", title.connection, title.id)) { Some(&at) => at, None => self.keep(title) }
    }

    pub fn put_all(&mut self, items: &[MediaItem]) -> Vec<usize> {
        let mut all = Vec::with_capacity(items.len());
        for item in items { let at = self.put(item); if !all.contains(&at) { all.push(at); } }
        all
    }

    /// The series an episode's card belongs to, which may be unknown so far.
    pub fn series_of(&mut self, title: usize) -> usize {
        let part = &self.titles[title];
        if part.series.is_empty() { return title; }
        if let Some(&at) = self.known.get(&format!("{}\n{}", part.connection, part.series)) { return at; }
        let stub = Title { id: part.series.clone(), connection: part.connection.clone(), name: part.name.clone(), kind: Kind::Series, poster: part.poster.clone(), backdrop: part.backdrop.clone(), logo: part.logo.clone(), ..Title::default() };
        self.keep(stub)
    }

    pub fn put_person(&mut self, person: &bloom_models::Person) -> usize {
        let new = self::person(person);
        if let Some(at) = self.people.iter().position(|known| known.id == new.id && known.connection == new.connection && !new.id.is_empty()) {
            let old = &mut self.people[at];
            if !new.biography.is_empty() { old.biography = new.biography; }
            if !new.life.is_empty() { old.life = new.life; }
            if old.photo.is_none() { old.photo = new.photo; }
            return at;
        }
        self.people.push(new);
        self.people.len() - 1
    }

    pub fn put_cast(&mut self, people: &[bloom_models::Person]) -> Vec<(usize, String)> {
        people.iter().map(|person| (self.put_person(person), if person.role.is_empty() { person.kind.clone() } else { person.role.clone() })).collect()
    }

    pub fn put_collection(&mut self, collection: &bloom_models::MediaCollection) -> usize {
        let id = collection.collection_id();
        let mut new = Collection {
            id: id.into(), connection: collection.media.connection_id.clone(), kind: Some(collection.collection_kind), name: collection.name.clone(), overview: collection.overview.clone(), count: usize::try_from(collection.item_count.unwrap_or(0)).unwrap_or(0),
            poster: art(POSTER, &[&collection.artwork.primary, &collection.artwork.thumb]), backdrop: art(BACKDROP, &[&collection.artwork.backdrop, &collection.artwork.thumb]), items: Vec::new(),
        };
        if let Some(old) = self.collections.iter_mut().find(|known| known.id == id && known.connection == new.connection) {
            for (old, new) in [(&mut old.poster, &mut new.poster), (&mut old.backdrop, &mut new.backdrop)] { keep_picture(old, new); }
            new.items = std::mem::take(&mut old.items);
            *old = new;
            return self.collections.iter().position(|known| known.id == id && known.connection == collection.media.connection_id).unwrap_or(0);
        }
        self.collections.push(new);
        self.collections.len() - 1
    }
}

fn long_date(iso: &str) -> String { parse_calendar_date(iso).map(|day| day.strftime("%-d %B %Y").to_string()).unwrap_or_default() }

fn person(person: &bloom_models::Person) -> Person {
    let (born, died) = (long_date(&person.birth_date), long_date(&person.death_date));
    let mut life = Vec::new();
    match (born.is_empty(), person.birthplace.is_empty()) { (false, false) => life.push(format!("Born {born} in {}", person.birthplace)), (false, true) => life.push(format!("Born {born}")), (true, false) => life.push(format!("Born in {}", person.birthplace)), _ => {} }
    if !died.is_empty() { life.push(format!("Died {died}")); }
    Person { id: person.person_id().into(), connection: person.media.connection_id.clone(), name: person.name.clone(), photo: art(PHOTO, &[&person.artwork]), biography: person.overview.clone(), life: life.join("  ·  "), titles: Vec::new() }
}

pub fn season(item: &MediaItem) -> Season {
    let number = u32::try_from(item.index_number.unwrap_or(0)).unwrap_or(0);
    Season { id: item.item_id().into(), number, name: if item.name.is_empty() { format!("Season {number}") } else { item.name.clone() }, reading: Some(Reading::Busy), left: usize::try_from(item.user_state.unplayed_item_count).unwrap_or(0), ..Season::default() }
}

pub fn episode(library: &mut Library, item: &MediaItem) -> Episode {
    let card = title(item);
    Episode {
        id: card.id, number: u32::try_from(item.index_number.unwrap_or(0)).unwrap_or(0), name: item.name.clone(), overview: card.overview, length: card.length, date: item.premiere_date.clone(), watched: card.watched, progress: card.progress,
        still: art(STILL, &[&item.artwork.thumb, &item.artwork.primary, &item.artwork.backdrop]), favorite: card.favorite, score: card.score, media: Default::default(), people: library.put_cast(&item.people), item: card.item,
    }
}

/// Everything a title's own answer has for its page. Seasons and shelves come on their own.
pub fn detail(library: &mut Library, at: usize, item: &MediaItem) {
    let people = library.put_cast(&item.people);
    let mut scores: Vec<Score> = item.server_ratings.iter().filter_map(|rating| Score::of(&rating.into())).collect();
    if scores.is_empty() {
        let known = &item.ratings;
        let percent = |score: f64| if score > 0.0 { format!("{score:.0}%") } else { String::new() };
        scores = [("IMDb", one_decimal(known.imdb), known.imdb), ("TMDB", one_decimal(known.tmdb), known.tmdb), ("Rotten Tomatoes", percent(known.rotten_tomatoes_critic), known.rotten_tomatoes_critic), ("Audience", percent(known.rotten_tomatoes_audience), known.rotten_tomatoes_audience)]
            .into_iter().filter(|(_, score, _)| !score.is_empty()).map(|(name, score, value)| Score::new(name, score, value)).collect();
    }
    let backdrops = bloom_models::hero_backdrops::refs(&item.artwork, 8).into_iter().filter(|other| Some(other) != item.artwork.backdrop.as_ref())
        .map(|other| Backdrop { id: other.cache_key(), art: Art::Remote(Picture::new(other.with_width(BACKDROP.0 as i32), BACKDROP)) }).collect();
    let detail = library.details.entry(at).or_default();
    detail.whole = true;
    (detail.tagline, detail.genres, detail.people, detail.scores, detail.backdrops) = (item.tagline.clone(), item.genres.clone(), people, scores, backdrops);
    if let Some(airing) = &item.next_airing { detail.airs = airs(airing); }
    if let Some(extras) = &item.extras { detail.extras = extras.iter().map(extra).collect(); }
}

pub fn extra(extra: &bloom_models::Extra) -> media::Extra {
    use bloom_models::ExtraKind as From;
    use media::ExtraKind as To;
    let kind = match extra.extra_kind {
        From::Trailer => To::Trailer, From::Teaser => To::Teaser, From::Featurette => To::Featurette, From::Clip => To::Clip, From::BehindTheScenes => To::BehindTheScenes, From::Bloopers => To::Bloopers,
        From::DeletedScene => To::DeletedScene, From::Interview => To::Interview, From::Scene => To::Scene, From::Short => To::Short, From::Other => To::Other,
    };
    let pictures = &extra.artwork;
    media::Extra { id: extra.media.item_id.clone(), file: extra.file_id.clone(), name: extra.name.clone(), kind, seconds: extra.duration_ms as f64 / 1000.0, still: art(STILL, &[&pictures.thumb, &pictures.primary, &pictures.backdrop]) }
}

// Airings

/// The day and, when known, the time on the viewer's clock.
fn when(airing: &bloom_models::Airing) -> Option<(jiff::civil::Date, String)> {
    let local = parse_instant(&airing.air_at).map(|at| at.to_zoned(jiff::tz::TimeZone::system()));
    // Some servers know only the hour on the clock of whoever airs it.
    match local { Some(at) => Some((at.date(), at.strftime("%H:%M").to_string())), None => Some((parse_calendar_date(&airing.air_date)?, airing.air_time.get(..5).unwrap_or_default().to_owned())) }
}

/// "S2 E5 airs Thu, Jan 8".
pub fn airs(airing: &bloom_models::Airing) -> String {
    let Some((day, _)) = when(airing) else { return String::new() };
    let name = match number(airing.season_number, airing.episode_number) { name if name.is_empty() => "Next episode".into(), name => name };
    format!("{name} airs {}", day.strftime("%a, %b %-d"))
}

pub fn calendar(library: &mut Library, airings: &[bloom_models::Airing]) -> Vec<library::Day> {
    let mut days: Vec<library::Day> = Vec::new();
    for airing in airings {
        let Some((date, time)) = when(airing) else { continue };
        let title = library.meet(Title {
            id: airing.series_id.clone(), connection: airing.connection_id.clone(), name: airing.series_name.clone(), kind: Kind::Series,
            poster: art(POSTER, &[&airing.artwork.series_primary, &airing.artwork.primary]), backdrop: art(BACKDROP, &[&airing.artwork.backdrop]), ..Title::default()
        });
        let badge = airing.badges.iter().filter_map(|badge| match badge { AiringBadge::SeriesPremiere => Some("Series premiere"), AiringBadge::SeasonPremiere => Some("Season premiere"), AiringBadge::Finale => Some("Finale"), _ => None }).collect::<Vec<_>>().join(", ");
        let number = match (airing.season_number, airing.episode_number) { (Some(season), None) => format!("Season {season}"), (season, episode) => number(season, episode) };
        let new = Airing { id: if airing.item_id.is_empty() { format!("{}-{number}", airing.series_id) } else { airing.item_id.clone() }, title, episode: airing.episode_title.clone(), number, time, badge, watched: airing.watched };
        match days.iter_mut().find(|day| day.date == date) { Some(day) => day.airings.push(new), None => days.push(library::Day { date, airings: vec![new] }) }
    }
    days.sort_by_key(|day| day.date);
    days
}

// Files

fn language(tag: &str) -> String {
    match bloom_policy::language::normalize_language(tag).as_str() { "" | "und" => String::new(), code => bloom_models::language::english_name(code).map_or_else(|| code.to_uppercase(), str::to_owned) }
}

fn channels(stream: &MediaStream) -> String {
    match stream.channels { 0 => String::new(), 1 => "mono".into(), 2 => "stereo".into(), 6 => "5.1".into(), 7 => "6.1".into(), 8 => "7.1".into(), n => format!("{n} channels") }
}

pub fn track(stream: &MediaStream, audio: bool) -> Track {
    let codec = match stream.codec.to_lowercase().as_str() {
        "eac3" => "E-AC-3".into(), "ac3" => "AC-3".into(), "truehd" => "TrueHD".into(), "dts" if stream.dts_x => "DTS:X".into(), "dts" if stream.profile.contains("MA") => "DTS-HD MA".into(), "opus" => "Opus".into(),
        "subrip" | "srt" => "SRT".into(), "hdmv_pgs_subtitle" | "pgssub" | "pgs" => "PGS".into(), "mov_text" => "Text".into(), other => other.to_uppercase(),
    };
    let name = Some(language(&stream.language)).filter(|name| !name.is_empty()).unwrap_or_else(|| if stream.title.is_empty() { "Unknown".into() } else { stream.title.clone() });
    let said = |word: &str| stream.title.to_lowercase().contains(word);
    let mut notes = Vec::new();
    if said("commentary") { notes.push("commentary"); }
    if stream.is_forced || said("forced") { notes.push("forced"); }
    if stream.is_hearing_impaired || said("sdh") { notes.push("hearing impaired"); }
    let name = notes.iter().fold(name, |name, note| format!("{name}, {note}"));
    let detail = if audio { [codec, if stream.atmos { "Atmos".into() } else { String::new() }, channels(stream)].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" ") }
        else if stream.is_external { format!("{codec} · external") } else { codec };
    Track { name, detail }
}

/// Tracks that look alike get their own titles, or a number.
pub fn tell_apart<'a>(tracks: &mut [Track], titles: impl Iterator<Item = &'a str>) {
    let titles: Vec<&str> = titles.collect();
    let before = tracks.to_vec();
    let twins = |of: &Track, all: &[Track]| all.iter().filter(|other| *other == of).count() > 1;
    let add = |track: &mut Track, text: &str| { if !track.detail.is_empty() { track.detail.push_str(" · "); } track.detail.push_str(text); };
    for (at, track) in tracks.iter_mut().enumerate() {
        if twins(&before[at], &before) && let Some(title) = titles.get(at).filter(|title| !title.is_empty() && **title != before[at].name) { add(track, title); }
    }
    let named = tracks.to_vec();
    for (at, track) in tracks.iter_mut().enumerate() { if twins(&named[at], &named) { add(track, &format!("Track {}", at + 1)); } }
}

fn size(bytes: i64) -> String {
    match bytes as f64 / 1e9 { gb if gb >= 10.0 => format!("{gb:.0} GB"), gb if gb >= 1.0 => format!("{gb:.1} GB"), gb if gb > 0.0 => format!("{:.0} MB", gb * 1000.0), _ => String::new() }
}

fn default_track(selection: &TrackSelection) -> DefaultTrack<'_> {
    match selection {
        TrackSelection::ServerDefault => DefaultTrack::Server, TrackSelection::FileDefault => DefaultTrack::File, TrackSelection::Off => DefaultTrack::Off, TrackSelection::Forced => DefaultTrack::Forced,
        TrackSelection::Language(tag) => DefaultTrack::Language(tag),
    }
}

/// One file, with the tracks that play unless someone picks others.
pub fn version(source: &MediaSource, config: &Config) -> Version {
    let video = source.video_streams().next();
    let height = video.map_or(0, |video| match (video.width, video.height) { (w, _) if w >= 3000 => 2160, (w, _) if w >= 1800 => 1080, (w, h) if w >= 1200 && h > 0 => 720, (_, h) => h });
    let kind = HdrKind::of(source);
    let line = match height { 2160 => "4K".into(), 0 => String::new(), h => format!("{h}p") };
    let range = match video {
        _ if kind.is_dolby_vision() => "Dolby Vision".into(),
        Some(video) if kind.is_hdr() => Some(dynamic_range(&video.video_range_type)).filter(|name| !name.is_empty()).unwrap_or_else(|| "HDR".into()),
        _ => String::new(),
    };
    let (audio, subtitles): (Vec<_>, Vec<_>) = (source.audio_streams().collect(), source.media_streams.iter().filter(|stream| stream.kind == bloom_models::MediaStreamKind::Subtitle).collect());
    let mut quality: Vec<String> = [line, range].into_iter().filter(|chip| !chip.is_empty()).collect();
    let name = if quality.is_empty() { source.name.clone() } else { quality.join(" · ") };
    if audio.iter().any(|stream| stream.atmos) { quality.push("Atmos".into()); }
    let (audio_default, subtitle_default) = (config.default_audio_track(), config.default_subtitle_track());
    let chosen = resolve_tracks(source, &TrackRequest { default_audio: default_track(&audio_default), default_subtitle: default_track(&subtitle_default), ignore_server_preferences: !config.use_server_track_preferences(), ..TrackRequest::default() });
    let tracks = |streams: &[&MediaStream], audio: bool| {
        let mut all: Vec<Track> = streams.iter().map(|stream| track(stream, audio)).collect();
        tell_apart(&mut all, streams.iter().map(|stream| stream.title.as_str()));
        all
    };
    let place = |streams: &[&MediaStream], index: Option<i32>| index.and_then(|index| streams.iter().position(|stream| stream.index == index));
    Version {
        id: source.id.clone(), source: Some(std::sync::Arc::new(source.clone())), name, detail: [source.container.to_uppercase(), size(source.size)].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" · "),
        quality, height: u32::try_from(height).unwrap_or(0), hdr: kind.is_hdr(), bytes: u64::try_from(source.size).unwrap_or(0),
        audio: tracks(&audio, true), subtitles: tracks(&subtitles, false),
        audio_ids: audio.iter().map(|stream| stream.index).collect(), subtitle_ids: subtitles.iter().map(|stream| stream.index).collect(),
        audio_at: place(&audio, chosen.audio.index).unwrap_or(0), subtitle_at: place(&subtitles, chosen.subtitle.index),
    }
}

/// Files that look the same are told apart by their own names.
pub fn versions(sources: &[MediaSource], config: &Config) -> Vec<Version> {
    let sources = bloom_policy::versions::first_part_versions(sources);
    let mut all: Vec<Version> = sources.iter().map(|source| version(source, config)).collect();
    let names: Vec<String> = all.iter().map(|version| version.name.clone()).collect();
    for (version, source) in all.iter_mut().zip(sources) {
        if names.iter().filter(|name| **name == version.name).count() > 1 && !source.name.is_empty() { version.name = format!("{} · {}", version.name, source.name); }
    }
    all
}

pub fn chapter(chapter: &bloom_models::playback::Chapter) -> Chapter {
    Chapter { name: chapter.name.clone(), start: chapter.start_ms as f64 / 1000.0, still: art(STILL, &[&chapter.artwork]) }
}

pub fn is_shown(item: &MediaItem) -> bool { matches!(item.media_type, MediaType::Movie | MediaType::Series | MediaType::Season | MediaType::Episode) && !item.item_id().is_empty() }

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn twins_among_tracks_are_told_apart() {
        let one = |name: &str| Track { name: name.into(), detail: "AC-3 5.1".into() };
        let mut tracks = vec![one("English"), one("English"), one("English"), one("French")];
        tell_apart(&mut tracks, ["", "Director's cut", "", ""].into_iter());
        let details: Vec<&str> = tracks.iter().map(|track| track.detail.as_str()).collect();
        assert_eq!(details, ["AC-3 5.1 · Track 1", "AC-3 5.1 · Director's cut", "AC-3 5.1 · Track 3", "AC-3 5.1"]);
    }
}
