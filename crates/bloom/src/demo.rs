//! Bloom without a server: `--test-mode`, screenshots and most tests. The functions in
//! [`crate::live`] that a screen asks come here when there is no [`crate::live::Live`], so the
//! screens are the same in both.

mod library;

use crate::app::{Bloom, Page, is_library};
use crate::id::Id;
use crate::library::{Kind, Library, Row, Season, Target, Title, minutes, pixels, sort_name};
use crate::live::pages::PAGE;
use crate::media::{Stream, Track};
use crate::screens::account::{Device, Devices, History, Taste, Watched};
use crate::screens::actions::{From, Pool};
use crate::screens::grid::{self, Found, Query};
use crate::screens::onboarding::{self, ServerKind};
use crate::screens::player::{self, Chapter, Command, File, Looking, Overlay, Player, Playing, Segment, SegmentKind, Timing};
use crate::screens::request::{self, Options};
use crate::screens::session::Space;
use crate::screens::{after, home, search};
use bloom_config::config::{SleepTimer, UpdateChannel};
use bloom_models::provider::{ProviderCatalogTriState as TriState, ResolutionFilter, SeriesStatusFilter};
use bloom_models::requests::{BrowseSort, RequestBackend};
use bloom_models::{LibrarySort, SubtitleSearchResult};
use bloom_profiles::{ConnectionSummary, MemberSummary, SpaceSummary, WorkspaceState};
use bloom_updates::{InstallEligibility, Known, UpdateState};
use rune::Tx;
use std::collections::BTreeSet;

#[cfg(test)]
pub use library::invented;

/// Puts a library and an account in place of what a server would say.
pub fn dress(s: &mut Bloom) {
    s.library = library::load();
    // It takes requests, and knows premieres and finales.
    (s.offers.backend, s.upcoming_filters) = (Some(RequestBackend::Silo), true);
    find_servers(s);
    let owned: Vec<Id<Title>> = s.library.titles.iter().filter(|t| t.offer.is_none() && t.poster.is_some()).map(|t| t.id).collect();
    let seen = |at: &&Id<Title>| { let t = &s.library.titles[**at]; t.watched || t.progress > 0.0 || !t.episode.is_empty() };
    let items = owned.iter().filter(seen).chain(owned.iter().skip(5).step_by(3)).take(40).map(|&title| Watched { title, episode: s.library.titles[title].episode.clone() }).collect();
    s.history = History { items, more: true, removable: true, ..History::default() };
    let device = |id: &str, name: &str, detail: &str, current| Device { id: id.into(), name: name.into(), detail: detail.into(), current };
    s.devices = Devices { can_revoke: true, all_at_once: true, known: None, list: vec![
        device("this", "Living room", "Bloom · Active now", true), device("phone", "Phone", "Silo for Android · Active 2 hours ago", false),
        device("web", "Firefox on Linux", "Silo web · Active yesterday", false), device("old", "Bedroom TV", "Bloom · Active 3 weeks ago", false),
    ] };
    s.spaces = [("living", "Living room", "Jellyfin and Silo"), ("kids", "Kids", "Jellyfin")].map(|(id, name, sources)| Space { id: id.into(), name: name.into(), sources: sources.into() }).into();
    s.taste = Taste { items: owned, ..Taste::default() };
    home::read(s);
}

// Pages

pub fn load(s: &mut Bloom, page: Page) {
    match page {
        Page::Home => home::read(s),
        Page::Browse(..) => browse(s),
        _ if is_library(page) => library(s),
        _ => {}
    }
}

