//! The player's controls, over the video. On a TV they stay away until a button is pressed: Left and
//! Right seek at once, Confirm pauses, Back leaves. A mouse brings them up by moving.

use crate::app::{Bloom, Page};
use crate::icons;
use crate::library::{Art, pixels};
use crate::live::subtitles;
use crate::nav::{Dir, Memory, Move, Row};
use crate::theme::Colors;
use crate::ui::Ui;
use crate::ui::button::Button;
use crate::ui::form::{Control, Form};
use crate::ui::menu::{At, Item, Menu};
use bloom_config::Config;
use bloom_config::config::SleepTimer;
use bloom_config::language::TRACK_LANGUAGES;
use bloom_models::SubtitleSearchResult;
use bloom_config::input::{Action, InputBindings, InputContext};
use rune::{Drag, El, Key, KeyEvent, Phase, Pixels, SurfaceFit, Tx, WheelEvent, col, el, row, spacer};
use std::f32::consts::PI;
use std::rc::Rc;

/// How long the controls stay after the last input, in seconds.
const SHOWN: f64 = 3.5;
const SEEKING: f64 = 1.8;
const STEP: f64 = 10.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SegmentKind { Intro, Recap, Credits }

pub struct Segment { pub kind: SegmentKind, pub start: f64, pub end: f64 }
pub struct Chapter { pub name: String, pub start: f64, pub still: Option<Art> }
pub use crate::library::Track;

/// What is playing, as the controls show it.
#[derive(Default)]
pub struct Playing {
    pub title: usize,
    /// Season, episode and its name; empty for a movie.
    pub line: String,
    pub position: f64, pub duration: f64, pub buffered: f64,
    pub paused: bool,
    /// Why nothing moves: opening, buffering, reconnecting.
    pub waiting: Option<String>,
    pub volume: i32, pub muted: bool,
    pub chapters: Vec<Chapter>,
    pub segments: Vec<Segment>,
    pub audio: Vec<Track>, pub audio_at: usize,
    pub subtitles: Vec<Track>, pub subtitle_at: Option<usize>,
    pub versions: Vec<String>, pub version_at: usize,
    /// What the player calls them.
    pub audio_ids: Vec<i32>, pub subtitle_ids: Vec<i32>, pub version_ids: Vec<String>,
    /// The subtitles are part of the picture, so nothing about them can be changed.
    pub burned_in: bool,
    pub subtitle_delay: i32,
    /// Subtitles can be found online.
    pub can_search: bool,
    pub search: Search,
    pub timing: Timing,
    pub sleep: SleepTimer,
    pub sleep_left: String,
    pub has_previous: bool, pub has_next: bool, pub shuffling: bool,
    /// A trailer or the like: nothing follows it.
    pub extra: bool,
    pub stats: bool, pub deband: bool,
    pub previews: Vec<Pixels>,
    /// How far apart the player's own seek previews are; 0 while there are none.
    pub preview_ms: i64,
    /// What went wrong, and whether trying again may help.
    pub error: Option<(String, bool)>,
    /// Seconds until the sleep timer stops playback, unless someone is awake.
    pub grace: Option<u32>,
    /// What the sound output is doing, where that is worth saying.
    pub output_note: String,
    /// The picture is in mpv's own window; this page is its remote control.
    pub own_window: bool,
    /// Something did play, so leaving means it ended.
    pub started: bool,
}

/// Finding subtitles online.
#[derive(Default)]
pub struct Search {
    /// Its page is in the panel's place.
    pub open: bool,
    /// One of [`TRACK_LANGUAGES`].
    pub language: &'static str,
    pub state: Looking,
    pub results: Vec<SubtitleSearchResult>,
    /// Why some sources had nothing to say.
    pub warnings: Vec<String>,
    /// The result on its way.
    pub downloading: Option<String>,
}

#[derive(Default)]
pub enum Looking { #[default] Not, Busy, Done, Failed(String) }

/// The server can match a subtitle to the sound.
#[derive(Default)]
pub struct Timing { pub available: bool, pub can_reset: bool, pub busy: bool, pub status: String }

/// What the controls look like right now.
#[derive(Default)]
pub struct Overlay {
    /// The frame clock at which they go away.
    pub until: f64,
    pub shown: bool,
    /// Only the seek bar, while Left and Right move through the video.
    pub seek_only: bool,
    pub panel: bool,
    pub volume_until: f64,
    /// The segment whose Skip button was used, by its start.
    pub skipped: Option<f64>,
    /// The Skip button shows by itself, until this moment.
    pub offered: Option<f64>,
    /// The segment it was last offered for.
    offered_for: Option<f64>,
    /// The controls were sent away while the video is paused.
    pub dismissed: bool,
    /// Where the seek bar is being dragged to, 0 to 1.
    pub drag: Option<f32>,
    /// The next audio (false) or subtitle (true) track was asked for: which one was on, and until
    /// when to wait for the player.
    cycling: Option<(bool, Option<usize>, f64)>,
    /// Where the pointer is on the seek bar, 0 to 1.
    pub hover: Option<f32>,
}

pub struct Player { pub playing: Playing, pub overlay: Overlay }

/// Everything the controls can ask of the player.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Command {
    TogglePause, SeekBy(f64), SeekTo(f64), Chapter(isize), Skip,
    Volume(i32), VolumeBy(i32), ToggleMute,
    Audio(usize), Subtitle(Option<usize>), Version(usize), SubtitleDelay(i32), Sleep(SleepTimer), CycleSleep,
    Next, Previous, CycleAudio, CycleSubtitle, Sync, ResetTiming, ToggleStyled, ToggleStats, StatsOnce, StatsPage(u32), ToggleDeband, Retry,
}

impl Playing {
    /// Before the player says more.
    pub fn opening(title: usize, line: &str) -> Self { Self { title, line: line.into(), waiting: Some("Opening…".into()), volume: 100, ..Self::default() } }

    fn has_previews(&self) -> bool { self.preview_ms > 0 || !self.previews.is_empty() }

    pub fn segment(&self) -> Option<&Segment> { self.segments.iter().find(|segment| segment.start <= self.position && self.position < segment.end) }
    fn chapter(&self) -> usize { self.chapters.iter().rposition(|chapter| chapter.start <= self.position).unwrap_or(0) }

    pub fn apply(&mut self, command: Command) {
        match command {
            Command::TogglePause => self.paused ^= true,
            Command::SeekBy(by) => self.position = (self.position + by).clamp(0.0, self.duration),
            Command::SeekTo(to) => self.position = to.clamp(0.0, self.duration),
            Command::Chapter(by) => {
                // Back from well inside a chapter goes to its start, as on a disc.
                let at = self.chapter();
                let inside = by < 0 && self.chapters.get(at).is_some_and(|chapter| self.position - chapter.start > 3.0);
                let to = if inside { at } else { at.saturating_add_signed(by) };
                if let Some(chapter) = self.chapters.get(to) { self.position = chapter.start; }
            }
            Command::Skip => if let Some(end) = self.segment().map(|segment| segment.end) { self.position = end; },
            Command::Volume(to) => (self.volume, self.muted) = (to.clamp(0, 200), false),
            Command::VolumeBy(by) => (self.volume, self.muted) = ((self.volume + by).clamp(0, 200), false),
            Command::ToggleMute => self.muted ^= true,
            Command::Audio(at) => self.audio_at = at,
            Command::Subtitle(at) => self.subtitle_at = at,
            Command::Version(at) => self.version_at = at,
            Command::SubtitleDelay(ms) => self.subtitle_delay = ms,
            Command::Sleep(timer) => self.sleep = timer,
            Command::CycleAudio => self.audio_at = (self.audio_at + 1) % self.audio.len().max(1),
            Command::CycleSubtitle => self.subtitle_at = match self.subtitle_at { None => (!self.subtitles.is_empty()).then_some(0), Some(at) if at + 1 < self.subtitles.len() => Some(at + 1), Some(_) => None },
            Command::ToggleStats => self.stats ^= true,
            Command::ToggleDeband => self.deband ^= true,
            Command::CycleSleep | Command::Next | Command::Previous | Command::Sync | Command::ResetTiming | Command::ToggleStyled | Command::StatsOnce | Command::StatsPage(_) | Command::Retry => {}
        }
    }
}

