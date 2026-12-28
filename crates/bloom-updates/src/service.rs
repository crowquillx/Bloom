use std::sync::{Arc, Mutex, MutexGuard};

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

#[derive(Clone, Debug, PartialEq)]
pub struct UpdateState {
    pub channel: UpdateChannel,
    pub checking: bool,
    pub update_available: bool,
    /// What the last successful check read, newer or not.
    pub manifest: Option<Manifest>,
    pub eligibility: InstallEligibility,
    pub show_startup_popup: bool,
    pub downloading: bool,
    /// 0 to 1; stays 0 while the size is unknown.
    pub progress: f64,
    /// Bloom is about to quit.
    pub installer_launched: bool,
    /// One line about where updates stand. Holds the error after a failure.
    pub status: String,
    pub error: String,
}

impl UpdateState {
    /// Whether Bloom can install the update itself.
    pub fn can_install(&self) -> bool { self.eligibility == InstallEligibility::Supported }
    pub fn is_package_managed(&self) -> bool { matches!(self.eligibility, InstallEligibility::PackageManaged(_)) }

    fn set_error(&mut self, error: &str) {
        self.error = error.to_owned();
        if !error.is_empty() { self.status = error.to_owned(); }
    }

    fn page_url(&self) -> String {
        const RELEASES: &str = "https://github.com/crowquillx/Bloom/releases";
        match self.manifest.as_ref().map(|manifest| manifest.release_tag.as_str()) {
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
    work: Mutex<Work>,
}

#[derive(Default)]
struct Work {
    startup_done: bool,
    /// Chosen while a check ran; applied when it ends.
    pending_channel: Option<UpdateChannel>,
    cancel: CancelToken,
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
        let state = UpdateState {
            channel: config.update_channel(), checking: false, update_available: false, manifest: None,
            eligibility: installer.eligibility(), show_startup_popup: false, downloading: false, progress: 0.0,
            installer_launched: false, status: String::new(), error: String::new(),
        };
        Self(Arc::new(Shared {
            state: Observable::new(state, notifier), config, build, source: Box::new(source), installer: Box::new(installer),
            executor, host: Box::new(host), work: Mutex::default(),
        }))
    }

    pub fn state(&self) -> &Observable<UpdateState> { &self.0.state }

    /// The running build.
    pub fn build(&self) -> &Build { &self.0.build }

    /// The check at startup: once per run, if the user opted in, and at most every 12 hours. It may
    /// raise the popup.
    pub fn check_at_startup(&self) {
        if std::mem::replace(&mut self.0.lock().startup_done, true) || !self.0.config.auto_update_check_enabled() { return; }
        if self.0.checked_recently() {
            return self.0.state.update(|state| state.status = "Update check skipped recently.".into());
        }
        self.0.check(Origin::Startup);
    }

    /// The check the user asks for.
    pub fn check(&self) { self.0.check(Origin::Manual); }

    /// Follows another channel and checks it. A running check finishes first.
    pub fn set_channel(&self, channel: UpdateChannel) {
        let mut work = self.0.lock();
        if channel == self.0.config.update_channel() { work.pending_channel = None; return; }
        if self.0.state.read(|state| state.checking) { work.pending_channel = Some(channel); return; }
        drop(work);
        self.0.switch_channel(channel);
    }

    /// Installs the update, or opens its page where Bloom cannot. Bloom quits once the installer runs.
    pub fn install(&self) {
        let mut manifest = None;
        self.0.state.update_if(|state| {
            if state.installer_launched || state.downloading { return false; }
            if !state.update_available { state.set_error("No update is currently available."); return true; }
            manifest = state.manifest.clone();
            if !state.can_install() { return false; }
            (state.downloading, state.progress) = (true, 0.0);
            state.set_error("");
            state.status = "Downloading update installer...".into();
            true
        });
        let Some(manifest) = manifest else { return };
        if !self.0.state.read(UpdateState::can_install) { return self.open_download_page(); }
        let (shared, cancel) = (self.0.clone(), self.0.lock().cancel.clone());
        self.0.executor.spawn(move || shared.install(&manifest, &cancel));
    }

    /// Hides the popup and does not raise it for this build again.
    pub fn dismiss_startup_popup(&self) {
        let marker = self.0.state.update(|state| {
            state.show_startup_popup = false;
            state.manifest.as_ref().filter(|_| state.update_available).map(Manifest::marker)
        });
        if let Some(marker) = marker { self.0.config.set_skipped_update_version(&marker); }
    }

    /// Opens the release's page, or the list of releases.
    pub fn open_download_page(&self) { self.0.host.open_url(&self.0.state.read(UpdateState::page_url)); }

    pub fn open_installer_download(&self) { self.open_asset(|manifest| &manifest.installer.url); }
    pub fn open_portable_download(&self) { self.open_asset(|manifest| &manifest.portable.url); }

    fn open_asset(&self, url: fn(&Manifest) -> &String) {
        match self.0.state.read(|state| state.manifest.as_ref().map(|manifest| url(manifest).clone())).filter(|url| !url.is_empty()) {
            Some(url) => self.0.host.open_url(&url),
            None => self.open_download_page(),
        }
    }

    /// Stops a running check or download, which removes its partial file. For when Bloom quits.
    pub fn cancel(&self) { std::mem::take(&mut self.0.lock().cancel).cancel(); }
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Work> { self.work.lock().unwrap() }

    fn checked_recently(&self) -> bool {
        let last = self.config.last_update_check_at().parse::<Timestamp>();
        last.is_ok_and(|last| Timestamp::now().duration_since(last) < STARTUP_CHECK_INTERVAL)
    }

    fn switch_channel(self: &Arc<Self>, channel: UpdateChannel) {
        self.config.set_update_channel(channel);
        self.state.update(|state| state.channel = channel);
        self.check(Origin::Manual);
    }

    fn check(self: &Arc<Self>, origin: Origin) {
        let eligibility = self.installer.eligibility();
        let started = self.state.update_if(|state| {
            if state.checking || state.downloading || state.installer_launched { return false; }
            (state.checking, state.show_startup_popup, state.progress) = (true, false, 0.0);
            state.eligibility = eligibility;
            state.set_error("");
            state.status = "Checking for updates...".into();
            true
        });
        if !started { return; }
        let (shared, cancel) = (self.clone(), self.lock().cancel.clone());
        self.executor.spawn(move || {
            let channel = shared.config.update_channel();
            let outcome = shared.source.fetch(channel, &cancel);
            shared.finish_check(channel, outcome, origin);
        });
    }

    fn finish_check(self: &Arc<Self>, channel: UpdateChannel, outcome: Result<Manifest, UpdateError>, origin: Origin) {
        if outcome != Err(UpdateError::Canceled) {
            let now = Timestamp::now().round(Unit::Second).unwrap_or_default();
            self.config.set_last_update_check_at(&now.to_string());
        }
        let (is_playing, skipped) = (self.host.is_playing(), self.config.skipped_update_version());
        // Held until `checking` is cleared, so that `set_channel` cannot leave a channel behind.
        let mut work = self.lock();
        self.state.update(|state| {
            state.checking = false;
            match outcome {
                Err(UpdateError::Canceled) => state.status.clear(),
                Err(error) => {
                    log::warn!(target: LOG, "{error}");
                    (state.update_available, state.manifest) = (false, None);
                    state.set_error(&error.to_string());
                }
                Ok(manifest) => {
                    state.update_available = is_newer(&manifest, &self.build, channel);
                    state.status = match &state.eligibility {
                        _ if !state.update_available => "Bloom is up to date.".into(),
                        InstallEligibility::Supported => format!("Update {} is available.", manifest.version),
                        InstallEligibility::NotifyOnly(reason) | InstallEligibility::PackageManaged(reason) => reason.clone(),
                    };
                    state.show_startup_popup = state.update_available && origin == Origin::Startup && !is_playing && manifest.marker() != skipped;
                    state.manifest = Some(manifest);
                }
            }
        });
        let pending = work.pending_channel.take().filter(|channel| *channel != self.config.update_channel());
        drop(work);
        if let Some(channel) = pending { self.switch_channel(channel); }
    }

    fn install(&self, manifest: &Manifest, cancel: &CancelToken) {
        let outcome = self.installer.install(manifest, self.config.update_channel(), cancel, &mut |received, total| {
            let progress = total.filter(|total| *total > 0).map_or(0.0, |total| received as f64 / total as f64);
            // Chunks are small; the bar does not need every one.
            self.state.update_if(|state| {
                let changed = progress >= 1.0 || (progress - state.progress).abs() >= 0.002;
                if changed { state.progress = progress; }
                changed
            });
        });
        let launched = outcome.is_ok();
        self.state.update(|state| {
            (state.downloading, state.installer_launched) = (false, launched);
            match outcome {
                Ok(status) => state.status = status,
                Err(UpdateError::Canceled) => state.status.clear(),
                Err(error) => {
                    log::warn!(target: LOG, "{error}");
                    state.set_error(&error.to_string());
                }
            }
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
    use std::sync::atomic::{AtomicBool, Ordering};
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
    }

    #[derive(Clone)]
    struct Fake(Arc<Script>);

    impl ManifestSource for Fake {
        fn fetch(&self, channel: UpdateChannel, _: &CancelToken) -> Result<Manifest, UpdateError> {
            self.0.fetched.lock().unwrap().push(channel);
            if let Some(gate) = &*self.0.gate.lock().unwrap() { gate.recv().unwrap(); }
            self.0.manifest.lock().unwrap().clone().ok_or_else(|| "Update check failed with HTTP 500".into())
        }
    }

    impl Installer for Fake {
        fn eligibility(&self) -> InstallEligibility { self.0.eligibility.lock().unwrap().clone().unwrap_or(InstallEligibility::Supported) }
        fn install(&self, _: &Manifest, _: UpdateChannel, _: &CancelToken, progress: &mut dyn FnMut(u64, Option<u64>)) -> Result<String, UpdateError> {
            progress(1, Some(4));
            match self.0.install_error.lock().unwrap().take() { Some(error) => Err(error), None => Ok("Launching.".into()) }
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
        fn fetched(&self) -> Vec<UpdateChannel> { self.script.fetched.lock().unwrap().clone() }
    }

    #[test]
    fn the_startup_check_is_opt_in() {
        let fixture = fixture();
        assert!(!fixture.config.auto_update_check_enabled());
        fixture.updates.check_at_startup();
        assert!(fixture.fetched().is_empty());
        assert!(!fixture.state().update_available && !fixture.state().show_startup_popup);
    }

    #[test]
    fn a_new_update_raises_the_popup_once() {
        let fixture = fixture();
        fixture.config.set_auto_update_check_enabled(true);
        fixture.updates.check_at_startup();
        let state = fixture.state();
        assert!(state.update_available && state.show_startup_popup && !state.checking);
        assert_eq!((state.manifest.unwrap().version.as_str(), state.status.as_str()), ("99.99.99", "Update 99.99.99 is available."));
        // Written the way the Qt version did, to the second.
        let last = fixture.config.last_update_check_at();
        assert!(last.len() == 20 && last.ends_with('Z') && fixture.updates.0.checked_recently(), "{last}");

        fixture.updates.dismiss_startup_popup();
        assert!(!fixture.state().show_startup_popup && fixture.state().update_available);
        assert_eq!(fixture.config.skipped_update_version(), "stable:99.99.99:build-2");
        fixture.updates.check_at_startup();
        assert_eq!(fixture.fetched().len(), 1);
        fixture.updates.0.check(Origin::Startup);
        assert!(fixture.state().update_available && !fixture.state().show_startup_popup);
    }

    #[test]
    fn neither_playback_nor_a_manual_check_raises_the_popup() {
        let fixture = fixture();
        fixture.updates.check();
        assert!(fixture.state().update_available && !fixture.state().show_startup_popup);
        fixture.script.playing.store(true, Ordering::Relaxed);
        fixture.updates.0.check(Origin::Startup);
        assert!(fixture.state().update_available && !fixture.state().show_startup_popup);
    }

    #[test]
    fn a_recent_check_holds_back_the_startup_check_only() {
        let recent = fixture();
        recent.config.set_auto_update_check_enabled(true);
        recent.config.set_last_update_check_at(&Timestamp::now().to_string());
        recent.updates.check_at_startup();
        assert!(recent.fetched().is_empty());
        assert_eq!(recent.state().status, "Update check skipped recently.");
        recent.updates.check();
        assert_eq!(recent.fetched(), [UpdateChannel::Stable]);
        assert!(recent.state().update_available);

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
        assert!(!state.update_available && state.manifest.is_none() && !state.checking);
        assert_eq!((state.error.as_str(), state.status.as_str()), ("Update check failed with HTTP 500", "Update check failed with HTTP 500"));
        fixture.updates.install();
        assert_eq!(fixture.state().error, "No update is currently available.");
    }

    #[test]
    fn switching_channels_checks_the_new_one() {
        let fixture = fixture();
        *fixture.script.manifest.lock().unwrap() = Some(manifest(UpdateChannel::Dev, "0.0.1"));
        fixture.updates.set_channel(UpdateChannel::Stable);
        assert!(fixture.fetched().is_empty());
        fixture.updates.set_channel(UpdateChannel::Dev);
        assert_eq!((fixture.fetched(), fixture.config.update_channel()), (vec![UpdateChannel::Dev], UpdateChannel::Dev));
        assert_eq!((fixture.state().channel, fixture.state().update_available), (UpdateChannel::Dev, false));
        assert_eq!(fixture.state().status, "Bloom is up to date.");
        *fixture.script.manifest.lock().unwrap() = Some(manifest(UpdateChannel::Dev, "0.8.0"));
        fixture.updates.check();
        assert!(fixture.state().update_available);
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
        assert_eq!(fixture.config.update_channel(), UpdateChannel::Stable);
        go.send(()).unwrap();
        go.send(()).unwrap();
        // The first job queues the second, so two rounds through the only thread see both done.
        for _ in 0..2 {
            let (done, wait) = mpsc::channel();
            executor.spawn(move || done.send(()).unwrap());
            wait.recv().unwrap();
        }
        assert_eq!(fixture.fetched(), [UpdateChannel::Stable, UpdateChannel::Dev]);
        assert_eq!((fixture.config.update_channel(), fixture.state().checking), (UpdateChannel::Dev, false));
    }

    #[test]
    fn a_launched_installer_quits_bloom() {
        let fixture = fixture();
        *fixture.script.install_error.lock().unwrap() = Some("Update download timed out.".into());
        fixture.updates.check();
        fixture.updates.install();
        let state = fixture.state();
        assert_eq!((state.error.as_str(), state.downloading, state.installer_launched), ("Update download timed out.", false, false));
        assert_eq!((state.progress, *fixture.script.quits.lock().unwrap()), (0.25, 0));

        fixture.updates.install();
        let state = fixture.state();
        assert_eq!((state.status.as_str(), state.error.as_str(), state.installer_launched), ("Launching.", "", true));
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
        assert_eq!((state.status.as_str(), state.can_install(), state.is_package_managed()), (reason, false, true));
        fixture.updates.install();
        fixture.updates.open_installer_download();
        fixture.updates.open_portable_download();
        let releases = "https://github.com/crowquillx/Bloom/releases";
        assert_eq!(*fixture.script.opened.lock().unwrap(), [
            releases.to_owned(), format!("{releases}/tag/v99.99.99"), format!("{releases}/download/v99.99.99/Bloom-Setup.exe"),
            format!("{releases}/download/v99.99.99/Bloom-Windows.zip"),
        ]);
        assert!(!fixture.state().downloading);
    }
}