/// The titles of a library, looked for among those at hand.
pub fn library(s: &mut Bloom) {
    let place = grid::place(&s.library, s.page);
    s.grid.found = local(&s.library, s.page, &s.grid.query);
    s.grid.answer = s.next_list();
    s.grid.asked = (0..=s.grid.found.items.len() / PAGE).collect();
    let members = grid::members(&s.library, s.page);
    let words = |of: &dyn Fn(Id<Title>) -> Vec<String>| members.iter().flat_map(|&at| of(at)).collect::<BTreeSet<_>>().into_iter().collect::<Vec<_>>();
    s.grid.words = [words(&|at| s.library.details.get(&at).map(|d| d.genres.clone()).unwrap_or_default()), Vec::new(), Vec::new()];
    // A saved library has no shelves of its own, so they are made from its genres.
    s.grid.shelves = if place.single { s.grid.words[0].iter().filter_map(|genre| {
        let items: Vec<Id<Title>> = members.iter().copied().filter(|at| s.library.details.get(at).is_some_and(|d| d.genres.contains(genre))).collect();
        (items.len() > 2).then(|| Row { id: genre.to_lowercase().replace(' ', "-"), title: genre.clone(), landscape: false, items })
    }).collect() } else { Vec::new() };
    s.grid.collections = if place.single { s.library.collections.ids().collect() } else { Vec::new() };
}

fn local(library: &Library, page: Page, query: &Query) -> Found {
    let titles = &library.titles;
    let year = |at: Id<Title>| titles[at].years.get(..4).and_then(|year| year.parse::<i32>().ok());
    let score = |at: Id<Title>| titles[at].score.parse::<f32>().unwrap_or(0.0);
    let is = |wanted: TriState, on: bool| match wanted { TriState::Any => true, TriState::Yes => on, TriState::No => !on };
    let needle = query.search.to_lowercase();
    let mut items = grid::members(library, page);
    items.retain(|&at| {
        let t = &titles[at];
        t.name.to_lowercase().contains(&needle) && is(query.watched, t.watched) && is(query.favorite, t.favorite) && score(at) >= query.rating as f32 / 2.0
            && query.years.is_none_or(|(from, to)| year(at).is_some_and(|year| (from..=to).contains(&year)))
            && query.resolution.is_none_or(|wanted| t.quality.iter().any(|q| q == "4K" || wanted == ResolutionFilter::Hd && q.contains("1080")))
            && query.status.is_none_or(|wanted| t.years.ends_with("Present") == (wanted == SeriesStatusFilter::Continuing))
            && (query.picked[0].is_empty() || library.details.get(&at).is_some_and(|d| d.genres.iter().any(|genre| query.picked[0].contains(genre))))
    });
    match query.sort {
        LibrarySort::Year | LibrarySort::ReleaseDate => items.sort_by_key(|&at| year(at)),
        LibrarySort::Rating => items.sort_by(|&a, &b| score(a).total_cmp(&score(b))),
        LibrarySort::Random => items.sort_by_key(|&at| titles.place(at).wrapping_mul(2_654_435_761) % 1009),
        _ => items.sort_by_cached_key(|&at| sort_name(&titles[at].name)),
    }
    if query.is_descending() { items.reverse(); }
    let mut letters: Vec<(char, usize)> = Vec::new();
    if matches!(query.sort, LibrarySort::Title | LibrarySort::LibraryOrder) {
        for (at, &item) in items.iter().enumerate() {
            let letter = sort_name(&titles[item].name).chars().next().filter(char::is_ascii_alphabetic).map_or('#', |c| c.to_ascii_uppercase());
            if !letters.iter().any(|known| known.0 == letter) { letters.push((letter, at)); }
        }
    }
    Found { items: items.into_iter().map(Some).collect(), letters }
}

pub fn search(s: &mut Bloom, term: &str) {
    let words: Vec<String> = term.to_lowercase().split_whitespace().map(str::to_owned).collect();
    let library = &s.library;
    let matches = |name: &str| { let name = name.to_lowercase(); !words.is_empty() && words.iter().all(|word| name.contains(word.as_str())) };
    let titles = |keep: &dyn Fn(&Title) -> bool| library.titles.iter().filter(|t| keep(t) && matches(&t.name)).map(|t| t.id).collect();
    s.search.found = search::Found {
        shows: titles(&|t| t.offer.is_none() && t.kind == Kind::Series), movies: titles(&|t| t.offer.is_none() && t.kind == Kind::Movie),
        offers: titles(&|t| t.offer.is_some()), people: library.people.iter().filter(|person| matches(&person.name)).map(|person| person.id).collect(),
    };
}

