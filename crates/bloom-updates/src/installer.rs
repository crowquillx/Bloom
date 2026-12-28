use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use bloom_config::Paths;
use bloom_http::{CancelToken, HttpTransport};
use sha2::{Digest, Sha256};

use crate::download::{Kind, Limits, download};
use crate::policy::is_allowed_asset_url;
use crate::{LOG, Manifest, UpdateChannel, UpdateError};

/// Whether Bloom can replace itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InstallEligibility {
    Supported,
    /// Only tell the user, and why.
    NotifyOnly(String),
    /// A package manager owns this install; a download would add a second, unmanaged copy.
    PackageManaged(String),
}

/// Installs updates. Blocks.
pub trait Installer: Send + Sync {
    fn eligibility(&self) -> InstallEligibility;

    /// Downloads, verifies and starts the installer, and returns the text to show. Bloom must quit
    /// then. `progress` gets the bytes received and the expected total.
    fn install(
        &self, manifest: &Manifest, channel: UpdateChannel, cancel: &CancelToken, progress: &mut dyn FnMut(u64, Option<u64>),
    ) -> Result<String, UpdateError>;
}

const LIMITS: Limits = Limits {
    total: Duration::from_secs(10 * 60), idle: Duration::from_secs(30), redirects: 5, max_bytes: 1024 * 1024 * 1024,
};

/// Judges a URL, given whether a redirect led there.
type UrlRule = dyn Fn(&str, bool) -> bool + Send + Sync;

/// Runs the NSIS installer over the registered Windows install. Other installs are only notified.
pub struct NsisInstaller {
    http: HttpTransport,
    updates_dir: PathBuf,
    limits: Limits,
    is_allowed: Arc<UrlRule>,
}

impl NsisInstaller {
    pub fn new(http: HttpTransport, paths: &Paths) -> Self {
        // Qt's `AppLocalDataLocation`, so that downloads of the Qt version are cleaned up too.
        let updates_dir = paths.data_home.join("Bloom").join("Bloom").join("updates");
        Self { http, updates_dir, limits: LIMITS, is_allowed: Arc::new(is_allowed_asset_url) }
    }

    /// Returns the path of the complete, verified installer.
    fn fetch(
        &self, manifest: &Manifest, channel: UpdateChannel, cancel: &CancelToken, progress: &mut dyn FnMut(u64, Option<u64>),
    ) -> Result<PathBuf, UpdateError> {
        let asset = &manifest.installer;
        if asset.url.is_empty() || asset.filename.is_empty() || asset.sha256.is_empty() {
            return Err("No installer asset is available for this update.".into());
        }
        if !(self.is_allowed)(&asset.url, false) { return Err("Update installer URL is not an allowed HTTPS origin.".into()); }
        if !is_plain_filename(&asset.filename) { return Err("Update manifest specified an invalid installer filename.".into()); }
        let directory = self.updates_dir.join(channel.as_str());
        fs::create_dir_all(&directory).map_err(|error| {
            log::warn!(target: LOG, "Cannot create {}: {error}", directory.display());
            "Failed to create the updater download directory."
        })?;
        let target = directory.join(&asset.filename);
        remove_others(&directory, &target);
        let mut partial = PartialFile::create(&target).map_err(|error| {
            log::warn!(target: LOG, "Cannot write to {}: {error}", directory.display());
            "Failed to open the updater download target."
        })?;
        let (mut hash, mut received) = (Sha256::new(), 0);
        download(&self.http, Kind::Installer, &asset.url, self.limits, cancel, &*self.is_allowed, |chunk, total| {
            partial.file.write_all(chunk).map_err(|_| "Failed to write the downloaded update installer to disk.")?;
            hash.update(chunk);
            received += chunk.len() as u64;
            progress(received, total);
            Ok(())
        })?;
        let digest: String = hash.finalize().iter().map(|byte| format!("{byte:02x}")).collect();
        if !digest.eq_ignore_ascii_case(asset.sha256.trim()) { return Err("Downloaded installer failed checksum verification.".into()); }
        partial.commit(&target).map_err(|error| {
            log::warn!(target: LOG, "Cannot finalize {}: {error}", target.display());
            "Failed to atomically finalize the downloaded update installer."
        })?;
        Ok(target)
    }
}