impl Player {
    /// Where the seek bar is: the video's place, or where it is being dragged to.
    fn shown_at(&self) -> f64 { self.overlay.drag.map_or(self.playing.position, |part| f64::from(part) * self.playing.duration) }

    /// The Skip button shows on its own for a while, then only with the controls.
    fn skip(&self) -> Option<&Segment> {
        let shows = self.overlay.offered.is_some() || self.is_up() && !self.overlay.seek_only;
        self.playing.segment().filter(|segment| shows && self.overlay.skipped != Some(segment.start) && self.playing.waiting.is_none())
    }

    /// The controls are up. They stay while the video is paused, until Back sends them away.
    pub fn is_up(&self) -> bool { self.overlay.shown || self.playing.paused && !self.overlay.dismissed || self.overlay.panel || self.playing.own_window }

    fn can_hide(&self) -> bool { !self.playing.own_window }
}

pub fn time(seconds: f64) -> String {
    let total = seconds.max(0.0) as u64;
    let (h, m, s) = (total / 3600, total % 3600 / 60, total % 60);
    if h > 0 { format!("{h}:{m:02}:{s:02}") } else { format!("{m}:{s:02}") }
}

pub fn rows(app: &Bloom) -> Vec<Row> {
    let Some(player) = &app.player else { return Vec::new() };
    if let Some((_, again)) = &player.playing.error { return vec![Row::new("player-error", ["player-retry", "player-quit"].into_iter().skip(usize::from(!again)).map(String::from))]; }
    if player.overlay.panel { return form(app).rows(); }
    let one = |key: &str| Row::new(key, [key.to_owned()]);
    if !player.is_up() || player.overlay.seek_only {
        return vec![one(if player.skip().is_some() { "player-skip" } else { "player-surface" })];
    }
    let p = &player.playing;
    let mut rows = Vec::new();
    if player.skip().is_some() { rows.push(one("player-skip")); }
    rows.push(one("player-seek"));
    rows.push(Row::new("player-buttons", buttons(p, app.is_desktop()).into_iter().map(|button| button.0.to_owned())).start("player-pause"));
    if !p.chapters.is_empty() && !app.is_desktop() { rows.push(Row::new("player-chapters", (0..p.chapters.len()).map(chapter_key)).start(chapter_key(p.chapter()))); }
    rows
}

fn chapter_key(at: usize) -> String { format!("chapter-{at}") }

/// The end of the picture. Up Next or its like takes over.
fn ended(s: &mut Bloom, tx: &mut Tx) -> bool {
    if s.live.is_some() { return false; }
    let Some(player) = s.player.as_ref().filter(|player| player.playing.position >= player.playing.duration) else { return false };
    let title = player.playing.title;
    if player.playing.extra { leave(s, tx); return true; }
    crate::screens::after::open(s, title, false, tx);
    true
}

/// Focus for the state the controls are in.
fn settle_focus(s: &mut Bloom, tx: &mut Tx) {
    let rows = rows(s);
    if rows.iter().any(|row| row.keys.contains(&s.focused)) { return; }
    let main = rows.iter().find(|row| row.id == "player-buttons").or(rows.first()).and_then(|row| Memory::default().enter(row));
    if let Some(key) = main { s.focus(key, tx); }
}

/// Sends a command. Without a real player it changes what is shown.
pub fn send(s: &mut Bloom, command: Command, tx: &mut Tx) {
    let Some(player) = &mut s.player else { return };
    if command == Command::Skip { player.overlay.skipped = player.playing.segment().map(|segment| segment.start); }
    match command {
        Command::Sync => subtitles::start(s, tx),
        Command::ResetTiming => subtitles::reset(s, tx),
        _ => {}
    }
    if !crate::live::engine::send(s, command) && let Some(player) = &mut s.player { player.playing.apply(command); }
    let Some(player) = &mut s.player else { return };
    if matches!(command, Command::Volume(_) | Command::VolumeBy(_) | Command::ToggleMute) {
        player.overlay.volume_until = tx.clock() + SEEKING;
        tx.wake_at(player.overlay.volume_until);
    }
}

/// Brings the controls up, or keeps them up.
pub fn show(s: &mut Bloom, seek_only: bool, tx: &mut Tx) {
    let Some(player) = &mut s.player else { return };
    let overlay = &mut player.overlay;
    // Seeking with the full controls up keeps them.
    overlay.seek_only = seek_only && (!overlay.shown || overlay.seek_only);
    (overlay.shown, overlay.dismissed) = (true, false);
    overlay.until = tx.clock() + if overlay.seek_only { SEEKING } else { SHOWN };
    tx.wake_at(overlay.until);
    settle_focus(s, tx);
}

fn hide(s: &mut Bloom, tx: &mut Tx) {
    if let Some(player) = &mut s.player { (player.overlay.shown, player.overlay.seek_only) = (false, false); }
    settle_focus(s, tx);
}

/// Offers to skip what just began, for as long as the settings say, and says which track is on now.
fn follow(s: &mut Bloom, clock: f64, tx: &mut Tx) -> bool {
    let Some(player) = &mut s.player else { return false };
    let (overlay, playing) = (&mut player.overlay, &player.playing);
    let segment = playing.segment().map(|segment| segment.start);
    let mut changed = false;
    if segment != overlay.offered_for {
        let seconds = s.config.skip_button_auto_hide_seconds();
        (overlay.offered_for, overlay.skipped) = (segment, None);
        overlay.offered = segment.filter(|_| seconds > 0).map(|_| clock + f64::from(seconds));
        if let Some(until) = overlay.offered { tx.wake_at(until); }
        changed = true;
    }
    if overlay.offered.is_some_and(|until| clock >= until) { overlay.offered = None; changed = true; }
    if let Some((subtitles, before, until)) = overlay.cycling {
        let now = if subtitles { playing.subtitle_at } else { Some(playing.audio_at) };
        if now != before || clock >= until { overlay.cycling = None; say_track(s, subtitles, tx); changed = true; }
    }
    changed
}

/// The next track. The player may take a moment, so it is named once it is on.
fn cycle(s: &mut Bloom, subtitles: bool, tx: &mut Tx) {
    let until = tx.clock() + 1.0;
    if let Some(player) = &mut s.player { player.overlay.cycling = Some((subtitles, if subtitles { player.playing.subtitle_at } else { Some(player.playing.audio_at) }, until)); }
    tx.wake_at(until);
    send(s, if subtitles { Command::CycleSubtitle } else { Command::CycleAudio }, tx);
}

