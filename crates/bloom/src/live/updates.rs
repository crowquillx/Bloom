//! New versions of Bloom: what is known about them, the notice at startup, and links to the
//! release.

use super::{Live, Post, WAKE};
use crate::app::{Bloom, Page};
use crate::ui::dialog::Dialog;
use bloom_config::Config;
use bloom_config::config::UpdateChannel;
use bloom_http::HttpTransport;
use bloom_rt::Executor;
use bloom_updates::{InstallEligibility, Known, Phase, UpdateHost, UpdateState, Updates};
use rune::Tx;

struct Host(Post);

impl UpdateHost for Host {
    /// The notice waits for the end of a film by itself.
    fn is_playing(&self) -> bool { false }
    fn open_url(&self, url: &str) {
        let url = url.to_owned();
        self.0.send(move |s, tx| {
            let opened = tx.open_url_then(&url, |s: &mut Bloom, result, tx| if result.is_err() { s.toast("There is no browser to open this in.", tx); });
            if opened.is_err() { s.toast("There is no browser to open this in.", tx); }
        });
    }
    fn quit(&self) { self.0.send(|s, tx| { s.config.flush(); tx.quit(); }); }
}

/// GitHub gets its own transport: it must never see a server's session.
pub fn start(config: &Config, transport: HttpTransport, post: &Post) -> Updates { Updates::new(transport, config.clone(), Executor::new("bloom-updates", 1), WAKE.clone(), Host(post.clone())) }

fn with(s: &Bloom, run: impl FnOnce(&Updates)) { if let Some(Live { updates, .. }) = &s.live { run(updates); } }

pub fn check_at_startup(s: &Bloom) { with(s, Updates::check_at_startup); }
pub fn check(s: &Bloom) { with(s, Updates::check); }
pub fn install(s: &Bloom) { with(s, Updates::install); }
pub fn open_page(s: &Bloom) { with(s, Updates::open_download_page); }
pub fn open_installer(s: &Bloom) { with(s, Updates::open_installer_download); }
pub fn open_portable(s: &Bloom) { with(s, Updates::open_portable_download); }
pub fn set_channel(s: &Bloom, channel: UpdateChannel) { with(s, |updates| updates.set_channel(channel)); }

pub fn poll(s: &mut Bloom, tx: &mut Tx) -> bool {
    let mut changed = false;
    if let Some(live) = &mut s.live {
        let version = live.updates.state().version();
        if live.known_update != version { (live.known_update, s.update, changed) = (version, Some(live.updates.state().get()), true); }
    }
    offer(s, tx) | changed
}

/// Says that there is a new version, once nothing else is going on.
fn offer(s: &mut Bloom, tx: &mut Tx) -> bool {
    let Some(update) = s.update.as_mut().filter(|update| update.show_startup_popup) else { return false };
    if matches!(s.page, Page::Player | Page::After) || s.menu.is_some() || s.dialog.is_some() || s.request.is_some() || s.grid.panel.is_some() || s.onboarding.is_some() || s.saver.is_some() { return false; }
    // Shown once for each version, whatever the answer.
    update.show_startup_popup = false;
    let dialog = notice(update, &s.focused);
    with(s, Updates::dismiss_startup_popup);
    s.open_dialog(dialog, tx);
    true
}

/// One line about where updates stand.
pub fn status(update: &UpdateState) -> String {
    match (&update.phase, &update.error, &update.known) {
        (Phase::Checking, ..) => "Checking for updates…".into(),
        (Phase::Downloading { .. }, ..) => "Downloading the installer…".into(),
        (Phase::Launched, ..) => "The installer starts once Bloom has closed.".into(),
        (Phase::Idle, Some(error), _) => error.to_string(),
        (Phase::Idle, None, Known::Nothing) => "Bloom has not looked yet this time.".into(),
        (Phase::Idle, None, Known::Skipped) => "Bloom looked not long ago, so it did not look again.".into(),
        (Phase::Idle, None, Known::UpToDate) => "Bloom is up to date.".into(),
        (Phase::Idle, None, Known::Newer(manifest)) => match &update.eligibility {
            InstallEligibility::Supported => format!("Update {} is available.", manifest.version),
            InstallEligibility::NotifyOnly(reason) | InstallEligibility::PackageManaged(reason) => reason.clone(),
        },
    }
}

const NOTES: usize = 420;

fn notice(update: &UpdateState, opener: &str) -> Dialog {
    let (version, mut notes) = update.found().map(|manifest| (manifest.version.clone(), manifest.notes.trim().to_owned())).unwrap_or_default();
    if notes.chars().count() > NOTES { notes = format!("{}…", notes.chars().take(NOTES).collect::<String>().trim_end()); }
    let how = if update.can_install() { "Bloom downloads it, closes, and opens again when it is installed.".to_owned() } else { status(update) };
    let message = [notes, how].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join("\n\n");
    let title = format!("Bloom {version} is here");
    if update.is_package_managed() { return Dialog::note(title, message, opener); }
    if update.can_install() { return Dialog::confirm(title, message, "Install", opener, |s, _| install(s)).cancel("Later"); }
    Dialog::confirm(title, message, "Open the download page", opener, |s, _| open_page(s)).cancel("Later")
}

/// A version that can be installed.
pub fn demo() -> UpdateState {
    use bloom_updates::{Asset, Manifest};
    let asset = |name: &str| Asset { url: format!("https://github.com/crowquillx/Bloom/releases/download/v2.0.0/{name}"), filename: name.into(), sha256: String::new() };
    UpdateState {
        show_startup_popup: true,
        known: Known::Newer(Box::new(Manifest { version: "2.0.0".into(), notes: "Everything is new.".into(), installer: asset("Bloom-Setup.exe"), portable: asset("Bloom.zip"), ..Manifest::default() })),
        ..UpdateState::new(UpdateChannel::Stable, InstallEligibility::Supported)
    }
}
