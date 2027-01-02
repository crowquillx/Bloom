//! Real playback: the player, theme songs and the screensaver's clock, and how what they say shows
//! on screen.

use super::server::Server;
use super::{Post, Reader, WAKE, World, convert, pages, subtitles};
use crate::app::{Bloom, Page, Visit, is_library};
use crate::demo;
use crate::id::Id;
use crate::library::{Kind, Library, Target, Title};
use crate::media::{Stream, streams};
use crate::screens::actions::{From, Pool};
use crate::screens::player::{self, Chapter, Command, File, Playing, Segment, SegmentKind};
use crate::screens::{after, saver};
use crate::ui::menu::{At, Item, Menu};
use bloom_config::track_preferences::{TitleKind, TrackPreferences};
use bloom_config::Config;
use bloom_services::SubtitleAppearanceSync;
use bloom_models::{MediaItem, MediaSegmentType, MediaSource, MediaStream, MediaStreamKind, ShuffleScope, ShuffleScopeKind};
use bloom_mpv::audio::{AudioOptions, AudioOutputService, AudioSettings};
use bloom_mpv::seek_preview::{LocalSeekPreview, SeekPreviewOptions};
use bloom_mpv::trickplay::TrickplayProcessor;
use bloom_mpv::{BackendOptions, DisplayManager, DisplayOptions, VideoOutput, Viewport};
use bloom_player::pointer::PointerPresence;
use bloom_player::screensaver::{Screensaver, ScreensaverDebug};
use bloom_player::state::{Overlay, TrackOption};
use bloom_player::theme_song::{MpvThemeAudio, ThemeSongPlayer};
use bloom_player::ui_sound::UiSounds;
use bloom_player::{PlaybackRequest, PlaybackState, Player, PlayerEvent, PlayerOptions, PlayerState, PreviewFrame, worker_threads};
use bloom_policy::completion::ContentKind;
use bloom_policy::sleep_timer::SleepTimer as Timer;
use bloom_policy::tracks::TrackKind;
use bloom_rt::Executor;
use rune::{Pixels, Tx};
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub struct Engine {
    pub player: Player,
    pub themes: ThemeSongPlayer,
    sounds: Arc<UiSounds>,
    pub saver: Screensaver,
    pub presence: PointerPresence,
    server: Arc<Server>,
    /// The version of the player's state on screen.
    shown: u64,
    was_active: bool,
    /// The series whose theme plays or was looked for.
    singing: Option<Id<Title>>,
    /// The version question that is open.
    asking: Option<u64>,
    frames: RefCell<Frames>,
    /// What embedded mpv draws, on Linux.
    video: Option<Pixels>,
    drawn: u64,
    /// How far mpv's subtitles are out of the controls' way, in percent of the height.
    lift: i32,
    pub subtitles: subtitles::Subtitles,
}

/// What has to be finished before Bloom is gone.
pub struct Quit { players: Option<(Player, ThemeSongPlayer, Arc<UiSounds>)>, reader: Reader, looks: SubtitleAppearanceSync, updates: bloom_updates::Updates, config: Config }

pub static QUIT: Mutex<Option<Quit>> = Mutex::new(None);

/// From here on there is something to finish, whether or not a player ever starts.
pub fn at_quit(reader: &Reader, looks: SubtitleAppearanceSync, updates: bloom_updates::Updates, config: &Config) {
    if let Ok(mut quit) = QUIT.lock() { *quit = Some(Quit { players: None, reader: reader.clone(), looks, updates, config: config.clone() }); }
}

/// Tells the server where playback stopped, puts the display back and saves everything.
pub fn quit() {
    let Some(quit) = QUIT.lock().ok().and_then(|mut quit| quit.take()) else { return };
    quit.updates.cancel();
    quit.looks.flush_pending_write();
    if let Some((player, themes, sounds)) = quit.players {
        themes.stop();
        sounds.stop();
        player.shutdown(Duration::from_secs(6));
    }
    quit.reader.playback.finish_reports(Duration::from_secs(3));
    quit.reader.auth.flush_credentials(Duration::from_secs(2));
    quit.config.flush();
}