pub fn browse(s: &mut Bloom) {
    let Page::Browse(shelf, brand) = s.page else { return };
    let Some(brand) = s.library.discover.iter().find(|one| one.id == shelf).and_then(|shelf| shelf.brands.iter().find(|one| one.id == brand)) else { return };
    let kind = if brand.series.is_some() && (brand.movies.is_none() || s.browse.series) { Kind::Series } else { Kind::Movie };
    let titles = &s.library.titles;
    let mut items: Vec<Id<Title>> = titles.iter().filter(|t| t.offer.is_some() && t.kind == kind).map(|t| t.id).collect();
    if s.browse.sort == BrowseSort::ReleaseDate { items.sort_by(|&a, &b| titles[b].years.cmp(&titles[a].years)); }
    s.browse.items = items;
}

// Requests

pub fn prepare_request(s: &mut Bloom, tx: &mut Tx) {
    let Some(title) = s.request.as_ref().map(|request| request.title) else { return };
    let series = s.library.titles[title].kind == Kind::Series;
    let asked = s.library.titles[title].offer.as_ref().is_some_and(|offer| !offer.status.is_empty());
    let options = Options {
        seasons: if series { vec![2, 3] } else { Vec::new() }, covered: if series { vec![1] } else { Vec::new() }, only_missing: true, watchlist: Some(false), following: asked.then_some(false),
        refused: asked.then(|| "This title has already been requested.".to_owned()), ..Options::default()
    };
    if let Some(request) = &mut s.request { request.options = Some(options); }
    request::ready(s, tx);
}

pub fn send_request(s: &mut Bloom, tx: &mut Tx) {
    let Some(title) = s.request.as_ref().map(|request| request.title) else { return };
    if let Some(offer) = &mut s.library.titles[title].offer { offer.status = "Pending".into(); }
    request::close(s, tx);
    s.toast("Request sent. It's waiting for approval.", tx);
}

// Accounts

/// What answers on the network.
pub fn find_servers(s: &mut Bloom) {
    let found = |name: &str, shown: &str, kind| onboarding::Found { name: name.into(), address: format!("http://{shown}"), kind, shown: shown.into(), saved: false };
    if let Some(setup) = &mut s.onboarding { setup.found = vec![found("Living room", "192.168.1.20:8096", ServerKind::Jellyfin), found("Attic", "192.168.1.31:7000", ServerKind::Silo)]; }
}

pub fn switch(s: &mut Bloom, space: &str, tx: &mut Tx) {
    let Some(at) = s.spaces.iter().position(|known| known.id == space) else { return };
    s.space = at;
    let said = format!("Switched to {}", s.spaces[at].name);
    s.toast(&said, tx);
}

/// Two servers in one space, and one of them alone in another.
pub fn workspace() -> WorkspaceState {
    let account = |id: &str, name: &str, server: &str, kind: &'static str, live| ConnectionSummary {
        connection_id: id.into(), label: format!("{name} · {server}"), account_label: name.into(), server_label: server.into(), provider_name: kind, base_url: format!("https://{server}"), live,
    };
    let source = |id: &str, connection: &ConnectionSummary, is_default| MemberSummary { member: bloom_profiles::Member { id: id.into(), ..bloom_profiles::Member::new(connection.connection_id.as_str()) }, label: connection.label.clone(), is_default, connection: connection.clone() };
    let connections = vec![account("c1", "lina", "media.home.arpa", "Jellyfin", true), account("c2", "lina", "silo.home.arpa", "Silo", false), account("c3", "kids", "media.home.arpa", "Jellyfin", false)];
    let both = vec![source("m1", &connections[0], true), source("m2", &connections[1], false)];
    let one = vec![source("m3", &connections[2], true)];
    WorkspaceState {
        spaces: vec![
            SpaceSummary { id: "s1".into(), name: "Living room".into(), merged: true, active: true, members: both, summary: String::new(), detail: "2 sources: lina · media.home.arpa, lina · silo.home.arpa".into() },
            SpaceSummary { id: "s2".into(), name: "Kids".into(), merged: false, active: false, members: one, summary: String::new(), detail: "kids · media.home.arpa".into() },
        ],
        connections, active_space_id: "s1".into(), active_space_name: "Living room".into(), merged: false, active_connection_id: "c1".into(), switching: false, adding: false,
    }
}

