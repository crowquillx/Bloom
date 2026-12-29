use std::sync::{Arc, Mutex};
use std::sync::atomic::{AtomicBool, Ordering};

use bloom_config::config::Config;
use bloom_http::{CancelToken, HttpTransport};
use bloom_rt::{Executor, Notifier, Observable};
use jiff::{SignedDuration, Timestamp, Unit};

use crate::version::is_newer;
use crate::{Build, GitHubManifests, InstallEligibility, Installer, LOG, Manifest, ManifestSource, NsisInstaller, UpdateChannel, UpdateError};

/// What updating needs from the rest of the app. Called on any thread.
pub trait UpdateHost: Send + Sync {
    /// The startup popup stays away while something plays.
    fn is_playing(&self) -> bool;
    fn open_url(&self, url: &str);
    /// The installer runs and waits for Bloom to exit, so this must quit even during playback.
    fn quit(&self);
}

/// What Bloom does about updates right now: one thing at a time.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Phase {
    #[default]
    Idle,
    Checking,
    /// 0 to 1; stays 0 while the size is unknown.
    Downloading { progress: f64 },
    /// The installer waits for Bloom to exit.
    Launched,
}

/// What the last check of the channel found.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Known {
    /// Nothing was read yet, or reading it failed.
    #[default]
    Nothing,
    /// The startup check was left out, because the last one is recent.
    Skipped,
    UpToDate,
    Newer(Box<Manifest>),
}

/// Everything there is to know about updates, in one place and under one lock. The words for it
/// are the UI's.
#[derive(Clone, Debug, PartialEq)]
pub struct UpdateState {
    /// The channel Bloom follows. `known` is always about this one.
    pub channel: UpdateChannel,
    /// Chosen during a check or download, and followed when that ends.
    pub next_channel: Option<UpdateChannel>,
    pub phase: Phase,
    pub known: Known,
    /// Why the last check or install failed.
    pub error: Option<UpdateError>,
    pub eligibility: InstallEligibility,
    pub show_startup_popup: bool,
}

impl UpdateState {
    pub fn new(channel: UpdateChannel, eligibility: InstallEligibility) -> Self {
        Self { channel, next_channel: None, phase: Phase::Idle, known: Known::Nothing, error: None, eligibility, show_startup_popup: false }
    }

    /// The newer build on offer.
    pub fn found(&self) -> Option<&Manifest> { if let Known::Newer(manifest) = &self.known { Some(manifest) } else { None } }

    /// Whether Bloom can install the update itself.
    pub fn can_install(&self) -> bool { self.eligibility == InstallEligibility::Supported }
    pub fn is_package_managed(&self) -> bool { matches!(self.eligibility, InstallEligibility::PackageManaged(_)) }

    fn start_check(&mut self) { (self.phase, self.error, self.show_startup_popup) = (Phase::Checking, None, false); }

    /// What was known belongs to the channel left behind.
    fn follow(&mut self, channel: UpdateChannel) {
        (self.channel, self.next_channel, self.known, self.error, self.show_startup_popup) = (channel, None, Known::Nothing, None, false);
    }

    fn page_url(&self) -> String {
        const RELEASES: &str = "https://github.com/crowquillx/Bloom/releases";
        match self.found().map(|manifest| manifest.release_tag.as_str()) {
            Some(tag) if !tag.is_empty() => format!("{RELEASES}/tag/{tag}"),
            _ => RELEASES.into(),
        }
    }
}

const STARTUP_CHECK_INTERVAL: SignedDuration = SignedDuration::from_hours(12);

/// Checks for updates and installs them. Clones share the state.
#[derive(Clone)]
pub struct Updates(Arc<Shared>);