impl Engine {
    pub fn start(config: &Config, world: &World, reader: &Reader, post: &Post) -> std::io::Result<Self> {
        let timers = (world.timers)();
        let mpv = world.mpv.clone();
        let stopped = post.clone();
        let server = Arc::new(Server::new(reader.clone(), (world.transport)(), move || stopped.send(stopped_somewhere)));
        let options = || BackendOptions { config_dir: config.paths().mpv_dir(), notifier: WAKE.clone(), timers: timers.clone(), ..BackendOptions::default() };
        // A player that draws nothing: for sounds, and where this computer's own is not wanted.
        let voice_of = { let mpv = mpv.clone(); move |options: BackendOptions| mpv.as_ref().map_or_else(|| external_backend(options), |stand_in| stand_in()) };
        let (external, any) = (options(), voice_of.clone());
        let wanted = config.player_backend().map(|backend| backend.as_str());
        let output = config.audio_output();
        let audio_output = Arc::new(AudioOutputService::new(
            AudioSettings { device: output.device, device_description: output.description, preferences: config.audio_preferences() },
            if mpv.is_some() { AudioOptions { timers: timers.clone(), probe: Arc::new(|_| Default::default()), watch_system: false, ..AudioOptions::default() } } else { AudioOptions { timers: timers.clone(), ..AudioOptions::default() } },
        ));
        let executable = config.mpv_executable();
        let player = Player::new(PlayerOptions {
            api: server.clone(), config: config.clone(), track_preferences: TrackPreferences::open(config.clone(), timers.clone()),
            backend: mpv.as_ref().map_or_else(|| bloom_mpv::create(wanted, options()), |stand_in| stand_in()),
            external_backend: Box::new(move || any(external.clone())),
            display: Arc::new(DisplayManager::new(bloom_mpv::DisplaySettings::default(), if mpv.is_some() { DisplayOptions::default() } else { display_options() })),
            audio_output: audio_output.clone(), trickplay: Arc::new(TrickplayProcessor::default()),
            seek_previews: Arc::new(LocalSeekPreview::new(SeekPreviewOptions { timers: timers.clone(), ..SeekPreviewOptions::default() })),
            timers: timers.clone(), notifier: WAKE.clone(), mpv: executable.clone(), spawn: worker_threads(),
        })?;
        let events = post.clone();
        player.events().subscribe(move |event| { let event = event.clone(); events.send(move |s, tx| happened(s, event, tx)); }).forever();
        // Theme songs have an mpv of their own, which never draws anything.
        let voice = Arc::new(MpvThemeAudio::new(voice_of(options()), executable.clone(), audio_output.clone()));
        let sounds = Arc::new(UiSounds::new(voice_of(options()), executable, audio_output));
        let themes = ThemeSongPlayer::new(server.clone(), voice, config.clone(), timers.clone(), Executor::new("bloom-theme", 2), WAKE.clone());
        let saver = Screensaver::new(config.clone(), timers, WAKE.clone(), ScreensaverDebug::from_env());
        if let Ok(mut quit) = QUIT.lock() && let Some(quit) = &mut *quit { quit.players = Some((player.clone(), themes.clone(), sounds.clone())); }
        Ok(Self { player, themes, sounds, saver, presence: PointerPresence::default(), server, shown: 0, was_active: false, singing: None, asking: None, frames: RefCell::new(Frames::new(post.clone())), video: None, drawn: 0, lift: 0, subtitles: Default::default() })
    }

    /// The seek preview for a position, if there is one by now.
    pub fn frame(&self, seconds: f64, interval_ms: i64) -> Option<Pixels> {
        let place = (seconds * 1000.0) as i64 / interval_ms.max(1);
        self.frames.borrow_mut().at(place, || self.player.preview_at(seconds))
    }
}

/// A seek preview picture on its way to the screen.
enum Frame { Decoding, Ready(Pixels), Failed }

/// Seek preview pictures by their place. They are read and decoded on a thread of their own, as the
/// views ask for them while they draw.
struct Frames {
    known: HashMap<i64, Frame>,
    /// Counts what was played, as a picture may arrive after it.
    playback: u64,
    workers: Executor,
    post: Post,
}

/// Decoded pictures that are kept, those around the last place that was asked for.
const FRAMES: usize = 80;

impl Frames {
    fn new(post: Post) -> Self { Self { known: HashMap::new(), playback: 0, workers: Executor::new("bloom-frames", 2), post } }

    /// Something else plays.
    fn begin(&mut self) { self.known.clear(); self.playback += 1; }

    fn at(&mut self, place: i64, find: impl FnOnce() -> Option<PreviewFrame>) -> Option<Pixels> {
        match self.known.get(&place) { Some(Frame::Ready(frame)) => return Some(frame.clone()), Some(_) => return None, None => {} }
        let found = find()?;
        if self.known.len() >= FRAMES {
            let mut far: Vec<i64> = self.known.keys().copied().collect();
            far.sort_unstable_by_key(|at| std::cmp::Reverse(at.abs_diff(place)));
            for at in &far[..FRAMES / 4] { self.known.remove(at); }
        }
        self.known.insert(place, Frame::Decoding);
        let (post, playback, working) = (self.post.clone(), self.playback, self.post.working());
        self.workers.spawn(move || {
            let read = decode(found);
            post.send(move |s, _| {
                drop(working);
                let Some(engine) = s.live.as_ref().and_then(|live| live.engine.as_ref()) else { return };
                let mut frames = engine.frames.borrow_mut();
                if frames.playback != playback { return; }
                // Unless it had to make room meanwhile. One that is broken is remembered too, or it
                // would be read again with every frame that is drawn.
                if let Some(frame) = frames.known.get_mut(&place) { *frame = read.map_or(Frame::Failed, |(width, height, rgba)| Frame::Ready(Pixels::from_rgba(width, height, rgba))); }
            });
        });
        None
    }
}

fn decode(frame: PreviewFrame) -> Option<(u32, u32, Vec<u8>)> {
    match frame {
        PreviewFrame::File(path) => { let image = image::load_from_memory(&std::fs::read(path).ok()?).ok()?.into_rgba8(); Some((image.width(), image.height(), image.into_raw())) }
        PreviewFrame::Bgra { width, height, pixels } => {
            let mut rgba = Arc::unwrap_or_clone(pixels);
            for pixel in rgba.as_chunks_mut::<4>().0 { pixel.swap(0, 2); pixel[3] = 255; }
            Some((width, height, rgba))
        }
    }
}

#[cfg(target_os = "linux")]
fn display_options() -> DisplayOptions { DisplayOptions { desktop: Some(Arc::new(bloom_mpv::SystemDesktop::new())), ..DisplayOptions::default() } }
#[cfg(not(target_os = "linux"))]
fn display_options() -> DisplayOptions { DisplayOptions::default() }

#[cfg(not(windows))]
fn external_backend(options: BackendOptions) -> Arc<dyn bloom_mpv::PlayerBackend> { Arc::new(bloom_mpv::ExternalMpvBackend::new(options)) }
#[cfg(windows)]
fn external_backend(options: BackendOptions) -> Arc<dyn bloom_mpv::PlayerBackend> { bloom_mpv::create(None, options) }

// Starting