pub fn poll(s: &mut Bloom, clock: f64, tx: &mut Tx) -> bool {
    if s.page == Page::Player && ended(s, tx) { return true; }
    let changed = follow(s, clock, tx);
    let Some(player) = &s.player else { return false };
    if s.menu.is_some() || s.dialog.is_some() { return false; }
    let overlay = &player.overlay;
    if overlay.shown && clock >= overlay.until && !overlay.panel { hide(s, tx); return true; }
    // A Skip button that just came or went moves focus.
    if rows(s).iter().any(|row| row.keys.contains(&s.focused)) { return changed; }
    settle_focus(s, tx);
    true
}

/// `None` leaves the key to the rest of the app.
pub fn key(s: &mut Bloom, ev: &KeyEvent, tx: &mut Tx) -> Option<bool> {
    if s.page != Page::Player || s.menu.is_some() || s.dialog.is_some() { return None; }
    if tx.text_focused() { return None; }
    if let Some(action) = crate::input::from_window(ev).and_then(|press| InputBindings::new(s.config.clone()).action_for_key(press, InputContext::Playback)) {
        // Confirm belongs to the control that has the focus.
        if action == Action::Select && ev.key != Key::Enter { tx.send_key(KeyEvent { key: Key::Enter, mods: rune::Mods::default() }); return Some(true); }
        // A key that is held switches once.
        if crate::live::controls::held() && !action.repeats() { return Some(true); }
        if action != Action::Select { return Some(act(s, action, tx)); }
    }
    // The pages of mpv's own statistics. A digit bound to something else did that above.
    if let Key::Text(text) = &ev.key && ev.mods == rune::Mods::default() && let Ok(page @ 0..=9) = text.parse() { send(s, Command::StatsPage(page), tx); return Some(true); }
    let action = match ev.key {
        Key::Up => Action::NavigateUp,
        Key::Down => Action::NavigateDown,
        Key::Left => Action::NavigateLeft,
        Key::Right => Action::NavigateRight,
        Key::Escape | Key::Backspace => Action::Back,
        // Confirm on the bare picture pauses; on a control, the control takes it.
        Key::Enter if matches!(s.focused.as_str(), "player-surface" | "player-seek") => Action::PlayPause,
        _ => return None,
    };
    Some(act(s, action, tx))
}

pub fn act(s: &mut Bloom, action: Action, tx: &mut Tx) -> bool {
    let Some(player) = &s.player else { return false };
    let (up, seek_only, panel) = (player.is_up(), player.overlay.seek_only, player.overlay.panel);
    let direction = match action {
        Action::NavigateUp => Some(Dir::Up),
        Action::NavigateDown => Some(Dir::Down),
        Action::NavigateLeft => Some(Dir::Left),
        Action::NavigateRight => Some(Dir::Right),
        _ => None,
    };
    if let Some(dir) = direction {
        if panel { return s.arrow(dir, tx); }
        let seek = match dir { Dir::Left => Some(-STEP), Dir::Right => Some(STEP), _ => None };
        if let Some(by) = seek.filter(|_| !up || seek_only || s.focused == "player-seek") {
            send(s, Command::SeekBy(by), tx);
            show(s, true, tx);
        } else if !up || seek_only {
            show(s, false, tx);
        } else {
            let focused = s.focused.clone();
            if let Move::To(key) = s.memory.step(&rows(s), &focused, dir) { s.focus(key, tx); }
            show(s, false, tx);
        }
        return true;
    }
    match action {
        // Whoever is asleep gets the picture back with any key; this one has done that.
        Action::Back if player.playing.grace.is_some() => {}
        Action::Back => {
            if panel && player.playing.search.open { close_search(s, tx); } else if panel { close_panel(s, tx); } else if player.overlay.offered.is_some() && player.skip().is_some() { drop_offer(s, tx); }
            else if up && player.can_hide() && player.playing.error.is_none() && player.playing.waiting.is_none() { drop_offer(s, tx); if let Some(player) = &mut s.player { player.overlay.dismissed = true; } hide(s, tx); } else { leave(s, tx); }
        }
        Action::PlayPause => { send(s, Command::TogglePause, tx); show(s, false, tx); }
        Action::SeekBack => { send(s, Command::SeekBy(-STEP), tx); show(s, true, tx); }
        Action::SeekForward => { send(s, Command::SeekBy(STEP), tx); show(s, true, tx); }
        Action::PreviousChapter => { send(s, Command::Chapter(-1), tx); show(s, true, tx); }
        Action::NextChapter => { send(s, Command::Chapter(1), tx); show(s, true, tx); }
        Action::SkipSegment => send(s, Command::Skip, tx),
        Action::VolumeUp => send(s, Command::VolumeBy(5), tx),
        Action::VolumeDown => send(s, Command::VolumeBy(-5), tx),
        Action::Mute => send(s, Command::ToggleMute, tx),
        Action::SleepTimer if player.playing.own_window && !s.in_front => send(s, Command::CycleSleep, tx),
        Action::VolumePanel | Action::SleepTimer => { open_panel(s, tx); s.focus(if action == Action::SleepTimer { "play-sleep" } else { "play-volume" }.into(), tx); }
        Action::AudioSelector => tracks(s, false, tx),
        Action::SubtitleSelector => tracks(s, true, tx),
        Action::AudioCycle => cycle(s, false, tx),
        Action::SubtitleCycle => cycle(s, true, tx),
        Action::SubtitleOverride => send(s, Command::ToggleStyled, tx),
        Action::Deband => send(s, Command::ToggleDeband, tx),
        Action::Stats => send(s, Command::ToggleStats, tx),
        Action::StatsOnce => send(s, Command::StatsOnce, tx),
        _ => return false,
    }
    true
}

fn drop_offer(s: &mut Bloom, tx: &mut Tx) {
    if let Some(player) = &mut s.player { player.overlay.offered = None; }
    settle_focus(s, tx);
}

/// What a controller still does while mpv's own window covers Bloom: only what needs no button that
/// nobody can see.
pub fn works_unseen(action: Action) -> bool {
    matches!(action, Action::PlayPause | Action::SeekBack | Action::SeekForward | Action::SkipSegment | Action::PreviousChapter | Action::NextChapter | Action::SubtitleOverride | Action::Deband | Action::Stats | Action::StatsOnce | Action::SleepTimer
        | Action::VolumeUp | Action::VolumeDown | Action::Mute | Action::AudioCycle | Action::SubtitleCycle)
}

fn say_track(s: &mut Bloom, subtitles: bool, tx: &mut Tx) {
    let Some(p) = s.player.as_ref().map(|player| &player.playing) else { return };
    let name = if subtitles { p.subtitle_at.and_then(|at| p.subtitles.get(at)).map_or("Off", |track| track.name.as_str()) } else { p.audio.get(p.audio_at).map_or("", |track| track.name.as_str()) };
    let message = format!("{}: {name}", if subtitles { "Subtitles" } else { "Audio" });
    s.toast(&message, tx);
}

pub fn leave(s: &mut Bloom, tx: &mut Tx) {
    crate::live::engine::stop(s);
    close(s, tx);
}

/// Playback is over, so this page is as well.
pub fn close(s: &mut Bloom, tx: &mut Tx) {
    s.player = None;
    (s.menu, s.dialog) = (None, None);
    s.go_back(tx);
}

pub fn open_panel(s: &mut Bloom, tx: &mut Tx) {
    if let Some(player) = &mut s.player { (player.overlay.panel, player.overlay.shown, player.overlay.seek_only) = (true, true, false); }
    crate::live::engine::refresh_outputs(s);
    s.enter_content(tx);
}

pub fn close_panel(s: &mut Bloom, tx: &mut Tx) {
    s.adjusting = None;
    if let Some(player) = &mut s.player { (player.overlay.panel, player.playing.search.open) = (false, false); }
    s.focus("player-more".into(), tx);
    show(s, false, tx);
}