struct Shared {
    state: Observable<UpdateState>,
    config: Config,
    build: Build,
    source: Box<dyn ManifestSource>,
    installer: Box<dyn Installer>,
    executor: Executor,
    host: Box<dyn UpdateHost>,
    startup_done: AtomicBool,
    /// Bloom quits: whatever runs ends, and nothing else starts.
    quitting: CancelToken,
    /// Held while the channel is saved, so that the last one chosen is the one that stays.
    saving: Mutex<()>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Origin { Startup, Manual }

impl Updates {
    /// `http` must be a transport without a session: it talks to GitHub.
    pub fn new(http: HttpTransport, config: Config, executor: Executor, notifier: Notifier, host: impl UpdateHost + 'static) -> Self {
        let installer = NsisInstaller::new(http.clone(), config.paths());
        Self::with_parts(GitHubManifests::new(http), installer, Build::current(), config, executor, notifier, host)
    }

    pub fn with_parts(
        source: impl ManifestSource + 'static, installer: impl Installer + 'static, build: Build, config: Config,
        executor: Executor, notifier: Notifier, host: impl UpdateHost + 'static,
    ) -> Self {
        let state = UpdateState::new(config.update_channel(), installer.eligibility());
        Self(Arc::new(Shared {
            state: Observable::new(state, notifier), config, build, source: Box::new(source), installer: Box::new(installer),
            executor, host: Box::new(host), startup_done: AtomicBool::new(false), quitting: CancelToken::new(), saving: Mutex::default(),
        }))
    }

    pub fn state(&self) -> &Observable<UpdateState> { &self.0.state }

    /// The running build.
    pub fn build(&self) -> &Build { &self.0.build }

    /// The check at startup: once per run, if the user opted in, and at most every 12 hours. It may
    /// raise the popup.
    pub fn check_at_startup(&self) {
        if self.0.startup_done.swap(true, Ordering::Relaxed) || !self.0.config.auto_update_check_enabled() { return; }
        if self.0.checked_recently() {
            self.0.state.update_if(|state| {
                let is_new = state.phase == Phase::Idle && state.known == Known::Nothing && state.error.is_none();
                if is_new { state.known = Known::Skipped; }
                is_new
            });
            return;
        }
        self.0.check(Origin::Startup);
    }

    /// The check the user asks for. Dropped while something else runs.
    pub fn check(&self) { self.0.check(Origin::Manual); }

    /// Follows another channel and checks it. A running check or download finishes first.
    pub fn set_channel(&self, channel: UpdateChannel) {
        let (mut followed, mut checking) = (false, false);
        self.0.state.update_if(|state| {
            if matches!(state.phase, Phase::Checking | Phase::Downloading { .. }) {
                let next = Some(channel).filter(|channel| *channel != state.channel);
                return std::mem::replace(&mut state.next_channel, next) != next;
            }
            if channel == state.channel { return false; }
            state.follow(channel);
            (followed, checking) = (true, state.phase == Phase::Idle);
            if checking { state.start_check(); }
            true
        });
        if followed { self.0.save_channel(); }
        if checking { self.0.fetch(channel, Origin::Manual); }
    }

    /// Installs the update, or opens its page where Bloom cannot. Bloom quits once the installer runs.
    pub fn install(&self) {
        let (mut job, mut elsewhere) = (None, false);
        self.0.state.update_if(|state| {
            if state.phase != Phase::Idle { return false; }
            let Some(manifest) = state.found() else { state.error = Some(UpdateError::NothingToInstall); return true };
            if !state.can_install() { elsewhere = true; return false; }
            job = Some((manifest.clone(), state.channel));
            (state.phase, state.error) = (Phase::Downloading { progress: 0.0 }, None);
            true
        });
        if elsewhere { return self.open_download_page(); }
        let Some((manifest, channel)) = job else { return };
        let shared = self.0.clone();
        self.0.executor.spawn(move || shared.install(&manifest, channel));
    }

    /// Hides the popup and does not raise it for this build again.
    pub fn dismiss_startup_popup(&self) {
        let marker = self.0.state.update(|state| {
            state.show_startup_popup = false;
            state.found().map(Manifest::marker)
        });
        if let Some(marker) = marker { self.0.config.set_skipped_update_version(&marker); }
    }

    /// Opens the release's page, or the list of releases.
    pub fn open_download_page(&self) { self.0.host.open_url(&self.0.state.read(UpdateState::page_url)); }