impl Installer for NsisInstaller {
    fn eligibility(&self) -> InstallEligibility {
        let directory = std::env::current_exe().ok().and_then(|path| path.parent().map(Path::to_owned));
        if let Some(app) = directory.as_deref().and_then(scoop_app_name) {
            return InstallEligibility::PackageManaged(format!("Bloom was installed with Scoop. Run \"scoop update {app}\" to update."));
        }
        #[cfg(windows)]
        return match crate::windows::registered_install() {
            None => InstallEligibility::NotifyOnly("Automatic install is unavailable for this build.".into()),
            Some(install) if install.is_running() => InstallEligibility::Supported,
            Some(_) => InstallEligibility::NotifyOnly("Bloom is not running from its registered installer location.".into()),
        };
        #[cfg(not(windows))]
        InstallEligibility::NotifyOnly("Automatic install is only supported for Windows installer builds.".into())
    }

    fn install(
        &self, manifest: &Manifest, channel: UpdateChannel, cancel: &CancelToken, progress: &mut dyn FnMut(u64, Option<u64>),
    ) -> Result<String, UpdateError> {
        let installer = self.fetch(manifest, channel, cancel, progress)?;
        #[cfg(windows)]
        return match crate::windows::launch(&installer) {
            Ok(()) => Ok("Launching Bloom installer update.".into()),
            Err(error) => {
                let _ = fs::remove_file(&installer);
                Err(error)
            }
        };
        #[cfg(not(windows))]
        {
            let _ = installer;
            Err("Automatic install is only supported for Windows installer builds.".into())
        }
    }
}

/// The Scoop app that owns `directory`, if it is `<root>/apps/<app>/<version>` with the records
/// Scoop writes beside the app's files.
pub fn scoop_app_name(directory: &Path) -> Option<String> {
    if !["install.json", "manifest.json"].iter().all(|name| directory.join(name).is_file()) { return None; }
    let app = directory.parent()?;
    let is_apps = app.parent()?.file_name()?.eq_ignore_ascii_case("apps");
    is_apps.then(|| app.file_name().map(|name| name.to_string_lossy().into_owned())).flatten()
}

/// One path component on every platform. A colon names a drive or a stream on Windows.
fn is_plain_filename(name: &str) -> bool {
    !name.is_empty() && name != "." && !name.contains("..") && !name.contains(|c: char| matches!(c, '/' | '\\' | ':') || c.is_control())
}

fn remove_others(directory: &Path, keep: &Path) {
    for entry in fs::read_dir(directory).into_iter().flatten().flatten() {
        if entry.path() != keep && entry.file_type().is_ok_and(|kind| !kind.is_dir()) { let _ = fs::remove_file(entry.path()); }
    }
}

/// A file beside its target that is removed unless it is committed.
struct PartialFile { path: Option<PathBuf>, file: File }

impl PartialFile {
    fn create(target: &Path) -> std::io::Result<Self> {
        let mut name = target.file_name().unwrap_or_default().to_owned();
        name.push(format!(".{}.part", std::process::id()));
        let path = target.with_file_name(name);
        Ok(Self { file: OpenOptions::new().write(true).create_new(true).open(&path)?, path: Some(path) })
    }

    fn commit(&mut self, target: &Path) -> std::io::Result<()> {
        self.file.sync_all()?;
        if let Some(path) = &self.path { fs::rename(path, target)?; }
        self.path = None;
        Ok(())
    }
}

impl Drop for PartialFile {
    fn drop(&mut self) { if let Some(path) = &self.path { let _ = fs::remove_file(path); } }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::tests::manifest;
    use crate::server::{Behavior, serve};
    use bloom_http::testing::{FakeHttp, Reply};