/// A version that can be installed.
pub fn update() -> UpdateState {
    use bloom_updates::{Asset, Manifest};
    let asset = |name: &str| Asset { url: format!("https://github.com/crowquillx/Bloom/releases/download/v2.0.0/{name}"), filename: name.into(), sha256: String::new() };
    UpdateState {
        show_startup_popup: true,
        known: Known::Newer(Box::new(Manifest { version: "2.0.0".into(), notes: "Everything is new.".into(), installer: asset("Bloom-Setup.exe"), portable: asset("Bloom.zip"), ..Manifest::default() })),
        ..UpdateState::new(UpdateChannel::Stable, InstallEligibility::Supported)
    }
}

// Playback

pub fn play(s: &mut Bloom, what: Target, from: From, version: Option<usize>, tx: &mut Tx) {
    let mut opened = player(s, what.title);
    let playing = &mut opened.playing;
    let title = &s.library.titles[what.title];
    let (mut progress, mut length) = (title.progress, title.length.as_str());
    if let Some((season, episode)) = s.library.episode(what) {
        (progress, length) = (episode.progress, &episode.length);
        playing.line = format!("{} · {}", crate::screens::after::label(season.number, episode), episode.name);
    } else { playing.line.clear(); }
    if let Some(minutes) = minutes(length) { playing.duration = f64::from(minutes) * 60.0; }
    // The invented credits belong to the invented length.
    playing.segments.retain(|segment| segment.kind == player::SegmentKind::Intro);
    playing.position = match from { From::Resume => playing.duration * f64::from(progress), From::Start => 0.0, From::At(at) => at }.min(playing.duration - 1.0).max(0.0);
    playing.buffered = playing.position + 120.0;
    if let Some(media) = s.library.media(what).filter(|media| !media.chapters.is_empty()) {
        playing.chapters = media.chapters.iter().map(|chapter| player::Chapter { name: chapter.name.clone(), start: chapter.start, still: None }).collect();
    }
    if let Some(picked) = s.library.picked(what, s.config.version_preference()) {
        let versions = &s.library.media(what).map(|media| &media.versions[..]).unwrap_or_default();
        playing.versions = versions.iter().map(|version| player::File { id: version.id.clone(), name: version.name.clone() }).collect();
        playing.version_at = version.unwrap_or(picked.at);
        (playing.audio, playing.audio_at) = (picked.version.audio.clone(), picked.audio);
        (playing.subtitles, playing.subtitle_at) = (picked.version.subtitles.clone(), picked.subtitle);
    }
    s.player = Some(opened);
    s.open(Page::Player, tx);
    player::show(s, false, tx);
}

/// A trailer or another extra.
pub fn play_extra(s: &mut Bloom, title: Id<Title>, extra: usize, tx: &mut Tx) {
    let Some((name, seconds)) = s.library.details.get(&title).and_then(|detail| detail.extras.get(extra)).map(|extra| (extra.title().to_owned(), extra.seconds)) else { return };
    let mut opened = player(s, title);
    let playing = &mut opened.playing;
    (playing.extra, playing.line, playing.position, playing.buffered, playing.has_next) = (true, name, 0.0, 30.0, false);
    if seconds > 0.0 { playing.duration = seconds; }
    (playing.chapters, playing.segments, playing.versions) = (Vec::new(), Vec::new(), Vec::new());
    s.player = Some(opened);
    s.open(Page::Player, tx);
    player::show(s, false, tx);
}