    pub fn open_installer_download(&self) { self.open_asset(|manifest| &manifest.installer.url); }
    pub fn open_portable_download(&self) { self.open_asset(|manifest| &manifest.portable.url); }

    fn open_asset(&self, url: fn(&Manifest) -> &String) {
        match self.0.state.read(|state| state.found().map(|manifest| url(manifest).clone())).filter(|url| !url.is_empty()) {
            Some(url) => self.0.host.open_url(&url),
            None => self.open_download_page(),
        }
    }

    /// Stops a running check or download, which removes its partial file, and lets no other start.
    /// For when Bloom quits.
    pub fn cancel(&self) { self.0.quitting.cancel(); }
}

impl Shared {
    fn checked_recently(&self) -> bool {
        let last = self.config.last_update_check_at().parse::<Timestamp>();
        last.is_ok_and(|last| Timestamp::now().duration_since(last) < STARTUP_CHECK_INTERVAL)
    }

    fn save_channel(&self) {
        let _one = self.saving.lock().unwrap();
        self.config.set_update_channel(self.state.read(|state| state.channel));
    }

    fn check(self: &Arc<Self>, origin: Origin) {
        let eligibility = self.installer.eligibility();
        let mut channel = None;
        self.state.update_if(|state| {
            if state.phase != Phase::Idle || self.quitting.is_canceled() { return false; }
            state.eligibility = eligibility;
            state.start_check();
            channel = Some(state.channel);
            true
        });
        if let Some(channel) = channel { self.fetch(channel, origin); }
    }

    /// Reads the channel's manifest. The phase is `Checking` already.
    fn fetch(self: &Arc<Self>, channel: UpdateChannel, origin: Origin) {
        let shared = self.clone();
        self.executor.spawn(move || {
            let outcome = shared.source.fetch(channel, &shared.quitting);
            shared.finish_check(channel, outcome, origin);
        });
    }

    fn finish_check(self: &Arc<Self>, channel: UpdateChannel, outcome: Result<Manifest, UpdateError>, origin: Origin) {
        if outcome != Err(UpdateError::Canceled) {
            let now = Timestamp::now().round(Unit::Second).unwrap_or_default();
            self.config.set_last_update_check_at(&now.to_string());
        }
        let (is_playing, skipped) = (self.host.is_playing(), self.config.skipped_update_version());
        self.finish(Phase::Idle, |state| match outcome {
            Err(UpdateError::Canceled) => {}
            Err(error) => {
                log::warn!(target: LOG, "{error}");
                (state.known, state.error) = (Known::Nothing, Some(error));
            }
            Ok(manifest) if is_newer(&manifest, &self.build, channel) => {
                state.show_startup_popup = origin == Origin::Startup && !is_playing && manifest.marker() != skipped;
                state.known = Known::Newer(Box::new(manifest));
            }
            Ok(_) => state.known = Known::UpToDate,
        });
    }

    /// Ends a check or download. The channel chosen meanwhile is followed in the same step, so that
    /// nobody sees it with the other one's build.
    fn finish(self: &Arc<Self>, phase: Phase, outcome: impl FnOnce(&mut UpdateState)) {
        let (mut followed, mut checking) = (None, false);
        self.state.update(|state| {
            state.phase = phase;
            outcome(state);
            followed = state.next_channel.take();
            let Some(channel) = followed else { return };
            state.follow(channel);
            checking = phase == Phase::Idle && !self.quitting.is_canceled();
            if checking { state.start_check(); }
        });
        let Some(channel) = followed else { return };
        self.save_channel();
        if checking { self.fetch(channel, Origin::Manual); }
    }

