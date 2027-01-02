//! What happens around the server's own subtitle timing: starting a job and following it, bringing
//! the original timing back, and loading the subtitle again once the timing changed. It only
//! decides; [`super::subtitles`] does what the [`Step`]s say.

use bloom_models::subtitle_sync::{SubtitleSyncCapability, SubtitleSyncState, SubtitleSyncStatus, SubtitleTiming};
use bloom_player::SubtitleReload;
use bloom_services::playback::SubtitleSyncAnswer;
use std::collections::{HashMap, HashSet};
use std::time::Duration;

const POLL: Duration = Duration::from_secs(3);
/// Five minutes. A job that takes longer is left to the server.
const POLLS: u32 = 100;
/// The server starts its automatic sync when a player first loads the subtitle.
const LOOK_AGAIN: Duration = Duration::from_secs(4);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Request { Read, Start, Poll, ResetRead, Reset, ResetVerify }

#[derive(Clone, Debug, PartialEq)]
pub enum Step {
    Ask(Request, Duration),
    /// The answer to the last question does not matter any more.
    Forget,
    /// Load the selected subtitle again.
    Reload,
    /// The delay of one subtitle; `None` gives it the season's.
    Delay(String, Option<i32>),
    Tell(String),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Phase { #[default] Idle, Starting, Syncing, Resetting }

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Reload { #[default] None, Running, Deferred }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Finish { Sync, Reset }

#[derive(Default)]
pub struct Retiming {
    capability: SubtitleSyncCapability,
    /// The selected subtitle, if it is a file of its own.
    key: String,
    /// Its delay now.
    delay: i32,
    state: Option<SubtitleSyncState>,
    pub etag: String,
    pub phase: Phase,
    asked: Option<Request>,
    polls: u32,
    /// Someone asked for this job, so its end is announced.
    watching: bool,
    /// What mpv has loaded of each subtitle of this file.
    loaded: HashMap<String, SubtitleTiming>,
    /// The server knows nothing about these.
    unknown: HashSet<String>,
    /// Looked at twice already, for the automatic sync.
    looked: HashSet<String>,
    look_again: bool,
    reload: Reload,
    reloading: (String, SubtitleTiming),
    before: SubtitleTiming,
    delay_replaced: bool,
    finish: Option<Finish>,
    message: String,
    steps: Vec<Step>,
}

impl Retiming {
    pub fn steps(&mut self) -> Vec<Step> { std::mem::take(&mut self.steps) }
    pub fn key(&self) -> &str { &self.key }

    /// The server can match the selected subtitle.
    pub fn available(&self) -> bool {
        let beside_the_media = self.key.starts_with("external-");
        !self.key.is_empty() && self.capability.available && (self.capability.external || !beside_the_media) && !self.unknown.contains(&self.key)
    }

    pub fn is_busy(&self) -> bool { self.phase != Phase::Idle }
    pub fn can_reset(&self) -> bool { self.available() && !self.is_busy() && self.state.as_ref().is_some_and(|state| !state.timing.is_identity()) }

    /// Another file: only what the server offers is still true.
    pub fn new_file(&mut self) {
        self.stop();
        let steps = self.steps();
        *self = Self { capability: self.capability, steps, ..Self::default() };
    }

    /// The selected subtitle and its delay, whenever the player says something. A job goes on at
    /// the server; selecting its subtitle again finds it.
    pub fn follow(&mut self, key: &str, delay: i32) {
        self.delay = delay;
        if key == self.key {
            // The player could not load it a moment ago.
            if self.reload == Reload::Deferred { self.load_again(); }
            return;
        }
        self.stop();
        (self.state, self.message) = (None, String::new());
        self.etag.clear();
        key.clone_into(&mut self.key);
        if self.available() { self.ask(Request::Read, Duration::ZERO); }
    }

    pub fn offer(&mut self, capability: SubtitleSyncCapability) {
        self.capability = capability;
        if self.available() && self.asked.is_none() && !self.is_busy() && self.state.is_none() { self.ask(Request::Read, Duration::ZERO); }
    }

    pub fn start(&mut self) {
        if !self.available() { return; }
        if self.is_busy() { self.watching |= self.phase == Phase::Syncing; return; }
        (self.watching, self.delay_replaced, self.look_again, self.phase) = (true, false, false, Phase::Starting);
        self.message.clear();
        self.before = self.loaded_timing();
        self.ask(Request::Start, Duration::ZERO);
    }

    pub fn reset(&mut self) {
        if !self.can_reset() { return; }
        (self.look_again, self.phase) = (false, Phase::Resetting);
        self.message.clear();
        // Changing it needs the current version's name.
        self.ask(Request::ResetRead, Duration::ZERO);
    }

    /// mpv loaded the selected subtitle.
    pub fn loaded(&mut self) { if self.look_again && self.asked == Some(Request::Read) { self.ask(Request::Read, LOOK_AGAIN); } }

    /// `Err` holds the HTTP status, if there was one.
    pub fn answered(&mut self, answer: Result<SubtitleSyncAnswer, Option<u16>>) {
        let Some(request) = self.asked.take() else { return };
        match answer {
            Ok(answer) => self.heard(request, answer),
            Err(status) => self.refused(request, status),
        }
    }

    fn heard(&mut self, request: Request, SubtitleSyncAnswer { state, etag }: SubtitleSyncAnswer) {
        if state.key != self.key {
            if self.is_busy() { self.end(failure(None).to_owned(), self.watching || self.phase == Phase::Resetting); }
            return;
        }
        if let Some(etag) = etag { self.etag = etag; }
        let (active, timing, status) = (state.is_active(), state.timing, state.job.status);
        self.state = Some(state);
        self.compare();
        match request {
            Request::Read if active => {
                (self.before, self.delay_replaced, self.phase, self.polls) = (self.loaded_timing(), false, Phase::Syncing, 0);
                self.ask(Request::Poll, POLL);
            }
            Request::Read => {
                let first_look = self.capability.auto_sync && timing.is_identity() && status == SubtitleSyncStatus::None && self.looked.insert(self.key.clone());
                self.look_again = first_look;
                if first_look { self.ask(Request::Read, LOOK_AGAIN); }
            }
            Request::Start => {
                (self.phase, self.polls) = (Phase::Syncing, 0);
                if active { self.ask(Request::Poll, POLL); } else { self.synced(); }
            }
            Request::Poll if !active => self.synced(),
            Request::Poll if self.polls >= POLLS => self.end("Still working on the server. Start it again later to see how it went.".into(), self.watching),
            Request::Poll => { self.polls += 1; self.ask(Request::Poll, POLL); }
            Request::ResetRead if timing.is_identity() => self.restored(true),
            Request::ResetRead if self.etag.is_empty() => self.end("The subtitle's current version could not be read. Try again.".into(), true),
            Request::ResetRead => self.ask(Request::Reset, Duration::ZERO),
            Request::Reset => self.restored(true),
            Request::ResetVerify => self.restored(timing.is_identity()),
        }
    }

    fn refused(&mut self, request: Request, status: Option<u16>) {
        match request {
            // The subtitle plays without it.
            Request::Read => if status == Some(404) { self.state = None; self.unknown.insert(self.key.clone()); },
            Request::Poll => self.end(if status == Some(404) { failure(status) } else { "Lost track of it. Start it again to see how it went." }.to_owned(), self.watching),
            // Someone else changed it, or an earlier attempt went through: the timing tells.
            Request::Reset if status == Some(412) => self.ask(Request::ResetVerify, Duration::ZERO),
            Request::ResetVerify => self.restored(false),
            Request::Start | Request::ResetRead | Request::Reset => self.end(failure(status).to_owned(), true),
        }
    }

    /// The server's cues against those mpv has.
    fn compare(&mut self) {
        let Some((key, timing)) = self.state.as_ref().map(|state| (state.key.clone(), state.timing)) else { return };
        match self.loaded.get(&key) {
            None => {
                self.loaded.insert(key.clone(), timing);
                // A reset elsewhere also ends the delay that came with a sync.
                if timing.is_identity() { self.steps.push(Step::Delay(key, None)); }
            }
            Some(loaded) if *loaded == timing => if self.reload == Reload::Deferred { self.reload = Reload::None; },
            // Compared again once the copy on its way is loaded.
            Some(_) => if self.reload != Reload::Running { self.load_again(); },
        }
    }

    /// The same address now serves the new cues.
    fn load_again(&mut self) {
        let Some(state) = self.state.as_ref().filter(|state| state.key == self.key) else { self.reload = Reload::None; return };
        self.reloading = (state.key.clone(), state.timing);
        self.reload = Reload::Running;
        self.steps.push(Step::Reload);
    }

    pub fn reload_answered(&mut self, answer: SubtitleReload) {
        if self.reload != Reload::Running { return; }
        match answer {
            SubtitleReload::Started => return,
            SubtitleReload::FreshLoad => self.take_loaded(),
            SubtitleReload::Deferred => { self.reload = Reload::Deferred; return; }
            // The next answer of the server tries again.
            SubtitleReload::Unavailable => {}
        }
        self.reload = Reload::None;
        self.settle();
    }

    pub fn reloaded(&mut self, ok: bool) {
        match self.reload {
            Reload::None => return,
            // Another reload was in the way of this one.
            Reload::Deferred => return self.load_again(),
            Reload::Running => {}
        }
        self.reload = Reload::None;
        if ok {
            self.take_loaded();
            // The server may have moved on meanwhile.
            if self.state.as_ref().is_some_and(|state| state.key == self.key && state.timing != self.reloading.1) { return self.load_again(); }
        }
        self.settle();
    }

    fn take_loaded(&mut self) {
        let (key, timing) = self.reloading.clone();
        self.loaded.insert(key.clone(), timing);
        if timing.is_identity() {
            self.steps.push(Step::Delay(key, None));
        } else if self.state.as_ref().is_some_and(|state| state.key == key && state.job.status == SubtitleSyncStatus::Synced) {
            // The season's delay made up for the same error; both would be too much.
            self.delay_replaced |= self.delay != 0;
            self.steps.push(Step::Delay(key, Some(0)));
        }
    }

    fn settle(&mut self) { match self.finish.take() { Some(Finish::Sync) => self.synced(), Some(Finish::Reset) => self.restored(true), None => {} } }

    fn loaded_timing(&self) -> SubtitleTiming { self.loaded.get(&self.key).copied().or(self.state.as_ref().map(|state| state.timing)).unwrap_or_default() }

    fn synced(&mut self) {
        // Told once the new timing is on screen.
        if self.reload != Reload::None { self.finish = Some(Finish::Sync); return; }
        let Some(state) = &self.state else { return };
        let is_loaded = self.loaded.get(&state.key) == Some(&state.timing);
        let message = match state.job.status {
            SubtitleSyncStatus::Synced if state.timing == self.before => "It already matched the sound.".into(),
            SubtitleSyncStatus::Synced if !is_loaded => format!("Matched to the sound ({}). It applies the next time this subtitle loads.", describe(state.timing)),
            SubtitleSyncStatus::Synced => format!("Matched to the sound ({}).{}", describe(state.timing), if self.delay_replaced { " Your delay is off for this subtitle." } else { "" }),
            SubtitleSyncStatus::AlreadySynced => "It already matched the sound.".into(),
            SubtitleSyncStatus::NoMatch => "This subtitle doesn't match the sound. It may be for another release.".into(),
            SubtitleSyncStatus::Failed => match state.job.failure.as_str() {
                "subtitleChanged" => "The subtitle changed meanwhile. Try again.",
                "noAudio" => "The server can't read this video's sound.",
                "unavailable" => failure(Some(503)),
                _ => failure(None),
            }.into(),
            SubtitleSyncStatus::None | SubtitleSyncStatus::Pending | SubtitleSyncStatus::Running => failure(None).into(),
        };
        self.end(message, self.watching);
    }

    fn restored(&mut self, restored: bool) {
        if restored && self.reload != Reload::None { self.finish = Some(Finish::Reset); return; }
        let is_loaded = self.state.as_ref().is_some_and(|state| self.loaded.get(&state.key) == Some(&state.timing));
        let message = match (restored, is_loaded) {
            (false, _) => "The timing changed on the server. Try again.",
            (true, true) => "The original timing is back.",
            (true, false) => "The original timing is back. It applies the next time this subtitle loads.",
        };
        self.end(message.into(), true);
    }

    fn end(&mut self, message: String, announce: bool) {
        (self.phase, self.finish, self.watching) = (Phase::Idle, None, false);
        if announce { self.steps.push(Step::Tell(message.clone())); }
        self.message = message;
    }

    fn ask(&mut self, request: Request, after: Duration) { self.asked = Some(request); self.steps.push(Step::Ask(request, after)); }

    fn stop(&mut self) {
        if self.asked.take().is_some() { self.steps.push(Step::Forget); }
        (self.phase, self.finish, self.watching, self.look_again, self.reload) = (Phase::Idle, None, false, false, Reload::None);
    }

    /// The line under the button.
    pub fn status(&self) -> String {
        if self.finish.is_some() { return "Loading the new timing…".into(); }
        match self.phase {
            Phase::Starting => return "Starting…".into(),
            Phase::Resetting => return "Bringing the original timing back…".into(),
            Phase::Syncing => {
                let job = self.state.as_ref().map(|state| &state.job);
                let what = match job.map_or("", |job| job.phase.as_str()) { "analyzing" => "Listening to the sound…", "matching" => "Matching lines to speech…", _ => "Waiting to start…" };
                let percent = job.map_or(0, |job| (job.progress * 100.0).round() as i32);
                return if percent > 0 { format!("{what} {percent}%") } else { what.into() };
            }
            Phase::Idle => {}
        }
        if !self.message.is_empty() { return self.message.clone(); }
        match &self.state {
            Some(state) if !state.timing.is_identity() => format!("{} {}", if state.job.status == SubtitleSyncStatus::Synced { "Matched" } else { "Timing changed" }, describe(state.timing)),
            Some(state) if state.job.status == SubtitleSyncStatus::NoMatch => "It doesn't match this video".into(),
            Some(state) if state.job.status == SubtitleSyncStatus::Failed => "The last try failed".into(),
            _ => "Your server listens to the speech and works out the timing".into(),
        }
    }
}

fn failure(status: Option<u16>) -> &'static str {
    match status {
        Some(401 | 403) => "This account can't change subtitle timing.",
        Some(404) => "The server no longer has this subtitle.",
        Some(412) => "The subtitle changed on the server. Try again.",
        Some(422) => "The server can't match this subtitle.",
        Some(429 | 503) => "The server is busy. Try again in a few minutes.",
        _ => "That didn't work. Try again.",
    }
}

/// "+2.3 s", "−0.4 s · ×1.0427 speed".
fn describe(timing: SubtitleTiming) -> String {
    let scaled = (timing.scale - 1.0).abs() >= 1e-9;
    let mut parts = Vec::new();
    if timing.offset_ms != 0 || !scaled { parts.push(format!("{}{:.1} s", if timing.offset_ms < 0 { "−" } else { "+" }, timing.offset_ms.abs() as f64 / 1000.0)); }
    if scaled { parts.push(format!("×{:.4} speed", timing.scale)); }
    parts.join(" · ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use bloom_models::subtitle_sync::SubtitleSyncJob;

    const KEY: &str = "downloaded-7";

    fn state(offset_ms: i64, status: SubtitleSyncStatus) -> Result<SubtitleSyncAnswer, Option<u16>> {
        Ok(SubtitleSyncAnswer {
            state: SubtitleSyncState { key: KEY.into(), timing: SubtitleTiming { offset_ms, scale: 1.0 }, job: SubtitleSyncJob { status, phase: "matching".into(), progress: 0.4, ..Default::default() }, ..Default::default() },
            etag: Some(format!("v{offset_ms}")),
        })
    }

    /// A subtitle that was read once with its own timing.
    fn ready(auto_sync: bool, delay: i32) -> Retiming {
        let mut it = Retiming::default();
        it.offer(SubtitleSyncCapability { available: true, auto_sync, external: false });
        it.follow(KEY, delay);
        assert_eq!(it.steps(), [Step::Ask(Request::Read, Duration::ZERO)]);
        it.answered(state(0, SubtitleSyncStatus::None));
        it
    }

    fn told(steps: &[Step]) -> Option<&str> { steps.iter().find_map(|step| if let Step::Tell(text) = step { Some(text.as_str()) } else { None }) }

    #[test]
    fn a_match_is_followed_loaded_and_replaces_the_delay() {
        let mut it = ready(false, 250);
        assert_eq!(it.steps(), [Step::Delay(KEY.into(), None)]);
        it.start();
        assert_eq!(it.steps(), [Step::Ask(Request::Start, Duration::ZERO)]);
        it.answered(state(0, SubtitleSyncStatus::Running));
        assert_eq!((it.steps(), it.status().as_str()), (vec![Step::Ask(Request::Poll, POLL)], "Matching lines to speech… 40%"));
        it.answered(state(2300, SubtitleSyncStatus::Synced));
        // Nothing is said before the new cues are on screen.
        assert_eq!((it.steps(), it.status().as_str()), (vec![Step::Reload], "Loading the new timing…"));
        it.reload_answered(SubtitleReload::Started);
        it.reloaded(true);
        let steps = it.steps();
        assert_eq!(steps[0], Step::Delay(KEY.into(), Some(0)));
        assert_eq!(told(&steps), Some("Matched to the sound (+2.3 s). Your delay is off for this subtitle."));
        assert!(it.can_reset() && !it.is_busy());
    }

    #[test]
    fn a_reload_the_player_puts_off_is_tried_again() {
        let mut it = ready(false, 0);
        it.start();
        it.answered(state(-400, SubtitleSyncStatus::Synced));
        it.steps();
        it.reload_answered(SubtitleReload::Deferred);
        assert!(it.steps().is_empty() && it.is_busy());
        it.follow(KEY, 0);
        assert_eq!(it.steps(), [Step::Reload]);
        it.reload_answered(SubtitleReload::FreshLoad);
        assert_eq!(told(&it.steps()), Some("Matched to the sound (−0.4 s)."));
    }

    #[test]
    fn a_failed_reload_says_when_the_timing_applies() {
        let mut it = ready(false, 0);
        it.start();
        it.answered(state(1000, SubtitleSyncStatus::Synced));
        it.reload_answered(SubtitleReload::Started);
        it.reloaded(false);
        assert_eq!(told(&it.steps()), Some("Matched to the sound (+1.0 s). It applies the next time this subtitle loads."));
    }

    #[test]
    fn the_original_timing_comes_back() {
        let mut it = ready(false, 0);
        it.start();
        it.answered(state(1000, SubtitleSyncStatus::Synced));
        it.reload_answered(SubtitleReload::FreshLoad);
        it.steps();
        it.reset();
        assert_eq!(it.steps(), [Step::Ask(Request::ResetRead, Duration::ZERO)]);
        it.answered(state(1000, SubtitleSyncStatus::Synced));
        assert_eq!((it.steps(), it.etag.as_str()), (vec![Step::Ask(Request::Reset, Duration::ZERO)], "v1000"));
        // A replay of a reset that went through is refused; the timing settles it.
        it.answered(Err(Some(412)));
        assert_eq!(it.steps(), [Step::Ask(Request::ResetVerify, Duration::ZERO)]);
        it.answered(state(0, SubtitleSyncStatus::None));
        assert_eq!(it.steps(), [Step::Reload]);
        it.reload_answered(SubtitleReload::FreshLoad);
        let steps = it.steps();
        assert_eq!((steps[0].clone(), told(&steps)), (Step::Delay(KEY.into(), None), Some("The original timing is back.")));
        assert!(!it.can_reset());
    }

    #[test]
    fn the_automatic_match_is_looked_for_once() {
        let mut it = ready(true, 0);
        let again = Step::Ask(Request::Read, LOOK_AGAIN);
        assert_eq!(it.steps().last(), Some(&again));
        // The clock starts when mpv has it.
        it.loaded();
        assert_eq!(it.steps(), [again]);
        it.answered(state(0, SubtitleSyncStatus::Running));
        assert_eq!((it.steps(), it.phase), (vec![Step::Ask(Request::Poll, POLL)], Phase::Syncing));
        // Nobody asked for it, so nothing is announced.
        it.answered(state(0, SubtitleSyncStatus::AlreadySynced));
        assert_eq!((it.steps(), it.status().as_str()), (vec![], "It already matched the sound."));
    }

    #[test]
    fn another_subtitle_drops_the_question_and_unknown_ones_are_not_offered() {
        let mut it = ready(false, 0);
        it.start();
        it.steps();
        it.follow("", 0);
        assert_eq!((it.steps(), it.available(), it.is_busy()), (vec![Step::Forget], false, false));
        it.follow("external-3", 0);
        assert!(it.steps().is_empty() && !it.available(), "a file beside the media needs the server's word");
        it.follow("downloaded-9", 0);
        assert!(it.available());
        it.answered(Err(Some(404)));
        assert!(!it.available());
    }

    #[test]
    fn a_job_without_an_end_is_left_to_the_server() {
        let mut it = ready(false, 0);
        it.start();
        for _ in 0..=POLLS + 1 { it.answered(state(0, SubtitleSyncStatus::Running)); }
        assert_eq!(told(&it.steps()), Some("Still working on the server. Start it again later to see how it went."));
        it.start();
        it.answered(Err(Some(403)));
        assert_eq!(told(&it.steps()), Some("This account can't change subtitle timing."));
    }
}