fn overlay(item: &MediaItem) -> Overlay {
    let art = &item.artwork;
    let episode = item.is_episode();
    let title = if episode && !item.series_name.is_empty() { &item.series_name } else { &item.name };
    Overlay { title: title.clone(), subtitle: if episode { convert::line(item) } else { String::new() }, backdrop: art.backdrop.clone().or_else(|| art.thumb.clone()), logo: art.logo.clone() }
}

/// Plays a movie or episode the server described. `version` is the file to play, if one was chosen.
fn play_item(s: &mut Bloom, title: Id<Title>, item: &MediaItem, from: From, version: String, tx: &mut Tx) {
    let start_ms = match from { From::Resume if item.user_state.watched && item.user_state.position_ms <= 0 => 0, From::Resume => item.user_state.position_ms.max(0), From::Start => 0, From::At(at) => (at * 1000.0) as i64 };
    let carried = s.carried.as_ref().filter(|(to, _)| *to == item.season_id).map(|(_, from)| from.clone()).unwrap_or_default();
    let request = PlaybackRequest {
        carry_season_id: carried, item_id: item.item_id().into(), series_id: item.series_id.clone(), season_id: item.season_id.clone(), season_number: item.parent_index_number, start_ms, overlay: overlay(item),
        is_movie: item.is_movie(), allow_version_prompt: version.is_empty(), media_source_id: version, ..PlaybackRequest::default()
    };
    let connection = item.connection_id().to_owned();
    open(s, title, &request.overlay.subtitle.clone(), tx);
    if let Some(engine) = engine(s, tx) { engine.server.play_on(&connection); engine.player.play(request); }
}

/// The player, started if this is its first use.
fn engine<'a>(s: &'a mut Bloom, tx: &mut Tx) -> Option<&'a mut Engine> {
    let config = s.config.clone();
    let live = s.live.as_mut()?;
    if live.engine.is_none() {
        match Engine::start(&config, &live.world, &live.reader, &live.post) {
            Ok(engine) => live.engine = Some(engine),
            Err(error) => { s.toast(&format!("The player could not start: {error}"), tx); return None; }
        }
    }
    s.live.as_mut()?.engine.as_mut()
}

/// Starts what waits for a while: the player looks at mpv and the sound outputs.
pub fn warm_up(s: &mut Bloom, tx: &mut Tx) { let _ = engine(s, tx); super::controls::attach(s); }

/// The player's page, before it has anything to say.
fn open(s: &mut Bloom, title: Id<Title>, line: &str, tx: &mut Tx) {
    // Someone may still wait for what to play, which was for the page before this one.
    s.forget("play");
    if let Some(engine) = s.live.as_mut().and_then(|live| live.engine.as_mut()) {
        engine.frames.borrow_mut().begin();
        // Not the last picture of what played before.
        (engine.shown, engine.was_active, engine.video) = (0, false, None);
    }
    s.player = Some(player::Player { playing: Playing::opening(title, line), overlay: Default::default() });
    if s.page != Page::Player { s.open(Page::Player, tx); }
    player::show(s, false, tx);
}

/// `version` is a place among the versions of `what`.
pub fn play(s: &mut Bloom, what: Target, from: From, version: Option<usize>, tx: &mut Tx) {
    if s.live.is_none() { return demo::play(s, what, from, version, tx); }
    let chosen = version.or_else(|| s.library.choice(what)?.version.as_ref().and_then(|name| s.library.media(what)?.versions.iter().position(|version| version.name == *name)));
    let file = chosen.and_then(|at| s.library.media(what)?.versions.get(at)).map(|version| version.id.clone()).unwrap_or_default();
    let item = if what.episode.is_some() { s.library.episode(what).and_then(|(_, episode)| episode.item.clone()) } else { s.library.titles[what.title].item.clone() };
    if let Some(item) = item.filter(|item| item.is_movie() || item.is_episode()) {
        // The page may know better than the item where it stopped.
        let progress = match s.library.episode(what) { Some((_, episode)) => episode.progress, None => s.library.titles[what.title].progress };
        let watched_since = progress == 0.0;
        return play_item(s, what.title, &item, if watched_since && from == From::Resume { From::Start } else { from }, file, tx);
    }
    // Nobody looked at its episodes yet.
    let (own, part) = (what.title, s.library.titles[what.title].is_part());
    let (id, connection) = (if part { s.library.titles[own].series.map_or("", |series| series.id()) } else { own.id() }, own.connection());
    let season = part.then(|| own.id());
    open(s, what.title, "", tx);
    s.ask("play", move |reader| {
        let library = reader.library.of(Some(connection))?;
        let first = |season: &str| -> super::Result<Option<MediaItem>> {
            let episodes = library.season_episodes(season, false)?.changed().unwrap_or_default().items;
            Ok(episodes.iter().find(|episode| !episode.user_state.watched).or_else(|| episodes.first()).cloned())
        };
        if let Some(season) = season { return first(season); }
        if let Some(next) = library.next_unplayed_episode(id, None)? { return Ok(Some(next)); }
        let seasons = library.seasons(id, false)?.changed().unwrap_or_default().items;
        seasons.iter().find(|season| season.index_number != Some(0)).or(seasons.first()).map_or(Ok(None), |season| first(season.item_id()))
    }, move |s, tx, found| match found {
        _ if s.page != Page::Player => {}
        Ok(Some(item)) => { let series = s.library.put(&item); let series = s.library.series_of(series); play_item(s, series, &item, from, String::new(), tx); }
        Ok(None) => { player::leave(s, tx); s.toast("There is nothing to play here", tx); }
        Err(error) => { player::leave(s, tx); s.toast(error.user_message(), tx); }
    });
}

