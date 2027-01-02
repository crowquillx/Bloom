//! A profile of its own for screenshots with a real server: `BLOOM_PROFILE_DIR` keeps settings,
//! caches and the sign-in apart from the user's, and nothing goes to the keyring. Debug builds only.

use bloom_config::Paths;
use bloom_config::security::{CredentialStore, SecretStore};
use bloom_models::Secret;
use bloom_services::auth::SignIn;
use std::io::Write;
use std::path::PathBuf;
use std::sync::Arc;

pub fn dir() -> Option<PathBuf> { if cfg!(debug_assertions) { std::env::var_os("BLOOM_PROFILE_DIR").map(PathBuf::from) } else { None } }

pub fn paths() -> Option<Paths> { dir().map(Paths::under) }

pub fn credentials(dir: PathBuf) -> CredentialStore { CredentialStore::new(Some(Arc::new(Files(dir.join("secrets"))))) }

/// One file per secret, for the owner only.
struct Files(PathBuf);

impl Files {
    fn path(&self, account: &str) -> PathBuf { self.0.join(account.bytes().map(|byte| format!("{byte:02x}")).collect::<String>()) }
}

impl SecretStore for Files {
    fn set(&self, _: &str, account: &str, secret: &Secret) -> Result<(), String> {
        let write = || {
            std::fs::create_dir_all(&self.0)?;
            let mut options = std::fs::OpenOptions::new();
            options.write(true).create(true).truncate(true);
            #[cfg(unix)]
            std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
            options.open(self.path(account))?.write_all(secret.expose().as_bytes())
        };
        write().map_err(|error: std::io::Error| error.to_string())
    }

    fn get(&self, _: &str, account: &str) -> Result<Option<Secret>, String> { Ok(std::fs::read_to_string(self.path(account)).ok().map(Secret::from)) }

    fn delete(&self, _: &str, account: &str) -> Result<(), String> { let _ = std::fs::remove_file(self.path(account)); Ok(()) }

    fn accounts(&self, _: &str) -> Result<Vec<String>, String> { Ok(Vec::new()) }
}

/// Signs in with `BLOOM_SIGN_IN`, three file names with address, username and password, unless
/// this profile already is.
pub fn sign_in(live: &super::Live) {
    let auth = &live.reader.auth;
    if auth.config().active_connection().is_some() { return; }
    let Some(files) = std::env::var_os("BLOOM_SIGN_IN") else { return };
    let mut values = std::env::split_paths(&files).map(|file| std::fs::read_to_string(file).unwrap_or_default().trim().to_owned());
    let (address, username, password) = (super::account::tidy(&values.next().unwrap_or_default()), values.next().unwrap_or_default(), Secret::from(values.next().unwrap_or_default()));
    let mut answer = auth.sign_in(&address, &username, &password);
    if matches!(answer, Ok(SignIn::ChooseProfile)) && let Some(open) = auth.profiles().into_iter().find(|profile| !profile.has_pin) { answer = auth.select_profile(&open.id); }
    if !matches!(answer, Ok(SignIn::Done)) { eprintln!("The scratch profile could not sign in: {answer:?}"); }
    auth.flush_credentials(std::time::Duration::from_secs(5));
}