/// The audio or subtitle list.
pub fn tracks(s: &mut Bloom, subtitles: bool, tx: &mut Tx) {
    show(s, false, tx);
    let Some(p) = s.player.as_ref().map(|player| &player.playing) else { return };
    let (title, opener) = if subtitles { ("Subtitles", "player-subtitles") } else { ("Audio", "player-audio") };
    let label = |track: &Track| if track.detail.is_empty() { track.name.clone() } else { format!("{} · {}", track.name, track.detail) };
    let mut items: Vec<Item> = Vec::new();
    if subtitles { items.push(Item::new("Off", |s: &mut Bloom, tx: &mut Tx| send(s, Command::Subtitle(None), tx)).checked(p.subtitle_at.is_none())); }
    for (at, track) in if subtitles { &p.subtitles } else { &p.audio }.iter().enumerate() {
        let on = if subtitles { p.subtitle_at == Some(at) } else { p.audio_at == at };
        items.push(Item::new(label(track), move |s: &mut Bloom, tx: &mut Tx| send(s, if subtitles { Command::Subtitle(Some(at)) } else { Command::Audio(at) }, tx)).checked(on));
    }
    s.open_menu(Menu { title: title.into(), at: At::Below(opener.into()), items, opener: opener.into() }, tx);
}

/// Back from the search to the rest of the panel.
fn close_search(s: &mut Bloom, tx: &mut Tx) {
    if let Some(player) = &mut s.player { player.playing.search.open = false; }
    s.focus("play-search".into(), tx);
}

/// The search page has other rows than a moment ago.
pub fn search_changed(s: &mut Bloom, tx: &mut Tx) {
    if s.player.as_ref().is_none_or(|player| !player.playing.search.open || !player.overlay.panel) || s.menu.is_some() { return; }
    if !rows(s).iter().any(|row| row.keys.contains(&s.focused)) { s.focus("search-language".into(), tx); }
}

/// A download is on screen or in the list, or why it is not. An empty reason means that something
/// else was picked meanwhile.
pub fn downloaded(s: &mut Bloom, result: Result<&str, &str>, tx: &mut Tx) {
    let Some(player) = &mut s.player else { return };
    let (was_open, up) = (player.playing.search.open, player.overlay.panel);
    player.playing.search.downloading = None;
    if result.is_ok() && was_open && up { close_panel(s, tx); }
    let message = result.unwrap_or_else(|why| why);
    if !message.is_empty() { s.toast(message, tx); }
}

fn thousands(n: i64) -> String {
    let digits = n.to_string();
    digits.char_indices().fold(String::new(), |mut text, (at, digit)| { if at > 0 && (digits.len() - at).is_multiple_of(3) { text.push(','); } text.push(digit); text })
}

fn about(result: &SubtitleSearchResult) -> String {
    let mut parts = Vec::new();
    if result.hash_match { parts.push("Matches this file".to_owned()); }
    if !result.title.is_empty() && !result.provider.is_empty() { parts.push(result.provider.clone()); }
    if !result.format.is_empty() { parts.push(result.format.to_uppercase()); }
    if result.score > 0.0 { parts.push(format!("Score {:.1}", result.score)); }
    if result.downloads > 0 { parts.push(format!("{} downloads", thousands(result.downloads))); }
    for (on, name) in [(result.hearing_impaired, "SDH"), (result.forced, "Forced"), (result.machine_translated || result.ai_translated, "Machine translated")] { if on { parts.push(name.into()); } }
    parts.join(" · ")
}

fn finding(form: &mut Form<'_>, search: &Search) {
    form.add("search-language", "Language", "", Control::Choice {
        options: TRACK_LANGUAGES.iter().map(|language| language.0.to_owned()).collect(), at: TRACK_LANGUAGES.iter().position(|language| language.1 == search.language),
        set: Rc::new(|s, at, tx| { subtitles::choose_language(s, at); search_changed(s, tx); }),
    });
    let again = |form: &mut Form<'_>, title: &str, why: String| { form.button("search-again", title, why, "Try again", |s, tx| { subtitles::search(s); search_changed(s, tx); }); };
    match &search.state {
        Looking::Not => {}
        Looking::Busy => { form.info("search-busy", "Looking for subtitles…", ""); }
        Looking::Failed(why) => again(form, "The search failed", why.clone()),
        Looking::Done => {
            if !search.warnings.is_empty() { again(form, if search.results.is_empty() { "The subtitle sources failed" } else { "Some subtitle sources failed" }, search.warnings.join("\n")); }
            else if search.results.is_empty() { form.add("search-none", "No subtitles found", "Another language may have some.", Control::Info(String::new())); }
        }
    }
    for (at, result) in search.results.iter().enumerate() {
        let name = [&result.title, &result.provider].into_iter().find(|name| !name.is_empty()).map_or("Subtitle", |name| name.as_str());
        let id = result.id.clone();
        form.button(format!("found-{at}"), name, about(result), if search.downloading.as_ref() == Some(&result.id) { "Downloading…" } else { "Download" }, move |s, tx| subtitles::download(s, &id, tx));
    }
}

/// What a search finds without a server.
pub fn demo_search(search: &mut Search) {
    let result = |id: &str, title: &str, format: &str, score, downloads| SubtitleSearchResult { id: id.into(), title: title.into(), provider: "OpenSubtitles".into(), format: format.into(), score, downloads, language: search.language.into(), ..Default::default() };
    let results = vec![
        SubtitleSearchResult { hash_match: true, ..result("1", "S01E01.2160p.WEB-DL.DV.H.265", "srt", 9.4, 48_210) }, SubtitleSearchResult { hearing_impaired: true, ..result("2", "S01E01.1080p.BluRay.x264", "srt", 8.1, 12_904) },
        result("3", "S01E01.1080p.WEB.H264", "ass", 7.7, 3_051), SubtitleSearchResult { machine_translated: true, ..result("4", "S01E01.720p.HDTV", "srt", 3.2, 118) },
    ];
    (search.results, search.state) = (results, Looking::Done);
}