pub fn play_extra(s: &mut Bloom, title: Id<Title>, extra: usize, tx: &mut Tx) {
    if s.live.is_none() { return demo::play_extra(s, title, extra, tx); }
    let t = &s.library.titles[title];
    let Some(found) = s.library.details.get(&title).and_then(|detail| detail.extras.get(extra)) else { return };
    let line = found.title().to_owned();
    let backdrop = t.item.as_ref().and_then(|item| item.artwork.backdrop.clone());
    let request = PlaybackRequest {
        item_id: found.id.clone(), overlay: Overlay { title: line.clone(), subtitle: t.name.clone(), backdrop, logo: None }, content: ContentKind::Extra, allow_version_prompt: false, media_source_id: found.file.clone(), ..PlaybackRequest::default()
    };
    open(s, title, &line, tx);
    if let Some(player) = &mut s.player { player.playing.extra = true; }
    if let Some(engine) = engine(s, tx) { engine.server.play_on(title.connection()); engine.player.play(request); }
}

/// Plays one of `pool` at random. The server may have to say first whether it can.
pub fn shuffle(s: &mut Bloom, pool: Pool, tx: &mut Tx) {
    if s.live.is_none() { return demo::shuffle(s, pool, tx); }
    let library = &s.library;
    let found = match pool {
        Pool::Series(id) => library.titles.get(id).map(|t| (id, scope(ShuffleScopeKind::Series, id, &t.name))),
        Pool::Season(id, season) => library.details.get(&id).and_then(|detail| detail.season(season)).map(|season| (id, scope(ShuffleScopeKind::Season, season.id, &season.name))),
        Pool::Collection(id) => library.collections.get(id).and_then(|one| Some((*one.items.first()?, scope(ShuffleScopeKind::Collection(one.kind?), id, &one.name)))),
        Pool::Library(id) => library.view(id).and_then(|view| Some((s.grid.found.items.iter().flatten().next().copied()?, scope(ShuffleScopeKind::Library, id, &view.name)))),
    };
    let Some((title, scope)) = found else { return s.toast("There is nothing to shuffle here", tx) };
    let connection = scope.connection_id.clone();
    open(s, title, "Shuffle", tx);
    if engine(s, tx).is_none() { return; }
    s.ask("play", move |reader| { let library = reader.library.of(Some(&connection))?; library.load_shuffle_support()?; Ok(library.supports_shuffle(scope.kind).then_some(scope)) }, |s, tx, scope| match scope {
        _ if s.page != Page::Player => {}
        Ok(Some(scope)) => if let Some(engine) = engine(s, tx) { engine.server.play_on(&scope.connection_id); engine.player.start_shuffle(scope); },
        Ok(None) => { player::leave(s, tx); s.toast("This server can't shuffle this", tx); }
        Err(error) => { player::leave(s, tx); s.toast(error.user_message(), tx); }
    });
}

fn scope<T>(kind: ShuffleScopeKind, id: Id<T>, title: &str) -> ShuffleScope { ShuffleScope { kind, id: id.id().into(), title: title.into(), connection_id: id.connection().into() } }

// Controls

pub fn send(s: &mut Bloom, command: Command) {
    let Some(live) = &s.live else { return demo::send(s, command) };
    let (Some(engine), Some(showing)) = (&live.engine, &mut s.visit.player) else { return };
    let player = &engine.player;
    let p = &mut showing.playing;
    match command {
        Command::TogglePause => player.toggle_pause(),
        Command::SeekBy(by) => player.seek_relative(by),
        Command::SeekTo(to) => player.seek(to),
        Command::Chapter(by) => if by < 0 { player.previous_chapter() } else { player.next_chapter() },
        Command::Skip => match p.segment().map(|segment| (segment.kind, segment.end)) { Some((SegmentKind::Recap, end)) => player.seek(end), _ => player.skip_active_segment() },
        Command::Volume(to) => { player.set_volume(to); player.set_muted(false); }
        Command::VolumeBy(by) => { player.adjust_volume(by); player.set_muted(false); }
        Command::ToggleMute => player.toggle_mute(),
        Command::Audio(at) => player.set_audio_track(p.audio.get(at).map(|stream| stream.index)),
        Command::Subtitle(at) => player.set_subtitle_track(at.and_then(|at| p.subtitles.get(at)).map(|stream| stream.index)),
        Command::Version(at) => if let Some(file) = p.versions.get(at) { player.switch_version(file.id.clone()); },
        Command::SubtitleDelay(ms) => player.set_subtitle_delay(ms),
        Command::Sleep(timer) => player.set_sleep_timer(match timer { bloom_config::config::SleepTimer::Off => Timer::Off, bloom_config::config::SleepTimer::Minutes(n) => Timer::Minutes(u32::try_from(n).unwrap_or(0)), bloom_config::config::SleepTimer::EndOfEpisode => Timer::EndOfItem }),
        Command::CycleSleep => player.cycle_sleep_timer(),
        Command::Next if p.shuffling => player.play_shuffle_next(false),
        Command::Next => player.skip_to_next_episode(),
        Command::Previous => player.skip_to_previous_episode(),
        Command::CycleAudio => player.cycle_audio_track(),
        Command::CycleSubtitle => player.cycle_subtitle_track(),
        Command::ToggleStyled => player.toggle_ass_override(),
        Command::ToggleStats => { player.toggle_stats(); p.stats ^= true; }
        Command::StatsOnce => player.show_stats(),
        Command::StatsPage(page) => player.show_stats_page(page),
        Command::ToggleDeband => { player.toggle_deband(); p.deband ^= true; }
        Command::Retry => player.retry(),
        // They answer through the screens' own state.
        Command::Sync | Command::ResetTiming => {}
    }
}