pub fn shuffle(s: &mut Bloom, pool: Pool, tx: &mut Tx) {
    let library = &s.library;
    // Specials do not come up when a whole series is shuffled.
    let of = |title: Id<Title>, season: &Season| { let id = season.id; season.episodes.iter().map(move |episode| Target { title, episode: Some((id, episode.id)) }).collect::<Vec<_>>() };
    let episodes = |title: Id<Title>| library.details.get(&title).into_iter().flat_map(|detail| &detail.seasons).filter(|season| season.number > 0).flat_map(|season| of(title, season)).collect::<Vec<_>>();
    let all = match pool {
        Pool::Series(title) => episodes(title),
        Pool::Season(title, season) => library.details.get(&title).and_then(|detail| detail.season(season)).map(|season| of(title, season)).unwrap_or_default(),
        Pool::Library(_) => s.grid.found.items.iter().flatten().map(|&title| Target::of(library, title)).collect(),
        Pool::Collection(at) => library.collections.get(at).into_iter().flat_map(|collection| &collection.items).flat_map(|&title| if library.titles[title].kind == Kind::Movie { vec![Target { title, episode: None }] } else { episodes(title) }).collect(),
    };
    if all.is_empty() { return s.toast("There is nothing to shuffle here", tx); }
    let pick = jiff::Timestamp::now().subsec_nanosecond().unsigned_abs() as usize / 1000 % all.len();
    play(s, all[pick], From::Start, None, tx);
    if let Some(player) = &mut s.player { player.playing.shuffling = true; }
}

/// Something to look at without a server: an episode partway through.
pub fn player(app: &Bloom, title: Id<Title>) -> Player {
    let detail = app.library.details.get(&title);
    let season = detail.and_then(crate::library::Detail::opening_season);
    let episode = season.and_then(|season| season.episodes.first());
    let line = season.zip(episode).map_or_else(String::new, |(season, episode)| format!("S{} E{} · {}", season.number, episode.number, episode.name));
    let track = |name: &str, detail: &str| Stream { track: Track { name: name.into(), detail: detail.into() }, index: 0 };
    let duration = 1445.0;
    let names = ["Prologue", "Opening", "Part A", "Part B", "Ending", "Preview"];
    let starts = [0.0, 62.0, 152.0, 702.0, 1310.0, 1400.0];
    Player {
        playing: Playing {
            title, line, position: 768.0, duration, buffered: 960.0, paused: false, waiting: None, volume: 100, muted: false,
            chapters: names.iter().zip(starts).map(|(name, start)| Chapter { name: (*name).into(), start, still: None }).collect(),
            segments: vec![Segment { kind: SegmentKind::Intro, start: 62.0, end: 152.0 }, Segment { kind: SegmentKind::Credits, start: 1310.0, end: 1400.0 }],
            audio: vec![track("Japanese", "FLAC 5.1"), track("English", "E-AC-3 5.1"), track("Commentary", "AAC stereo")], audio_at: 0,
            subtitles: vec![track("English", "ASS"), track("English, signs", "ASS, forced"), track("Spanish", "SRT")], subtitle_at: Some(0),
            versions: ["4K · Dolby Vision", "1080p"].map(|name| File { id: String::new(), name: name.into() }).into(), version_at: 0, subtitle_delay: 0, timing: Timing { available: true, status: "Your server listens to the speech and works out the timing".into(), ..Timing::default() }, can_search: true,
            sleep: SleepTimer::Off, sleep_left: String::new(), has_previous: false, has_next: true, shuffling: false, extra: false, stats: false, deband: false,
            previews: season.map(|season| season.episodes.iter().filter_map(|episode| pixels(&episode.still).cloned()).collect()).unwrap_or_default(),
            started: true, ..Playing::default()
        },
        overlay: Overlay::default(),
    }
}