/// Everything that is not on the bar.
pub fn form(app: &Bloom) -> Form<'_> {
    let mut form = Form::new(&app.config);
    let Some(p) = app.player.as_ref().map(|player| &player.playing) else { return form };
    if p.search.open { finding(&mut form, &p.search); return form; }
    let set = |make: fn(usize) -> Command| Rc::new(move |s: &mut Bloom, at: usize, tx: &mut Tx| send(s, make(at), tx));
    form.group("Playback");
    if p.versions.len() > 1 { form.add("play-version", "Version", "", Control::Choice { options: p.versions.clone(), at: Some(p.version_at), set: set(Command::Version) }); }
    form.add("play-volume", "Volume", "", Control::Number { value: p.volume, min: 0, max: 200, step: 5, shown: if p.muted { "Muted".into() } else { format!("{}%", p.volume) },
        set: Rc::new(|s, value, tx| send(s, Command::Volume(value), tx)) });
    let (choices, options, at) = crate::screens::settings::outputs(app);
    form.add("play-output", "Audio output", p.output_note.as_str(), Control::Choice { options, at,
        set: Rc::new(move |s, at, _| s.config.set_audio_output(&choices[at].0, &choices[at].1)) });
    let timers: Vec<(String, SleepTimer)> = std::iter::once(("Off".to_owned(), SleepTimer::Off)).chain([15, 30, 45, 60, 90].map(|n| (format!("{n} minutes"), SleepTimer::Minutes(n))))
        .chain([(if p.line.is_empty() { "End of movie" } else { "End of episode" }.to_owned(), SleepTimer::EndOfEpisode)]).collect();
    let at = timers.iter().position(|timer| timer.1 == p.sleep);
    form.add("play-sleep", "Sleep timer", p.sleep_left.clone(), Control::Choice { options: timers.iter().map(|timer| timer.0.clone()).collect(), at,
        set: Rc::new(move |s, at, tx| send(s, Command::Sleep(timers[at].1), tx)) });
    if !p.subtitles.is_empty() && !p.burned_in {
        let size = app.config.subtitle_appearance().size_percent;
        form.group("Subtitles")
            .add("play-delay", "Delay", "", Control::Number { value: p.subtitle_delay, min: -5000, max: 5000, step: 1, shown: format!("{:+} ms", p.subtitle_delay), set: Rc::new(|s, ms, tx| send(s, Command::SubtitleDelay(ms), tx)) })
            .number("play-size", "Size", "", (75, 200, 5), size, |n| format!("{n}%"), |c: &Config, n| {
                c.edit_subtitle_appearance(&bloom_models::subtitle_appearance::SubtitleAppearancePatch { size_percent: Some(n), ..Default::default() });
            })
            .button("play-subtitles-reset", "Usual delay and size", "", "Reset", |s, tx| {
                send(s, Command::SubtitleDelay(0), tx);
                s.config.edit_subtitle_appearance(&bloom_models::subtitle_appearance::SubtitleAppearancePatch { size_percent: Some(100), ..Default::default() });
            });
        if p.timing.available { form.button("play-sync", "Match to the sound", p.timing.status.as_str(), if p.timing.busy { "Working" } else { "Start" }, |s, tx| send(s, Command::Sync, tx)); }
        if p.timing.can_reset { form.button("play-timing", "Original timing", "As the subtitle came.", "Bring back", |s, tx| send(s, Command::ResetTiming, tx)); }
    }
    if p.can_search { form.button("play-search", "Find subtitles online", "Through your server.", "Search", |s, tx| { subtitles::open(s); search_changed(s, tx); }); }
    form.group("Picture")
        .add("play-deband", "Smooth colour bands", "", Control::Toggle { on: p.deband, set: Rc::new(|s, _, tx| send(s, Command::ToggleDeband, tx)) })
        .add("play-stats", "Technical details", "", Control::Toggle { on: p.stats, set: Rc::new(|s, _, tx| send(s, Command::ToggleStats, tx)) });
    form
}

type Press = fn(&mut Bloom, &mut Tx);

/// The buttons under the seek bar, left to right: key, icon and name.
fn buttons(p: &Playing, desktop: bool) -> Vec<(&'static str, &'static str, &'static str, Press)> {
    let mut all: Vec<(&str, &str, &str, Press)> = Vec::new();
    if p.has_previous { all.push(("player-previous", icons::SKIP_PREVIOUS, "Previous episode", |s, tx| send(s, Command::Previous, tx))); }
    all.push(("player-back", icons::REPLAY_10, "Back 10 seconds", |s, tx| { send(s, Command::SeekBy(-STEP), tx); show(s, false, tx); }));
    all.push(if p.paused { ("player-pause", icons::PLAY_ARROW, "Play", toggle as Press) } else { ("player-pause", icons::PAUSE, "Pause", toggle) });
    all.push(("player-forward", icons::FORWARD_10, "Forward 10 seconds", |s, tx| { send(s, Command::SeekBy(STEP), tx); show(s, false, tx); }));
    if !p.chapters.is_empty() {
        all.insert(all.iter().position(|button| button.0 == "player-back").unwrap_or(0), ("player-chapter-back", icons::FAST_REWIND, "Previous chapter", |s, tx| { send(s, Command::Chapter(-1), tx); show(s, false, tx); }));
        all.push(("player-chapter-on", icons::FAST_FORWARD, "Next chapter", |s, tx| { send(s, Command::Chapter(1), tx); show(s, false, tx); }));
    }
    if p.has_next { all.push(("player-next", icons::SKIP_NEXT, if p.shuffling { "Next in shuffle" } else { "Next episode" }, |s, tx| send(s, Command::Next, tx))); }
    if desktop { all.push(("player-mute", if p.muted || p.volume == 0 { icons::VOLUME_OFF } else { icons::VOLUME_UP }, "Mute", |s, tx| send(s, Command::ToggleMute, tx))); }
    all.push(("player-subtitles", icons::SUBTITLES, "Subtitles", |s, tx| tracks(s, true, tx)));
    all.push(("player-audio", icons::AUDIOTRACK, "Audio", |s, tx| tracks(s, false, tx)));
    all.push(("player-more", icons::TUNE, "Playback settings", |s, tx| if s.player.as_ref().is_some_and(|player| player.overlay.panel) { close_panel(s, tx) } else { open_panel(s, tx) }));
    if desktop { all.push(("player-full", icons::ASPECT_RATIO, "Full screen", crate::live::controls::toggle_full_screen)); }
    all
}

fn toggle(s: &mut Bloom, tx: &mut Tx) { send(s, Command::TogglePause, tx); show(s, false, tx); }

pub fn view(app: &Bloom, u: &Ui) -> El {
    let Some(player) = &app.player else { return el() };
    // Controls sit on a moving picture of any brightness, so they do not follow the theme's surfaces.
    let u = &Ui { c: on_video(&u.c), ..*u };
    let (c, m) = (&u.c, &u.m);
    let p = &player.playing;
    let title = &app.library.titles[p.title];
    let up = player.is_up();
    let full = up && !player.overlay.seek_only;

    let picture = el().key("player-surface").role("video").label(title.name.as_str()).absolute(0.0, 0.0).w_full().h_full().fill(if app.controls.is_open() { rune::Color::BLACK.alpha(0.0) } else { rune::Color::BLACK }).focusable(true).no_focus_ring()
        .on_focus_change(|s: &mut Bloom, on, _| s.on_focus("player-surface", on))
        .on_press_tx(|s: &mut Bloom, tx: &mut Tx| toggle(s, tx)).on_double_press_tx(crate::live::controls::toggle_full_screen)
        .on_wheel(|s: &mut Bloom, wheel: WheelEvent, tx: &mut Tx| {
            if !s.is_desktop() || wheel.dy == 0.0 { return false; }
            send(s, Command::VolumeBy(if wheel.dy < 0.0 { 5 } else { -5 }), tx);
            true
        });
    let picture = if app.controls.is_open() { picture } else { match crate::live::engine::video(app).or_else(|| pixels(&title.backdrop)) { Some(frame) => picture.pixels_fit(frame, SurfaceFit::Fill), None => picture } };
    let mut root = el().key("player").w_full().h_full().child(picture)
        .on_pointer_move_local(|s: &mut Bloom, _, tx: &mut Tx| if s.is_desktop() { show(s, false, tx); });
    if !player.is_up() { root = root.cursor(rune::Cursor::Hidden); }

    // The TV panel leaves the picture clear, to judge a change of subtitle size or colour by.
    let up = up && (m.is_desktop() || !player.overlay.panel);
    if let Some((message, again)) = &p.error { return root.child(failed(u, title.name.as_str(), message, *again)); }
    if full && up { root = root.child(top(app, u, p)); }
    if up { root = root.child(bottom(app, u, player, full)); }
    if let Some(segment) = player.skip() {
        let label = match segment.kind { SegmentKind::Intro => "Skip intro", SegmentKind::Recap => "Skip recap", SegmentKind::Credits => "Skip credits" };
        let lift = if full { m.px(if m.is_desktop() { 128.0 } else { 330.0 }) } else { m.page_x * 0.75 };
        let button = Button::new("player-skip", label).icon(icons::SKIP_NEXT).primary().hero().build(u, |s: &mut Bloom, tx: &mut Tx| { send(s, Command::Skip, tx); settle_focus(s, tx); })
            .on_focus_change(|s: &mut Bloom, on, _| s.on_focus("player-skip", on));
        root = root.child(button.pin(None, None, Some(m.page_x), Some(lift)));
    }
    if let Some(reason) = &p.waiting {
        let mut ring = u.icon(icons::REFRESH, m.display, c.text).key("player-wait");
        if u.animate { ring = ring.looping(rune::LoopSpec::rotation(1.0)); }
        root = root.child(col().absolute(0.0, 0.0).w_full().h_full().center().gap(m.space_m).child(ring).child(u.medium(reason.as_str())));
    }
    if player.overlay.volume_until > 0.0 && !player.overlay.panel && !full { root = root.child(volume_note(u, p)); }
    if player.overlay.panel { root = root.child(panel(app, u)); }
    if let Some(left) = p.grace { root = root.child(asleep(u, left)); }
    root
}