    struct Fixture { root: tempfile::TempDir, installer: NsisInstaller, progress: Vec<(u64, Option<u64>)> }

    impl Fixture {
        fn new(http: HttpTransport) -> Self {
            let root = tempfile::tempdir().unwrap();
            let mut installer = NsisInstaller::new(http, &Paths::under(root.path()));
            installer.is_allowed = Arc::new(|url, is_redirect| url.starts_with("http://127.0.0.1:") || is_allowed_asset_url(url, is_redirect));
            Self { root, installer, progress: Vec::new() }
        }

        fn directory(&self) -> PathBuf { self.root.path().join(".local/share/Bloom/Bloom/updates/stable") }

        fn files(&self) -> Vec<String> {
            fs::read_dir(self.directory()).into_iter().flatten().map(|entry| entry.unwrap().file_name().into_string().unwrap()).collect()
        }

        fn fetch(&mut self, manifest: &Manifest) -> Result<PathBuf, String> {
            self.installer.fetch(manifest, UpdateChannel::Stable, &CancelToken::new(), &mut |received, total| self.progress.push((received, total)))
                .map_err(|error| error.to_string())
        }

        fn local(&mut self, behavior: Behavior, body: &str) -> Result<PathBuf, String> { self.fetch(&served(&serve(behavior, body), body)) }
    }

    fn served(base_url: &str, body: &str) -> Manifest {
        let mut manifest = manifest(UpdateChannel::Stable, "99.99.99");
        manifest.installer.url = format!("{base_url}/installer.exe");
        manifest.installer.sha256 = Sha256::digest(body).iter().map(|byte| format!("{byte:02x}")).collect();
        manifest
    }

    #[test]
    fn a_verified_installer_replaces_what_was_there() {
        let mut fixture = Fixture::new(HttpTransport::system());
        fs::create_dir_all(fixture.directory()).unwrap();
        for (name, text) in [("old.exe", "old"), ("Bloom-Setup.exe.1.part", "half"), ("Bloom-Setup.exe", "previous")] {
            fs::write(fixture.directory().join(name), text).unwrap();
        }
        let path = fixture.local(Behavior::Answer, "verified-installer").unwrap();
        assert_eq!(path, fixture.directory().join("Bloom-Setup.exe"));
        assert_eq!(fs::read(path).unwrap(), b"verified-installer");
        assert_eq!(fixture.files(), ["Bloom-Setup.exe"]);
        assert_eq!(fixture.progress.last(), Some(&(18, Some(18))));
    }

    #[test]
    fn failures_leave_nothing_behind_and_can_be_retried() {
        let mut fixture = Fixture::new(HttpTransport::system());
        assert_eq!(fixture.local(Behavior::Redirect, "").unwrap_err(), "Update installer redirect was rejected.");
        assert_eq!(fixture.local(Behavior::Truncate, "12345678").unwrap_err(), "Update installer download was truncated.");
        let mut wrong = served(&serve(Behavior::Answer, "retry-installer"), "");
        assert_eq!(fixture.fetch(&wrong).unwrap_err(), "Downloaded installer failed checksum verification.");
        fixture.installer.limits = Limits { max_bytes: 4, ..LIMITS };
        assert_eq!(fixture.local(Behavior::Answer, "12345678").unwrap_err(), "Update installer exceeds the allowed size.");
        fixture.installer.limits = Limits { total: Duration::from_millis(50), ..LIMITS };
        assert_eq!(fixture.local(Behavior::Stall, "").unwrap_err(), "Update download timed out.");
        assert!(fixture.files().is_empty());
        fixture.installer.limits = LIMITS;
        wrong.installer.sha256 = served("", "retry-installer").installer.sha256.to_uppercase();
        assert!(fixture.fetch(&wrong).is_ok());
    }