/// Changes what is shown, as nothing plays.
pub fn send(s: &mut Bloom, command: Command) {
    let Some(player) = &mut s.player else { return };
    let p = &mut player.playing;
    match command {
        Command::TogglePause => p.paused ^= true,
        Command::SeekBy(by) => p.position = (p.position + by).clamp(0.0, p.duration),
        Command::SeekTo(to) => p.position = to.clamp(0.0, p.duration),
        Command::Chapter(by) => {
            // Back from well inside a chapter goes to its start, as on a disc.
            let at = p.chapter();
            let inside = by < 0 && p.chapters.get(at).is_some_and(|chapter| p.position - chapter.start > 3.0);
            let to = if inside { at } else { at.saturating_add_signed(by) };
            if let Some(chapter) = p.chapters.get(to) { p.position = chapter.start; }
        }
        Command::Skip => if let Some(end) = p.segment().map(|segment| segment.end) { p.position = end; },
        Command::Volume(to) => (p.volume, p.muted) = (to.clamp(0, 200), false),
        Command::VolumeBy(by) => (p.volume, p.muted) = ((p.volume + by).clamp(0, 200), false),
        Command::ToggleMute => p.muted ^= true,
        Command::Audio(at) => p.audio_at = at,
        Command::Subtitle(at) => p.subtitle_at = at,
        Command::Version(at) => p.version_at = at,
        Command::SubtitleDelay(ms) => p.subtitle_delay = ms,
        Command::Sleep(timer) => p.sleep = timer,
        Command::CycleAudio => p.audio_at = (p.audio_at + 1) % p.audio.len().max(1),
        Command::CycleSubtitle => p.subtitle_at = match p.subtitle_at { None => (!p.subtitles.is_empty()).then_some(0), Some(at) if at + 1 < p.subtitles.len() => Some(at + 1), Some(_) => None },
        Command::ToggleStats => p.stats ^= true,
        Command::ToggleDeband => p.deband ^= true,
        Command::CycleSleep | Command::Next | Command::Previous | Command::Sync | Command::ResetTiming | Command::ToggleStyled | Command::StatsOnce | Command::StatsPage(_) | Command::Retry => {}
    }
}

/// The end of the picture: Up Next or its like takes over.
pub fn poll(s: &mut Bloom, tx: &mut Tx) -> bool {
    if s.page != Page::Player { return false; }
    let Some(player) = s.player.as_ref().filter(|player| player.playing.position >= player.playing.duration) else { return false };
    let title = player.playing.title;
    if player.playing.extra { player::leave(s, tx); return true; }
    after::open(s, title, false, tx);
    true
}

/// What a search finds without a server.
pub fn search_subtitles(s: &mut Bloom) {
    let Some(player) = &mut s.player else { return };
    let search = &mut player.playing.search;
    let result = |id: &str, title: &str, format: &str, score, downloads| SubtitleSearchResult { id: id.into(), title: title.into(), provider: "OpenSubtitles".into(), format: format.into(), score, downloads, language: search.language.into(), ..Default::default() };
    let results = vec![
        SubtitleSearchResult { hash_match: true, ..result("1", "S01E01.2160p.WEB-DL.DV.H.265", "srt", 9.4, 48_210) }, SubtitleSearchResult { hearing_impaired: true, ..result("2", "S01E01.1080p.BluRay.x264", "srt", 8.1, 12_904) },
        result("3", "S01E01.1080p.WEB.H264", "ass", 7.7, 3_051), SubtitleSearchResult { machine_translated: true, ..result("4", "S01E01.720p.HDTV", "srt", 3.2, 118) },
    ];
    (search.results, search.state) = (results, Looking::Done);
}