    fn install(self: &Arc<Self>, manifest: &Manifest, channel: UpdateChannel) {
        let outcome = self.installer.install(manifest, channel, &self.quitting, &mut |received, total| {
            let now = total.filter(|total| *total > 0).map_or(0.0, |total| received as f64 / total as f64);
            // Chunks are small; the bar does not need every one.
            self.state.update_if(|state| {
                let Phase::Downloading { progress } = &mut state.phase else { return false };
                let changed = now >= 1.0 || (now - *progress).abs() >= 0.002;
                if changed { *progress = now; }
                changed
            });
        });
        let launched = outcome.is_ok();
        self.finish(if launched { Phase::Launched } else { Phase::Idle }, |state| if let Err(error) = outcome && error != UpdateError::Canceled {
            log::warn!(target: LOG, "{error}");
            state.error = Some(error);
        });
        if launched { self.host.quit(); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::tests::manifest;
    use bloom_config::Paths;
    use bloom_rt::Timers;
    use std::sync::mpsc;

    #[derive(Default)]
    struct Script {
        manifest: Mutex<Option<Manifest>>,
        fetched: Mutex<Vec<UpdateChannel>>,
        playing: AtomicBool,
        opened: Mutex<Vec<String>>,
        quits: Mutex<u32>,
        eligibility: Mutex<Option<InstallEligibility>>,
        install_error: Mutex<Option<UpdateError>>,
        /// Holds every fetch until told to go on.
        gate: Mutex<Option<mpsc::Receiver<()>>>,
        installs: Mutex<Vec<(String, UpdateChannel)>>,
        /// Runs in the middle of a download.
        during_install: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    }

    #[derive(Clone)]
    struct Fake(Arc<Script>);

    impl ManifestSource for Fake {
        fn fetch(&self, channel: UpdateChannel, _: &CancelToken) -> Result<Manifest, UpdateError> {
            self.0.fetched.lock().unwrap().push(channel);
            if let Some(gate) = &*self.0.gate.lock().unwrap() { gate.recv().unwrap(); }
            let build = self.0.manifest.lock().unwrap().clone();
            build.map(|build| Manifest { channel, ..build }).ok_or_else(|| "Update check failed with HTTP 500".into())
        }
    }

    impl Installer for Fake {
        fn eligibility(&self) -> InstallEligibility { self.0.eligibility.lock().unwrap().clone().unwrap_or(InstallEligibility::Supported) }
        fn install(&self, manifest: &Manifest, channel: UpdateChannel, _: &CancelToken, progress: &mut dyn FnMut(u64, Option<u64>)) -> Result<(), UpdateError> {
            self.0.installs.lock().unwrap().push((manifest.version.clone(), channel));
            progress(1, Some(4));
            let during = self.0.during_install.lock().unwrap().take();
            if let Some(during) = during { during(); }
            self.0.install_error.lock().unwrap().take().map_or(Ok(()), Err)
        }
    }

    impl UpdateHost for Fake {
        fn is_playing(&self) -> bool { self.0.playing.load(Ordering::Relaxed) }
        fn open_url(&self, url: &str) { self.0.opened.lock().unwrap().push(url.into()); }
        fn quit(&self) { *self.0.quits.lock().unwrap() += 1; }
    }

    struct Fixture { script: Arc<Script>, config: Config, updates: Updates, _root: tempfile::TempDir }

    fn fixture_on(executor: Executor, build: Build) -> Fixture {
        let (root, script) = (tempfile::tempdir().unwrap(), Arc::<Script>::default());
        let config = Config::open(Paths::under(root.path()), Timers::manual());
        *script.manifest.lock().unwrap() = Some(manifest(UpdateChannel::Stable, "99.99.99"));
        let fake = Fake(script.clone());
        let updates = Updates::with_parts(fake.clone(), fake.clone(), build, config.clone(), executor, Notifier::new(), fake);
        Fixture { script, config, updates, _root: root }
    }

    fn fixture() -> Fixture { fixture_on(Executor::inline(), Build { version: "0.8.0".into(), channel: UpdateChannel::Stable, id: "0.8.0".into() }) }

    impl Fixture {
        fn state(&self) -> UpdateState { self.updates.state().get() }
        fn offered(&self) -> Option<String> { self.state().found().map(|manifest| manifest.version.clone()) }
        fn fetched(&self) -> Vec<UpdateChannel> { self.script.fetched.lock().unwrap().clone() }
    }

    #[test]
    fn the_startup_check_is_opt_in() {
        let fixture = fixture();
        assert!(!fixture.config.auto_update_check_enabled());
        fixture.updates.check_at_startup();
        assert!(fixture.fetched().is_empty());
        assert!(fixture.offered().is_none() && !fixture.state().show_startup_popup);
    }

    #[test]
    fn a_new_update_raises_the_popup_once() {
        let fixture = fixture();
        fixture.config.set_auto_update_check_enabled(true);
        fixture.updates.check_at_startup();
        let state = fixture.state();
        assert!(state.show_startup_popup && state.phase == Phase::Idle);
        assert_eq!(state.found().unwrap().version, "99.99.99");
        // Written the way the Qt version did, to the second.
        let last = fixture.config.last_update_check_at();
        assert!(last.len() == 20 && last.ends_with('Z') && fixture.updates.0.checked_recently(), "{last}");

        fixture.updates.dismiss_startup_popup();
        assert!(!fixture.state().show_startup_popup && fixture.offered().is_some());
        assert_eq!(fixture.config.skipped_update_version(), "stable:99.99.99:build-2");
        fixture.updates.check_at_startup();
        assert_eq!(fixture.fetched().len(), 1);
        fixture.updates.0.check(Origin::Startup);
        assert!(fixture.offered().is_some() && !fixture.state().show_startup_popup);
    }

    #[test]
    fn neither_playback_nor_a_manual_check_raises_the_popup() {
        let fixture = fixture();
        fixture.updates.check();
        assert!(fixture.offered().is_some() && !fixture.state().show_startup_popup);
        fixture.script.playing.store(true, Ordering::Relaxed);
        fixture.updates.0.check(Origin::Startup);
        assert!(fixture.offered().is_some() && !fixture.state().show_startup_popup);
    }

    #[test]
    fn a_recent_check_holds_back_the_startup_check_only() {
        let recent = fixture();
        recent.config.set_auto_update_check_enabled(true);
        recent.config.set_last_update_check_at(&Timestamp::now().to_string());
        recent.updates.check_at_startup();
        assert!(recent.fetched().is_empty());
        assert_eq!(recent.state().known, Known::Skipped);
        recent.updates.check();
        assert_eq!(recent.fetched(), [UpdateChannel::Stable]);
        assert!(recent.offered().is_some());

        for (last, checks) in [("2020-01-01T00:00:00Z", 1), ("nonsense", 1), ("", 1)] {
            let fixture = fixture();
            fixture.config.set_auto_update_check_enabled(true);
            fixture.config.set_last_update_check_at(last);
            fixture.updates.check_at_startup();
            assert_eq!(fixture.fetched().len(), checks, "{last}");
        }
    }

    #[test]
    fn a_failed_check_reports_why_and_forgets_the_update() {
        let fixture = fixture();
        fixture.updates.check();
        *fixture.script.manifest.lock().unwrap() = None;
        fixture.updates.check();
        let state = fixture.state();
        assert_eq!((state.phase, state.known, state.error), (Phase::Idle, Known::Nothing, Some("Update check failed with HTTP 500".into())));
        fixture.updates.install();
        assert_eq!((fixture.state().phase, fixture.state().error), (Phase::Idle, Some(UpdateError::NothingToInstall)));
    }

    #[test]
    fn switching_channels_checks_the_new_one() {
        let fixture = fixture();
        *fixture.script.manifest.lock().unwrap() = Some(manifest(UpdateChannel::Dev, "0.0.1"));
        fixture.updates.set_channel(UpdateChannel::Stable);
        assert!(fixture.fetched().is_empty());
        fixture.updates.set_channel(UpdateChannel::Dev);
        assert_eq!((fixture.fetched(), fixture.config.update_channel()), (vec![UpdateChannel::Dev], UpdateChannel::Dev));
        assert_eq!((fixture.state().channel, fixture.state().known), (UpdateChannel::Dev, Known::UpToDate));
        *fixture.script.manifest.lock().unwrap() = Some(manifest(UpdateChannel::Dev, "0.8.0"));
        fixture.updates.check();
        assert!(fixture.offered().is_some());
    }

    #[test]
    fn a_channel_chosen_during_a_check_waits_for_it() {
        let executor = Executor::new("test", 1);
        let fixture = fixture_on(executor.clone(), Build { version: "0.8.0".into(), channel: UpdateChannel::Stable, id: String::new() });
        let (go, gate) = mpsc::channel();
        *fixture.script.gate.lock().unwrap() = Some(gate);
        fixture.updates.check();
        // A second check while one runs is dropped.
        fixture.updates.check();
        fixture.updates.set_channel(UpdateChannel::Dev);
        assert_eq!((fixture.config.update_channel(), fixture.state().next_channel), (UpdateChannel::Stable, Some(UpdateChannel::Dev)));
        go.send(()).unwrap();
        go.send(()).unwrap();
        // The first job queues the second, so two rounds see both done.
        for _ in 0..2 { finish_jobs(&executor); }
        assert_eq!(fixture.fetched(), [UpdateChannel::Stable, UpdateChannel::Dev]);
        let state = fixture.state();
        assert_eq!((fixture.config.update_channel(), state.channel, state.next_channel, state.phase), (UpdateChannel::Dev, UpdateChannel::Dev, None, Phase::Idle));
    }

    #[test]
    fn a_launched_installer_quits_bloom() {
        let fixture = fixture();
        *fixture.script.install_error.lock().unwrap() = Some("Update download timed out.".into());
        fixture.updates.check();
        fixture.updates.install();
        let state = fixture.state();
        assert_eq!((state.phase, state.error), (Phase::Idle, Some("Update download timed out.".into())));
        assert_eq!((fixture.offered().as_deref(), *fixture.script.quits.lock().unwrap()), (Some("99.99.99"), 0));

        fixture.updates.install();
        let state = fixture.state();
        assert_eq!((state.phase, state.error), (Phase::Launched, None));
        assert_eq!(*fixture.script.quits.lock().unwrap(), 1);
        // Nothing starts once the installer waits for Bloom to exit.
        fixture.updates.install();
        fixture.updates.check();
        assert_eq!((*fixture.script.quits.lock().unwrap(), fixture.fetched().len()), (1, 1));
    }

    #[test]
    fn other_installs_open_the_release_page() {
        let fixture = fixture();
        let reason = "Bloom was installed with Scoop. Run \"scoop update bloom\" to update.";
        *fixture.script.eligibility.lock().unwrap() = Some(InstallEligibility::PackageManaged(reason.into()));
        fixture.updates.open_installer_download();
        fixture.updates.check();
        let state = fixture.state();
        assert_eq!((state.can_install(), state.is_package_managed()), (false, true));
        fixture.updates.install();
        fixture.updates.open_installer_download();
        fixture.updates.open_portable_download();
        let releases = "https://github.com/crowquillx/Bloom/releases";
        assert_eq!(*fixture.script.opened.lock().unwrap(), [
            releases.to_owned(), format!("{releases}/tag/v99.99.99"), format!("{releases}/download/v99.99.99/Bloom-Setup.exe"),
            format!("{releases}/download/v99.99.99/Bloom-Windows.zip"),
        ]);
        assert_eq!(fixture.state().phase, Phase::Idle);
        assert!(fixture.script.installs.lock().unwrap().is_empty());
    }

    /// One round through the executor's only thread.
    fn finish_jobs(executor: &Executor) {
        let (done, wait) = mpsc::channel();
        executor.spawn(move || done.send(()).unwrap());
        wait.recv().unwrap();
    }

    #[test]
    fn an_install_cannot_start_during_a_check() {
        let executor = Executor::new("test", 1);
        let fixture = fixture_on(executor.clone(), Build { version: "0.8.0".into(), channel: UpdateChannel::Stable, id: String::new() });
        fixture.updates.check();
        finish_jobs(&executor);
        let (go, gate) = mpsc::channel();
        *fixture.script.gate.lock().unwrap() = Some(gate);
        *fixture.script.manifest.lock().unwrap() = None;
        fixture.updates.check();
        fixture.updates.install();
        assert_eq!(fixture.state().phase, Phase::Checking);
        go.send(()).unwrap();
        finish_jobs(&executor);
        finish_jobs(&executor);
        let state = fixture.state();
        assert_eq!((state.phase, state.known, state.error), (Phase::Idle, Known::Nothing, Some("Update check failed with HTTP 500".into())));
        assert!(fixture.script.installs.lock().unwrap().is_empty());
        assert_eq!(*fixture.script.quits.lock().unwrap(), 0);
    }

    /// Checks, then installs, and runs `during` in the middle of the download.
    fn install_and(fixture: &Fixture, during: impl FnOnce(&Updates) + Send + 'static) {
        fixture.updates.check();
        let updates = fixture.updates.clone();
        *fixture.script.during_install.lock().unwrap() = Some(Box::new(move || during(&updates)));
        fixture.updates.install();
    }

    #[test]
    fn a_channel_chosen_during_a_download_waits_for_it() {
        let fixture = fixture();
        *fixture.script.install_error.lock().unwrap() = Some("Update download timed out.".into());
        install_and(&fixture, |updates| {
            updates.set_channel(UpdateChannel::Dev);
            // Neither does a check start next to the download.
            updates.check();
            let state = updates.state().get();
            assert_eq!((state.channel, state.next_channel, state.phase), (UpdateChannel::Stable, Some(UpdateChannel::Dev), Phase::Downloading { progress: 0.25 }));
            assert_eq!(state.found().unwrap().channel, UpdateChannel::Stable);
        });
        let state = fixture.state();
        assert_eq!((state.channel, state.next_channel, state.phase, state.error.clone()), (UpdateChannel::Dev, None, Phase::Idle, None));
        assert_eq!(state.found().unwrap().channel, UpdateChannel::Dev);
        assert_eq!((fixture.fetched(), fixture.config.update_channel()), (vec![UpdateChannel::Stable, UpdateChannel::Dev], UpdateChannel::Dev));
        fixture.updates.install();
        assert_eq!(*fixture.script.installs.lock().unwrap(), [("99.99.99".to_owned(), UpdateChannel::Stable), ("99.99.99".to_owned(), UpdateChannel::Dev)]);
    }

    #[test]
    fn a_channel_chosen_before_the_installer_starts_is_saved() {
        let fixture = fixture();
        install_and(&fixture, |updates| updates.set_channel(UpdateChannel::Dev));
        assert_eq!((fixture.state().phase, fixture.config.update_channel()), (Phase::Launched, UpdateChannel::Dev));
        assert_eq!((fixture.fetched().len(), *fixture.script.quits.lock().unwrap()), (1, 1));
    }

    #[test]
    fn choosing_the_same_channel_again_takes_the_change_back() {
        let fixture = fixture();
        install_and(&fixture, |updates| { updates.set_channel(UpdateChannel::Dev); updates.set_channel(UpdateChannel::Stable); });
        assert_eq!((fixture.state().channel, fixture.config.update_channel()), (UpdateChannel::Stable, UpdateChannel::Stable));
    }

    #[test]
    fn a_new_channel_never_shows_the_old_ones_build() {
        let executor = Executor::new("test", 1);
        let fixture = fixture_on(executor.clone(), Build { version: "0.8.0".into(), channel: UpdateChannel::Stable, id: String::new() });
        fixture.updates.check();
        finish_jobs(&executor);
        assert!(fixture.offered().is_some());
        let (go, gate) = mpsc::channel();
        *fixture.script.gate.lock().unwrap() = Some(gate);
        fixture.updates.set_channel(UpdateChannel::Dev);
        let state = fixture.state();
        assert_eq!((state.channel, state.phase, state.known), (UpdateChannel::Dev, Phase::Checking, Known::Nothing));
        go.send(()).unwrap();
        finish_jobs(&executor);
    }

    #[test]
    fn nothing_starts_once_bloom_quits() {
        let fixture = fixture();
        fixture.updates.cancel();
        fixture.updates.check();
        assert!(fixture.fetched().is_empty());
    }
}