/// Playback ends because someone left its page.
pub fn stop(s: &mut Bloom) {
    s.forget("play");
    let Some(engine) = s.live.as_mut().and_then(|live| live.engine.as_mut()) else { return };
    engine.asking = None;
    engine.player.clear_error();
    engine.player.stop();
    engine.player.stop_shuffle();
}

/// The screen after playback was left without playing on.
pub fn after_left(s: &Bloom, attempt: Option<u64>) {
    let Some(engine) = s.live.as_ref().and_then(|live| live.engine.as_ref()) else { return };
    engine.player.clear_pending_autoplay();
    engine.player.release_up_next_display();
    engine.player.stop_shuffle();
    if let Some(attempt) = attempt { engine.player.release_after_movie(attempt); }
}

/// Up Next goes on. `by_autoplay` when nobody pressed anything.
pub fn play_next(s: &mut Bloom, title: Id<Title>, item: &MediaItem, shuffle: bool, by_autoplay: bool, tx: &mut Tx) {
    let line = convert::line(item);
    open(s, title, &line, tx);
    let Some(engine) = engine(s, tx) else { return };
    if shuffle { engine.player.play_shuffle_next(by_autoplay); } else { engine.player.play_next_episode(item.clone(), item.series_id.clone(), by_autoplay); }
}

pub fn shuffle_again(s: &Bloom) { if let Some(engine) = s.live.as_ref().and_then(|live| live.engine.as_ref()) { engine.player.skip_shuffle_next(); } }

/// The device lists are read again, as something may have been plugged in.
pub fn refresh_outputs(s: &Bloom) { if let Some(player) = player(s) { player.refresh_audio_outputs(); } }

/// The screensaver needs no HDR or film rate, which the screen after a movie still holds.
pub fn give_display_back(s: &Bloom) {
    if let (Some(player), Some(attempt)) = (player(s), s.after.as_ref().and_then(|after| after.attempt)) { player.release_after_movie(attempt); }
}

/// Somebody is there. True when that only ended the screensaver.
pub fn note_input(s: &mut Bloom) -> bool {
    let playing = matches!(s.page, Page::Player | Page::After);
    let Some(engine) = s.live.as_ref().and_then(|live| live.engine.as_ref()) else { return false };
    if playing { engine.player.note_input(); }
    engine.saver.note_activity()
}

/// The player, once it is there.
pub fn player(s: &Bloom) -> Option<&Player> { Some(&s.live.as_ref()?.engine.as_ref()?.player) }

/// Whether anybody can see Bloom. Behind other windows it needs no screensaver.
pub fn visible(s: &mut Bloom, on: bool, _: &mut Tx) { if let Some(engine) = s.live.as_ref().and_then(|live| live.engine.as_ref()) { engine.saver.set_window_visible(on); } }

/// The short sound of a key.
pub fn sound(s: &Bloom) {
    let Some(engine) = s.live.as_ref().and_then(|live| live.engine.as_ref()) else { return };
    if s.config.ui_sounds_enabled() { engine.sounds.play(s.config.ui_sounds_volume().max(0) as usize); }
}

/// The pointer is somewhere in the window. A resting mouse counts for nothing.
pub fn note_pointer(s: &mut Bloom, x: f32, y: f32) {
    if s.live.as_mut().and_then(|live| live.engine.as_mut()).is_some_and(|engine| engine.presence.moved(x.into(), y.into())) { note_input(s); }
}

// Tracks chosen on a page

fn title_kind(library: &Library, what: Target) -> (TitleKind, String, String) {
    let title = what.title.id().to_owned();
    match library.episode(what) { Some((season, _)) => (TitleKind::Season, season.id.id().to_owned(), title), None => (TitleKind::Movie, title, String::new()) }
}

/// The tracks a file starts with: what was chosen for its season or movie before, else the settings.
pub fn resolve(s: &Bloom, what: Target, source: &MediaSource) -> Option<(Option<i32>, Option<i32>)> {
    let engine = s.live.as_ref()?.engine.as_ref()?;
    let (kind, id, _) = title_kind(&s.library, what);
    let carried = s.carried.as_ref().filter(|(to, _)| *to == id).map_or("", |(_, from)| from.as_str());
    let found = engine.player.resolve_tracks(source, kind, &id, carried, Default::default());
    Some((found.audio.index, found.subtitle.index))
}

pub fn choose_track(s: &mut Bloom, what: Target, subtitles: bool, name: Option<&crate::library::Track>) {
    let Some(engine) = s.live.as_ref().and_then(|live| live.engine.as_ref()) else { return };
    let Some(picked) = s.library.picked(what, s.config.version_preference()) else { return };
    let version = picked.version;
    let Some(source) = version.source.clone() else { return };
    let (streams, which) = if subtitles { (&version.subtitles, TrackKind::Subtitle) } else { (&version.audio, TrackKind::Audio) };
    let index = name.and_then(|wanted| streams.iter().find(|stream| stream.track == *wanted)).map(|stream| stream.index);
    let (kind, id, series) = title_kind(&s.library, what);
    engine.server.play_on(what.title.connection());
    engine.player.choose_track(kind, id, series, which, (*source).clone(), index);
}

// What the player says

/// A stop reached the server, so what Home and the pages say about progress is old.
fn stopped_somewhere(s: &mut Bloom, tx: &mut Tx) {
    s.stale.insert(Page::Home);
    // What was watched changes what the server recommends.
    s.old_picks = true;
    let titles: Vec<Page> = std::iter::once(s.page).chain(s.back.iter().map(|from| from.page)).filter(|page| matches!(page, Page::Title(_) | Page::Episode(..) | Page::History | Page::Collection(_)) || is_library(*page)).collect();
    s.stale.extend(titles);
    let page = s.page;
    if s.stale.remove(&page) { pages::reload(s, page); }
    let _ = tx;
}