/// The sleep timer ran out. Any input goes on watching, so there is nothing to choose.
fn asleep(u: &Ui, left: u32) -> El {
    let (c, m) = (&u.c, &u.m);
    col().key("player-asleep").role("alert").absolute(0.0, 0.0).w_full().h_full().center().gap(m.space_m).fill(shade(c, 0.86))
        .child(u.icon(icons::BEDTIME, m.display, c.text)).child(u.title("Are you still awake?")).child(u.body(format!("Playback stops in {left} {}. Press anything to keep watching.", if left == 1 { "second" } else { "seconds" })).color(c.text_2))
}

fn failed(u: &Ui, title: &str, message: &str, again: bool) -> El {
    let (c, m) = (&u.c, &u.m);
    let watch = |key: &'static str| move |s: &mut Bloom, on: bool, _: &mut Tx| s.on_focus(key, on);
    let mut buttons = row().gap(m.control_gap).pt(m.space_m);
    if again { buttons = buttons.child(Button::new("player-retry", "Try again").icon(icons::REFRESH).primary().hero().build(u, |s: &mut Bloom, tx: &mut Tx| { if let Some(player) = &mut s.player { (player.playing.error, player.playing.waiting) = (None, Some("Opening…".into())); } send(s, Command::Retry, tx); show(s, false, tx); }).on_focus_change(watch("player-retry"))); }
    buttons = buttons.child(Button::new("player-quit", "Back").hero().build(u, |s: &mut Bloom, tx: &mut Tx| leave(s, tx)).on_focus_change(watch("player-quit")));
    col().key("player-failed").role("alert").absolute(0.0, 0.0).w_full().h_full().center().gap(m.space_m).px(m.page_x).fill(shade(c, 0.86))
        .child(u.icon(icons::ERROR, m.display, c.text)).child(u.title(format!("{title} can't play right now"))).child(u.body(message).color(c.text_2).max_w(m.px(900.0)).wrap()).child(buttons)
}

/// Colours blend in linear light, where an ordinary alpha hardly darkens white. `amount` is how dark it should look.
fn shade(c: &Colors, amount: f32) -> rune::Color { c.base.alpha(1.0 - (1.0 - amount).powf(2.2)) }

fn on_video(c: &Colors) -> Colors {
    let white = crate::theme::hex(0xffffff);
    Colors { text: white, text_2: white.alpha(0.82), text_3: white.alpha(0.62), fill: white.alpha(0.12), fill_hover: white.alpha(0.2), fill_press: white.alpha(0.28),
        border: white.alpha(0.14), border_strong: white.alpha(0.3), track: white.alpha(0.24), ring: white, base: crate::theme::hex(0x000000),
        primary: white, primary_hover: white.alpha(0.9), primary_press: white.alpha(0.8), on_primary: crate::theme::hex(0x111016), ..*c }
}

fn top(app: &Bloom, u: &Ui, p: &Playing) -> El {
    let (c, m) = (&u.c, &u.m);
    let title = &app.library.titles[p.title];
    let name = match title.logo.as_ref().and_then(Art::get).filter(|_| !m.is_desktop()) {
        Some((logo, (w, h))) => {
            let scale = (m.logo_h * 0.55 / h).min(m.px(520.0) / w);
            el().role("img").label(title.name.as_str()).size((w * scale).round(), (h * scale).round()).pixels_fit(logo, SurfaceFit::Fill)
        }
        None => u.header(title.name.as_str()),
    };
    let mut copy = col().gap(if m.is_desktop() { m.space_xs } else { m.space_m }).child(name);
    if !p.line.is_empty() { copy = copy.child(u.medium(p.line.as_str()).color(c.text_2)); }
    let now = rune::time::system_now().duration_since(std::time::UNIX_EPOCH).map_or(0, |since| since.as_millis() as i64);
    let clock = |ms: i64| { let at = rune::time::LocalTime::at(ms); crate::clock::text(at.hour as i8, at.minute as i8) };
    let left = ((p.duration - p.position) * 1000.0) as i64;
    let mut line = row().w_full().px(m.page_x).pt(m.page_x * 0.6).gap(m.space_l);
    if m.is_desktop() {
        line = line.items_center().child(Button::icon_only("player-leave", icons::ARROW_BACK, "Back").ghost().height(m.button_l).build(u, |s: &mut Bloom, tx: &mut Tx| leave(s, tx)));
    }
    col().absolute(0.0, 0.0).w_full().h(m.px(if m.is_desktop() { 170.0 } else { 420.0 })).linear_gradient(PI, [(0.0, shade(c, 0.78)), (0.45, shade(c, 0.6)), (0.75, shade(c, 0.24)), (1.0, shade(c, 0.0))])
        .child(line.child(copy).child(spacer()).child(col().items_end().gap(m.space_xs).child(u.header(clock(now))).child(u.small(format!("Ends at {}", clock(now + left))))))
}