    #[test]
    fn five_redirects_to_github_storage_are_followed() {
        let fake = FakeHttp::new();
        let storage = |n: u32| format!("https://objects.githubusercontent.com/{n}?sig=s");
        let start = "/crowquillx/Bloom/releases/download/v99.99.99/Bloom-Setup.exe";
        fake.on("GET", start, Reply::new(302, "").header("Location", &storage(1)));
        for n in 1..=4 { fake.on("GET", &format!("/{n}"), Reply::new(302, "").header("Location", &storage(n + 1))); }
        fake.on("GET", "/5", Reply::new(200, "installer")).on("GET", "/5", Reply::new(302, "").header("Location", &storage(6)));
        let mut manifest = served("", "installer");
        manifest.installer.url = format!("https://github.com{start}");
        let mut fixture = Fixture::new(fake.transport());
        assert!(fixture.fetch(&manifest).is_ok());
        assert_eq!(fake.requests().len(), 6);
        assert!(fake.requests().iter().all(|request| request.headers.get("User-Agent") == Some("Bloom-Updater")));
        assert_eq!(fixture.fetch(&manifest).unwrap_err(), "Update installer used too many redirects.");
        assert_eq!(fake.requests().len(), 12);
    }

    #[test]
    fn unsafe_names_and_origins_are_refused_before_any_request() {
        let fake = FakeHttp::new();
        let mut fixture = Fixture::new(fake.transport());
        for name in ["../x.exe", "a/b.exe", "a\\b.exe", "C:x.exe", "..", "x\n.exe"] {
            let mut manifest = manifest(UpdateChannel::Stable, "1");
            manifest.installer.filename = name.into();
            assert_eq!(fixture.fetch(&manifest).unwrap_err(), "Update manifest specified an invalid installer filename.", "{name}");
        }
        let mut foreign = manifest(UpdateChannel::Stable, "1");
        foreign.installer.url = "https://evil.example/Bloom-Setup.exe".into();
        assert_eq!(fixture.fetch(&foreign).unwrap_err(), "Update installer URL is not an allowed HTTPS origin.");
        assert_eq!(fixture.fetch(&Manifest::default()).unwrap_err(), "No installer asset is available for this update.");
        assert!(fake.requests().is_empty() && !fixture.directory().exists());
    }

    #[test]
    fn canceling_removes_the_partial_file() {
        let fixture = Fixture::new(HttpTransport::system());
        let (manifest, cancel) = (served(&serve(Behavior::Stall, ""), ""), CancelToken::new());
        // The first bytes arrive, so the partial file exists by then.
        let outcome = fixture.installer.fetch(&manifest, UpdateChannel::Stable, &cancel, &mut |_, _| {
            assert_eq!(fixture.files().len(), 1);
            cancel.cancel();
        });
        assert_eq!(outcome, Err(UpdateError::Canceled));
        assert!(fixture.files().is_empty());
    }

    #[cfg(not(windows))]
    #[test]
    fn only_windows_installs() {
        let fixture = Fixture::new(HttpTransport::system());
        let text = "Automatic install is only supported for Windows installer builds.";
        assert_eq!(fixture.installer.eligibility(), InstallEligibility::NotifyOnly(text.into()));
        let manifest = served(&serve(Behavior::Answer, "x"), "x");
        let outcome = fixture.installer.install(&manifest, UpdateChannel::Stable, &CancelToken::new(), &mut |_, _| {});
        assert_eq!(outcome, Err(text.into()));
    }

    #[test]
    fn scoop_installs_are_recognized_by_their_layout() {
        let root = tempfile::tempdir().unwrap();
        let version = root.path().join("scoop/apps/bloom-dev/current");
        let elsewhere = root.path().join("programs/bloom/current");
        for directory in [&version, &elsewhere] {
            fs::create_dir_all(directory).unwrap();
            assert_eq!(scoop_app_name(directory), None);
            for name in ["install.json", "manifest.json"] { fs::write(directory.join(name), "{}").unwrap(); }
        }
        assert_eq!(scoop_app_name(&version).as_deref(), Some("bloom-dev"));
        assert_eq!(scoop_app_name(&elsewhere), None);
    }
}