/// Where a title of the player's is kept, under its series for an episode.
fn place(library: &mut Library, item: &MediaItem) -> Id<Title> { let at = library.put(item); library.series_of(at) }

fn happened(s: &mut Bloom, event: PlayerEvent, tx: &mut Tx) {
    let seconds = u32::try_from(s.config.autoplay_countdown_seconds()).unwrap_or(10);
    let asks = s.live.as_ref().and_then(|live| live.engine.as_ref()).is_some_and(|engine| engine.player.state().read(|state| state.still_watching_prompt));
    match event {
        PlayerEvent::Error { message, can_retry } => match &mut s.visit.player {
            Some(player) if s.visit.page == Page::Player => { player.playing.error = Some((message, can_retry)); player::show(s, false, tx); }
            _ => s.toast(&message, tx),
        },
        PlayerEvent::ChooseVersion { request_id, title, options } => {
            if s.page != Page::Player { return; }
            let items = options.into_iter().map(|option| {
                let id = option.id.clone();
                Item::new(option.title.as_str(), move |s: &mut Bloom, _: &mut Tx| if let Some(engine) = s.live.as_mut().and_then(|live| live.engine.as_mut()) { engine.asking = None; engine.player.confirm_version(request_id, id.clone()); }).detail(option.subtitle.as_str()).checked(option.selected)
            }).collect();
            if let Some(engine) = s.live.as_mut().and_then(|live| live.engine.as_mut()) { engine.asking = Some(request_id); }
            let _ = title;
            s.open_menu(Menu { title: "Which version?".into(), at: At::Below("player-pause".into()), items, opener: "player-pause".into() }, tx);
        }
        PlayerEvent::UpNext { next, series_id, carry_season_id, autoplay, .. } => {
            s.carried = next.as_ref().filter(|_| !carry_season_id.is_empty()).map(|next| (next.season_id.clone(), carry_season_id));
            let played = s.player.as_ref().map(|player| player.playing.title);
            // Another server may have a series with the same id.
            let series = played.map(|title| Id::new(title.connection(), &series_id)).filter(|series| s.library.titles.knows(*series));
            let title = next.as_deref().map(|item| place(&mut s.library, item)).or(series).or(played);
            let Some(title) = title else { return };
            let what = match next { Some(item) => after::Ending::Next(Box::new(after::Next::of(&mut s.library, *item))), None => after::Ending::CaughtUp };
            let counts = autoplay && !asks && matches!(what, after::Ending::Next(_));
            after::show(s, after::After { title, what, shuffle: false, asks, attempt: None, counting: counts.then(|| (tx.clock() + f64::from(seconds), seconds)) }, tx);
        }
        PlayerEvent::ShuffleUpNext { next, autoplay } => {
            let title = place(&mut s.library, &next);
            let what = after::Ending::Next(Box::new(after::Next::of(&mut s.library, *next)));
            after::show(s, after::After { title, what, shuffle: true, asks, attempt: None, counting: (autoplay && !asks).then(|| (tx.clock() + f64::from(seconds), seconds)) }, tx);
        }
        PlayerEvent::AfterMovie(movie) => {
            let title = Some(Id::new(&movie.media.connection_id, &movie.media.item_id)).filter(|movie| s.library.titles.knows(*movie)).or(s.player.as_ref().map(|player| player.playing.title));
            if let Some(title) = title { after::show(s, after::After { title, what: after::Ending::Movie, shuffle: false, asks: false, attempt: Some(movie.attempt_id), counting: None }, tx); }
        }
        PlayerEvent::ShuffleEnded { message } => {
            if s.page == Page::Player { player::leave(s, tx); }
            if !message.is_empty() { s.toast(&message, tx); }
        }
        PlayerEvent::PlayingNextEpisode { name, .. } => s.toast(&format!("Playing {name}"), tx),
        PlayerEvent::AudioOutputNotice(message) => s.toast(&message, tx),
        PlayerEvent::DownloadedSubtitleLoaded { .. } => player::downloaded(s, Ok("The subtitles are on"), tx),
        PlayerEvent::DownloadedSubtitleFailed { message, .. } => player::downloaded(s, Err(&message), tx),
        PlayerEvent::SubtitleReloaded { ok } => subtitles::reloaded(s, ok, tx),
        PlayerEvent::ExternalSubtitleLoaded { .. } => subtitles::loaded(s, tx),
    }
}

fn track(option: &TrackOption, audio: bool) -> crate::library::Track {
    let stream = MediaStream {
        kind: if audio { MediaStreamKind::Audio } else { MediaStreamKind::Subtitle }, title: option.title.clone(), language: option.language.clone(), codec: option.codec.clone(), channels: option.channels,
        channel_layout: option.channel_layout.clone(), is_forced: option.is_forced, is_hearing_impaired: option.is_hearing_impaired, is_external: option.is_external, ..MediaStream::default()
    };
    let mut track = convert::track(&stream, audio);
    if option.is_downloaded { track.detail.push_str(" · downloaded"); }
    track
}