fn bottom(app: &Bloom, u: &Ui, player: &Player, full: bool) -> El {
    let (c, m) = (&u.c, &u.m);
    let p = &player.playing;
    let seeking = player.overlay.seek_only || app.focused == "player-seek" || player.overlay.hover.is_some();
    let mut body = col().key("player-bottom").pin(None, None, Some(0.0), Some(0.0)).w_full().px(m.page_x).pb(m.page_x * 0.6).gap(m.space_m);
    // With a mouse, the time under the pointer is there also without pictures.
    if seeking && (p.has_previews() || m.is_desktop() && player.overlay.hover.is_some()) { body = body.child(previews(app, u, player).key("player-previews")); }
    let at = player.shown_at();
    let left = p.duration - at;
    let mut now = u.medium(time(at));
    let chapter = p.chapters.get(p.chapter()).map(|chapter| chapter.name.clone()).unwrap_or_default();
    if m.is_desktop() { now = now.nowrap(); }
    body = body.child(seek_bar(app, u, player))
        .child(row().key("player-times").w_full().center_y().gap(m.space_m).child(now).child(u.small(chapter).truncate()).child(spacer()).child(u.medium(format!("−{}", time(left))).color(c.text_2)));
    if full {
        let list = buttons(p, m.is_desktop());
        let split = list.iter().position(|button| button.0 == "player-subtitles").unwrap_or(list.len());
        let build = |(key, icon, name, press): (&'static str, &'static str, &'static str, Press)| {
            let main = key == "player-pause";
            let size = m.px(match (m.is_desktop(), main) { (true, _) => 38.0, (false, true) => 104.0, (false, false) => 80.0 });
            let detail = match key {
                "player-subtitles" => Some(p.subtitle_at.and_then(|at| p.subtitles.get(at)).map_or("Off", |track| track.name.as_str())),
                "player-audio" => p.audio.get(p.audio_at).map(|track| track.name.as_str()),
                _ => None,
            };
            let button = match detail.filter(|_| !m.is_desktop()) {
                Some(detail) => Button::new(key, detail).icon(icon),
                None => Button::icon_only(key, icon, name),
            };
            let button = if main && !m.is_desktop() { button.primary() } else { button.ghost() };
            button.height(size).build(u, press).on_focus_change(move |s: &mut Bloom, on, _| s.on_focus(key, on))
        };
        let mut right = list.clone();
        let left: Vec<_> = right.drain(..split).collect();
        let mut line = row().w_full().center_y().gap(m.space_m).children(left.into_iter().map(build));
        if m.is_desktop() { line = line.child(volume_bar(u, p)); }
        body = body.child(line.key("player-button-row").child(spacer()).children(right.into_iter().map(build)));
        if app.focused.starts_with("chapter-") { body = body.child(chapters(app, u, p)); }
    }
    let strip = full && app.focused.starts_with("chapter-");
    let dark = m.px(match (m.is_desktop(), full) { (true, _) => 260.0, (false, true) => 620.0, (false, false) => 460.0 } + if strip { if m.is_desktop() { 160.0 } else { 300.0 } } else { 0.0 });
    el().absolute(0.0, 0.0).w_full().h_full()
        .child(el().pin(None, None, Some(0.0), Some(0.0)).w_full().h(dark).linear_gradient(PI, [(0.0, shade(c, 0.0)), (0.2, shade(c, 0.2)), (0.5, shade(c, 0.62)), (1.0, shade(c, 0.88))]))
        .child(body)
}

fn seek_bar(app: &Bloom, u: &Ui, player: &Player) -> El {
    let (c, m) = (&u.c, &u.m);
    let p = &player.playing;
    let focused = app.focused == "player-seek" || player.overlay.seek_only;
    let length = p.duration.max(1.0);
    let part = |seconds: f64| (seconds / length).clamp(0.0, 1.0) as f32;
    let (h, thick) = (m.px(if m.is_desktop() { 20.0 } else { 36.0 }), m.px(match (m.is_desktop(), focused) { (true, false) => 4.0, (true, true) => 6.0, (false, false) => 8.0, (false, true) => 14.0 }));
    let w = m.window.0 - 2.0 * m.page_x;
    let y = ((h - thick) / 2.0).round();
    let stretch = |from: f32, to: f32, color| el().absolute((w * from).round(), y).size((w * (to - from)).round().max(0.0), thick).radius(thick / 2.0).fill(color);
    let mut bar = el().key("player-seek").role("slider").label(format!("{} of {}", time(p.position), time(p.duration))).size(w, h).focusable(true).no_focus_ring().cursor(rune::Cursor::Pointer)
        .child(stretch(0.0, 1.0, c.track)).child(stretch(0.0, part(p.buffered), c.text.alpha(0.24)));
    for segment in &p.segments { bar = bar.child(stretch(part(segment.start), part(segment.end), c.warning.alpha(0.55))); }
    bar = bar.child(stretch(0.0, part(player.shown_at()), if focused { c.accent } else { c.text }));
    // A gap at each chapter, rather than a mark on top of the progress.
    for chapter in p.chapters.iter().filter(|chapter| chapter.start > 0.0) { bar = bar.child(el().absolute((w * part(chapter.start)).round() - 1.0, y).size(m.px(3.0).max(2.0), thick).fill(c.base.alpha(0.75))); }
    let knob = m.px(if m.is_desktop() { 14.0 } else { 34.0 });
    if focused || m.is_desktop() {
        let mut dot = el().absolute((w * part(player.shown_at()) - knob / 2.0).round(), ((h - knob) / 2.0).round()).size(knob, knob).radius(knob / 2.0).fill(c.text);
        if app.focused == "player-seek" { dot = dot.border(m.ring_w, c.accent); }
        bar = bar.child(dot);
    }
    bar.on_focus_change(|s: &mut Bloom, on, _| s.on_focus("player-seek", on))
        .on_pointer_move_local(|s: &mut Bloom, at: rune::PointerEvent, tx: &mut Tx| {
            if let Some(player) = &mut s.player { player.overlay.hover = Some((at.x / at.w.max(1.0)).clamp(0.0, 1.0)); }
            show(s, false, tx);
        })
        .on_hover_change(|s: &mut Bloom, on, _| if !on && let Some(player) = &mut s.player { player.overlay.hover = None; })
        .on_drag(|s: &mut Bloom, drag: &mut Drag, tx: &mut Tx| {
            let Some(player) = &mut s.player else { return };
            let at = (drag.x / drag.w.max(1.0)).clamp(0.0, 1.0);
            // The video follows on release, rather than looking for every place on the way.
            let down = drag.phase != Phase::Up;
            (player.overlay.hover, player.overlay.drag) = (down.then_some(at), down.then_some(at));
            let to = f64::from(at) * player.playing.duration;
            if !down { send(s, Command::SeekTo(to), tx); }
            show(s, false, tx);
        })
}

/// Frames around the point being looked at, a seek step apart. On a desk only the one under the pointer.
fn previews(app: &Bloom, u: &Ui, player: &Player) -> El {
    let (c, m) = (&u.c, &u.m);
    let p = &player.playing;
    let at = player.overlay.hover.map_or(p.position, |part| f64::from(part) * p.duration);
    let frame = |at: f64, main: bool| {
        let width = m.px(match (m.is_desktop(), main) { (true, _) => 220.0, (false, true) => 440.0, (false, false) => 300.0 });
        let image = if p.preview_ms > 0 { crate::live::engine::preview(app, at, p.preview_ms) } else { p.previews.get((at / STEP) as usize % p.previews.len().max(1)).cloned() };
        let picture = el().size(width, (width * 9.0 / 16.0).round()).radius(m.radius_art).fill(c.base);
        let picture = match &image { Some(image) => picture.pixels_fit(image, SurfaceFit::Fill), None => picture }.border(if main { m.ring_w } else { 1.0 }, if main { c.text } else { c.border });
        let picture = if main { picture.shadow(m.px(8.0), m.px(26.0), c.shadow) } else { picture.opacity(0.55) };
        let shown = (0.0..=p.duration).contains(&at);
        col().items_center().gap(m.space_s).opacity(if shown { 1.0 } else { 0.0 }).child(picture)
            .child(u.medium(time(at)).color(if main { c.text } else { c.text.alpha(0.0) }))
    };
    if m.is_desktop() && !p.has_previews() {
        let (w, width) = (m.window.0 - 2.0 * m.page_x, m.px(90.0));
        let x = (w * (at / p.duration.max(1.0)) as f32 - width / 2.0).clamp(0.0, (w - width).max(0.0));
        return el().w_full().h(m.space_l).child(row().absolute(x.round(), 0.0).w(width).justify_center().child(u.medium(time(at))));
    }
    if m.is_desktop() {
        let (w, width) = (m.window.0 - 2.0 * m.page_x, m.px(220.0));
        let x = (w * (at / p.duration.max(1.0)) as f32 - width / 2.0).clamp(0.0, (w - width).max(0.0));
        return el().w_full().h((width * 9.0 / 16.0).round() + m.space_xl).child(frame(at, true).absolute(x.round(), 0.0));
    }
    row().w_full().justify_center().items_end().gap(m.space_m).children([-2, -1, 0, 1, 2].map(|step| frame(at + f64::from(step) * STEP.max(p.preview_ms as f64 / 1000.0), step == 0)))
}