/// Fills in what the controls show.
fn show_state(s: &mut Bloom, state: &PlayerState) {
    let Visit { player: Some(showing), library, .. } = &mut s.visit else { return };
    let p = &mut showing.playing;
    // Another title went on: an episode of the same series, or a shuffle's pick.
    if !state.media.item_id.is_empty() {
        let id = if state.series_id.is_empty() { &state.media.item_id } else { &state.series_id };
        let playing = Id::new(&state.media.connection_id, id);
        if state.content != ContentKind::Extra && p.title != playing {
            p.title = if library.titles.knows(playing) { playing } else { library.keep(Title {
                id: playing, name: state.overlay.title.clone(), kind: if state.is_movie { Kind::Movie } else { Kind::Series },
                backdrop: convert::backdrop(&state.overlay.backdrop), logo: convert::logo(&state.overlay.logo), ..Title::default()
            }) };
        }
        p.line = if state.content == ContentKind::Extra { state.overlay.title.clone() } else { state.overlay.subtitle.clone() };
    }
    (p.position, p.duration, p.buffered) = (state.position_seconds, state.duration_seconds, state.cache_end_seconds);
    p.paused = state.is_paused();
    p.waiting = if state.is_recovering { Some("Waiting for your server…".into()) }
        else if state.awaiting_next_episode { Some("Finding the next episode…".into()) }
        else if state.playback == PlaybackState::Loading || state.is_startup_buffering && state.is_active { Some("Opening…".into()) }
        else if state.is_buffering() { Some(if state.buffering_percent > 0 { format!("Buffering… {}%", state.buffering_percent) } else { "Buffering…".into() }) } else { None };
    if state.playback == PlaybackState::Error { if p.error.is_none() { p.error = Some((state.error.clone(), true)); } } else if state.is_active { p.error = None; }
    if state.is_active && !p.started { p.started = true; }
    (p.volume, p.muted) = (state.volume, state.is_muted);
    if p.chapters.len() != state.chapters.len() || p.chapters.iter().zip(state.chapters.iter()).any(|(old, new)| old.start != new.start_ms as f64 / 1000.0) {
        p.chapters = state.chapters.iter().map(|chapter| Chapter { name: chapter.name.clone(), start: chapter.start_ms as f64 / 1000.0, still: convert::still(&chapter.thumbnail) }).collect();
    }
    p.segments = state.segments.iter().filter_map(|segment| {
        let kind = match segment.segment_type { MediaSegmentType::Intro => SegmentKind::Intro, MediaSegmentType::Recap => SegmentKind::Recap, MediaSegmentType::Outro => SegmentKind::Credits, _ => return None };
        Some(Segment { kind, start: segment.start_ms as f64 / 1000.0, end: segment.end_ms as f64 / 1000.0 })
    }).collect();
    let mut audio: Vec<_> = state.audio_tracks.iter().map(|option| track(option, true)).collect();
    convert::tell_apart(&mut audio, state.audio_tracks.iter().map(|option| option.title.as_str()));
    let mut subtitles: Vec<_> = state.subtitle_tracks.iter().map(|option| track(option, false)).collect();
    convert::tell_apart(&mut subtitles, state.subtitle_tracks.iter().map(|option| option.title.as_str()));
    (p.audio, p.subtitles) = (streams(audio, state.audio_tracks.iter().map(|option| option.index)), streams(subtitles, state.subtitle_tracks.iter().map(|option| option.index)));
    let place = |streams: &[Stream], index: Option<i32>| streams.iter().position(|stream| Some(stream.index) == index);
    (p.audio_at, p.subtitle_at) = (place(&p.audio, state.audio_track).unwrap_or(0), place(&p.subtitles, state.subtitle_track));
    p.versions = state.versions.iter().map(|version| File { id: version.id.clone(), name: if version.subtitle.is_empty() { version.title.clone() } else { format!("{} · {}", version.title, version.subtitle) } }).collect();
    p.version_at = p.versions.iter().position(|file| file.id == state.media_source_id).unwrap_or(0);
    p.subtitle_delay = state.subtitle_delay_ms;
    p.burned_in = state.subtitle_is_burned_in;
    p.sleep = match state.sleep_timer.choice { Timer::Off => bloom_config::config::SleepTimer::Off, Timer::Minutes(n) => bloom_config::config::SleepTimer::Minutes(i32::try_from(n).unwrap_or(0)), Timer::EndOfItem => bloom_config::config::SleepTimer::EndOfEpisode };
    p.sleep_left = match state.sleep_timer.remaining_seconds { 0 => String::new(), left => format!("{} left", player::time(f64::from(left))) };
    p.grace = state.sleep_timer.grace_remaining_seconds;
    p.has_previous = state.has_episode_navigation && state.previous_episode.is_some();
    (p.has_next, p.shuffling) = (state.can_skip_next, state.is_shuffle);
    p.extra = state.content == ContentKind::Extra;
    p.preview_ms = if state.has_previews { state.preview_interval_ms.max(1) } else { 0 };
    p.own_window = !state.embedded_video;
    let output = &state.audio_output;
    p.output_note = if output.using_fallback { format!("{} isn't there, so the system default plays", if output.preferred_description.is_empty() { &output.preferred_device } else { &output.preferred_description }) }
        else if output.exclusive_active { "Exclusive mode".into() } else if output.exclusive_fallback { "Shared, as exclusive mode isn't available".into() } else { String::new() };
    let outputs: Vec<(String, String)> = state.audio_outputs.iter().filter(|output| output.is_available).map(|output| (output.id.clone(), output.description.clone())).collect();
    if !outputs.is_empty() { s.audio_devices = outputs; }
}