fn chapters(app: &Bloom, u: &Ui, p: &Playing) -> El {
    let (c, m) = (&u.c, &u.m);
    let now = p.chapter();
    let width = m.px(300.0);
    row().key("player-chapter-list").w_full().scroll_x().scroll_margin(m.page_x).gap(m.space_m).py(m.space_m).children(p.chapters.iter().enumerate().map(|(at, chapter)| {
        let key = chapter_key(at);
        let (focused, watch, start) = (app.focused == key, key.clone(), chapter.start);
        let mut frame = el().size(width, (width * 9.0 / 16.0).round()).radius(m.radius_control).fill(c.fill).border(1.0, c.border);
        let own = pixels(&chapter.still).cloned().or_else(|| if p.preview_ms > 0 { crate::live::engine::preview(app, chapter.start, p.preview_ms) } else { p.previews.get((chapter.start / STEP) as usize % p.previews.len().max(1)).cloned() });
        if let Some(own) = &own { frame = frame.pixels_fit(own, SurfaceFit::Fill); }
        let frame = u.ring(frame, m.radius_control).focus_ring_for(key.clone(), m.ring_w, m.ring_gap, c.ring);
        col().key(key).role("button").label(format!("{}, {}", chapter.name, time(chapter.start))).w(width).gap(m.space_s).focusable(true).no_focus_ring().press_on_return().cursor(rune::Cursor::Pointer)
            .child(frame).child(u.small(chapter.name.as_str()).color(if focused || at == now { c.text } else { c.text_2 }).truncate().w_full())
            .child(u.caption(if at == now { "Now playing".to_owned() } else { time(chapter.start) }).color(if at == now { c.accent } else { c.text_3 }))
            .on_focus_change(move |s: &mut Bloom, on, _| s.on_focus(&watch, on))
            .on_press_tx(move |s: &mut Bloom, tx: &mut Tx| { send(s, Command::SeekTo(start), tx); hide(s, tx); })
    }))
}

/// Volume goes past 100%, which is marked on the way.
fn volume_bar(u: &Ui, p: &Playing) -> El {
    let (c, m) = (&u.c, &u.m);
    let (w, h, bar) = (m.px(110.0), m.px(20.0), m.px(4.0));
    let level = if p.muted { 0.0 } else { p.volume as f32 / 200.0 };
    el().key("player-volume").role("slider").label(format!("Volume {}%", p.volume)).size(w, h).cursor(rune::Cursor::Pointer)
        .child(el().absolute(0.0, (h - bar) / 2.0).size(w, bar).radius(bar).fill(c.track))
        .child(el().absolute(0.0, (h - bar) / 2.0).size((w * level).round(), bar).radius(bar).fill(c.text))
        .child(el().absolute((w / 2.0).round(), (h - bar * 2.5) / 2.0).size(1.0, bar * 2.5).fill(c.border_strong))
        .on_drag(|s: &mut Bloom, drag: &mut Drag, tx: &mut Tx| {
            let to = ((drag.x / drag.w.max(1.0)).clamp(0.0, 1.0) * 40.0).round() as i32 * 5;
            send(s, Command::Volume(to), tx);
            show(s, false, tx);
        })
}

fn volume_note(u: &Ui, p: &Playing) -> El {
    let (c, m) = (&u.c, &u.m);
    let w = m.px(if m.is_desktop() { 140.0 } else { 280.0 });
    let level = if p.muted { 0.0 } else { p.volume as f32 / 200.0 };
    row().key("player-volume-note").role("status").pin(Some(m.page_x * 0.6), None, None, Some(m.page_x)).center_y().gap(m.space_m).h(m.button_l).px(m.space_l).radius(m.button_l / 2.0).fill(shade(c, 0.78))
        .child(u.icon_filled(if p.muted { icons::VOLUME_OFF } else { icons::VOLUME_UP }, m.icon_nav, c.text))
        .child(el().size(w, m.progress_h).radius(m.progress_h).fill(c.track).child(el().h_full().w_frac(level).radius(m.progress_h).fill(c.text)))
        .child(u.strong(if p.muted { "Muted".to_owned() } else { format!("{}%", p.volume) }))
}

fn panel(app: &Bloom, u: &Ui) -> El {
    let (c, m) = (&u.c, &u.m);
    let inset = m.nav_inset;
    let list = crate::ui::page::scroller(u, "player-panel-list").scroll_margin(m.section_gap).child(form(app).view(app, u).pt(m.ring_w * 2.0).px(m.ring_w * 2.0));
    let (w, h) = if m.is_desktop() { (m.px(460.0), m.px(520.0).min(m.window.1 - m.px(170.0))) } else { (m.px(980.0), m.window.1 - 2.0 * inset) };
    let bottom = if m.is_desktop() { m.px(84.0) } else { inset };
    let finding = app.player.as_ref().is_some_and(|player| player.playing.search.open);
    let mut head = row().w_full().center_y().gap(m.space_s).px(m.space_m);
    if finding && m.is_desktop() { head = head.child(Button::icon_only("search-back", icons::ARROW_BACK, "Playback settings").ghost().build(u, |s: &mut Bloom, tx: &mut Tx| close_search(s, tx))); }
    let head = head.child(u.header(if finding { "Find subtitles" } else { "Playback settings" }));
    let panel = col().key("player-panel").role("dialog").label("Playback settings").hit().size(w, h).pin(None, None, Some(inset), Some(bottom)).radius(m.radius_panel).fill(shade(c, 0.9)).border(1.0, c.border)
        .px(m.space_l).pt(m.space_l).gap(m.space_m).child(head).child(el().w_full().grow(1.0).min_h(0.0).child(list));
    el().key("player-panel-veil").absolute(0.0, 0.0).w_full().h_full().hit().on_press_tx(|s: &mut Bloom, tx: &mut Tx| close_panel(s, tx)).child(panel)
}

/// Something to look at without a server: an episode partway through.
pub fn demo(app: &Bloom, title: usize) -> Player {
    let detail = app.library.details.get(&title);
    let season = detail.and_then(|detail| detail.seasons.get(detail.opening_season()));
    let episode = season.and_then(|season| season.episodes.first());
    let line = season.zip(episode).map_or_else(String::new, |(season, episode)| format!("S{} E{} · {}", season.number, episode.number, episode.name));
    let track = |name: &str, detail: &str| Track { name: name.into(), detail: detail.into() };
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
            versions: vec!["4K · Dolby Vision".into(), "1080p".into()], version_at: 0, subtitle_delay: 0, timing: Timing { available: true, status: "Your server listens to the speech and works out the timing".into(), ..Timing::default() }, can_search: true,
            sleep: SleepTimer::Off, sleep_left: String::new(), has_previous: false, has_next: true, shuffling: false, extra: false, stats: false, deband: false,
            previews: season.map(|season| season.episodes.iter().filter_map(|episode| pixels(&episode.still).cloned()).collect()).unwrap_or_default(),
            started: true, ..Playing::default()
        },
        overlay: Overlay::default(),
    }
}