pub fn poll(s: &mut Bloom, tx: &mut Tx) -> bool {
    let window = s.window.get();
    let playing_page = matches!(s.page, Page::Player);
    let lift = player::covered(s, &s.ui(window).m);
    let covered = s.menu.is_some();
    let Some(live) = &mut s.live else { return false };
    let signed_in = live.reader.auth.is_authenticated();
    let Some(engine) = &mut live.engine else { return false };
    engine.saver.set_signed_in(signed_in);
    // The question went away without an answer.
    if !covered && let Some(id) = engine.asking.take() { engine.player.cancel_request(id); }

    let version = engine.player.state().version();
    let mut changed = false;
    if version != engine.shown {
        engine.shown = version;
        let state = engine.player.state().get();
        engine.saver.set_player(&state);
        engine.themes.set_player(&state);
        let was_active = std::mem::replace(&mut engine.was_active, state.is_active);
        if was_active != state.is_active {
            live.trimmer.set_playback_active(state.is_active);
            // The picture gets the memory, and a sign-in that ended meanwhile is told of now.
            if state.is_active { super::pictures::trim(); } else { live.reader.auth.check_pending_expiry(); }
        }
        let ended = was_active && !state.is_active && state.playback != PlaybackState::Error;
        show_state(s, &state);
        // "Shuffle again" found something else.
        if let Some(next) = &state.shuffle_next && let Some(shown) = s.after.as_ref().filter(|after| after.shuffle) && matches!(&shown.what, after::Ending::Next(old) if old.episode.id != convert::id(next)) {
            let title = place(&mut s.library, next);
            let what = after::Ending::Next(Box::new(after::Next::of(&mut s.library, (**next).clone())));
            if let Some(after) = &mut s.after { (after.title, after.what) = (title, what); }
        }
        subtitles::follow(s, &state, tx);
        // Whatever comes after it has been opened by now, so this playback is just over.
        if ended && s.page == Page::Player && !state.awaiting_next_episode { player::close(s, tx); }
        changed = true;
    }

    let Some(engine) = s.live.as_mut().and_then(|live| live.engine.as_mut()) else { return changed };
    let lift = if engine.player.video_output() == VideoOutput::OwnWindow { 0 } else { lift };
    if std::mem::replace(&mut engine.lift, lift) != lift { engine.player.lift_subtitles(lift); }
    if playing_page && engine.player.video_output() != VideoOutput::OwnWindow {
        engine.player.set_viewport(Viewport { x: 0.0, y: 0.0, width: window.0.into(), height: window.1.into(), scale: tx.scale().into() });
        let drawn = engine.player.with_frames(|frames| (frames.version(), frames.version() != engine.drawn)).unwrap_or_default();
        if drawn.1 {
            engine.drawn = drawn.0;
            if let Some(frame) = engine.player.with_frames(|frames| frames.get()).flatten() {
                match &engine.video { Some(video) => video.set(frame.width, frame.height, frame.rgba.clone()), None => engine.video = Some(Pixels::from_rgba(frame.width, frame.height, frame.rgba.clone())) }
            }
            changed = true;
        }
    }

    let wants_song = match s.visit.page { Page::Title(at) | Page::Episode(at, ..) if s.visit.library.titles.get(at).is_some_and(|t| t.kind == Kind::Series) => Some(at), _ => None };
    if wants_song != engine.singing {
        engine.singing = wants_song;
        match wants_song { Some(series) => { engine.server.sing_on(series.connection()); engine.themes.play(series.id()); } None => engine.themes.fade_out_and_stop() }
    }

    let sleeps = engine.saver.state().read(|state| state.is_active);
    if sleeps && s.saver.is_none() { saver::open(s, tx); changed = true; }
    changed
}

/// The picture embedded mpv drew.
pub fn video(s: &Bloom) -> Option<&Pixels> { s.live.as_ref()?.engine.as_ref()?.video.as_ref() }

pub fn preview(s: &Bloom, seconds: f64, interval_ms: i64) -> Option<Pixels> { s.live.as_ref()?.engine.as_ref()?.frame(seconds, interval_ms) }

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests_live::rig::{Rig, start};

    /// Asks as a view does that draws the picture; counts how often the player was asked for it.
    fn ask(rig: &Rig, place: i64, frame: Option<PreviewFrame>, asked: &mut usize) -> Option<Pixels> {
        let engine = rig.rt.state.live.as_ref().unwrap().engine.as_ref().unwrap();
        engine.frames.borrow_mut().at(place, || { *asked += 1; frame })
    }

    #[test]
    fn seek_previews_are_decoded_elsewhere_and_a_broken_one_only_once() {
        let mut rig = start("alice");
        rig.rt.update(warm_up);
        let (pixels, mut asked) = (Arc::new(vec![1, 2, 3, 0]), 0);
        let frame = || Some(PreviewFrame::Bgra { width: 1, height: 1, pixels: pixels.clone() });
        assert!(ask(&rig, 0, None, &mut asked).is_none(), "the player has none yet, so it is asked again");
        assert!(ask(&rig, 0, frame(), &mut asked).is_none(), "drawing does not wait for it");
        rig.quiet();
        assert!(ask(&rig, 0, frame(), &mut asked).is_some());
        let broken = || Some(PreviewFrame::File("/nowhere/preview.jpg".into()));
        for _ in 0..3 { assert!(ask(&rig, 1, broken(), &mut asked).is_none()); rig.quiet(); }
        assert_eq!(asked, 3);
        // Only so many are kept, the last ones among them.
        for place in 2..300 { ask(&rig, place, frame(), &mut asked); }
        rig.quiet();
        assert!(ask(&rig, 299, frame(), &mut asked).is_some());
        let engine = rig.rt.state.live.as_ref().unwrap().engine.as_ref().unwrap();
        assert!(engine.frames.borrow().known.len() <= FRAMES);
        // One that comes when something else plays is not shown there.
        engine.frames.borrow_mut().begin();
        ask(&rig, 5, frame(), &mut asked);
        rig.rt.state.live.as_ref().unwrap().engine.as_ref().unwrap().frames.borrow_mut().begin();
        rig.quiet();
        assert!(ask(&rig, 5, None, &mut asked).is_none());
    }
}
