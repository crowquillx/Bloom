//! Credentials on their way to the platform's secure storage. The keyring can block for seconds
//! on a prompt to unlock it, so changes are written in order on a background thread, and reads
//! see them at once.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use bloom_config::Config;
use bloom_config::logging::category::AUTH;
use bloom_config::security::{CredentialKind, CredentialStore, LegacyLogin};
use bloom_models::Secret;
use bloom_models::provider::{ProviderKind, ServerConnection};

use crate::sync::lock;

/// How long quitting waits for changes that are not stored yet.
const DRAIN_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Credentials {
    pub access: Secret,
    pub refresh: Secret,
    pub profile: Secret,
}

impl Credentials {
    /// Whether a session can start from these: a refresh token alone renews on first use.
    pub fn can_sign_in(&self) -> bool {
        !self.access.is_empty() || !self.refresh.is_empty()
    }

    fn get(&self, kind: CredentialKind) -> &Secret {
        match kind {
            CredentialKind::AccessToken => &self.access,
            CredentialKind::RefreshToken => &self.refresh,
            CredentialKind::ProfileToken => &self.profile,
        }
    }
}

pub(super) struct Vault {
    shared: Arc<Shared>,
}

struct Shared {
    store: CredentialStore,
    config: Config,
    queue: Mutex<Queue>,
    idle: Condvar,
}

type Name = (String, CredentialKind);

#[derive(Default)]
struct Queue {
    jobs: VecDeque<Job>,
    /// Changes storage did not take. Each gets one more try with the next change and with each
    /// flush, which bounds how often a locked keyring asks. A newer change of the same credential
    /// replaces them, so there are never more than a few for each connection.
    failed: Vec<Job>,
    running: bool,
    /// What storage does not say yet, with the number of the change. Kept when a write fails, so
    /// that this run at least goes on with the current tokens.
    unsaved: HashMap<Name, (u64, Secret)>,
    changes: u64,
}

#[derive(Clone)]
enum Job {
    /// An empty secret removes the entry.
    Set {
        connection: ServerConnection,
        kind: CredentialKind,
        secret: Secret,
        change: u64,
    },
    RemoveAll {
        connection: ServerConnection,
        change: u64,
    },
    /// Removes the login from before connections existed, once its token is stored.
    FinishLegacy {
        connection: ServerConnection,
        access: Secret,
    },
}

impl Vault {
    pub fn new(store: CredentialStore, config: Config) -> Self {
        Self { shared: Arc::new(Shared { store, config, queue: Mutex::default(), idle: Condvar::new() }) }
    }

    /// Replaces every credential of a connection; the empty ones are removed.
    pub fn save(&self, connection: &ServerConnection, credentials: &Credentials) {
        self.enqueue(|queue| {
            for kind in CredentialKind::ALL {
                queue.set(connection.clone(), kind, credentials.get(kind).clone());
            }
            if connection.provider_kind == ProviderKind::Jellyfin && !credentials.access.is_empty() {
                let access = credentials.access.clone();
                queue.jobs.push_back(Job::FinishLegacy { connection: connection.clone(), access });
            }
        });
    }

    /// Stores renewed tokens and leaves the profile token alone.
    pub fn save_renewed(&self, connection: &ServerConnection, credentials: &Credentials) {
        self.enqueue(|queue| {
            for kind in [CredentialKind::AccessToken, CredentialKind::RefreshToken] {
                queue.set(connection.clone(), kind, credentials.get(kind).clone());
            }
        });
    }

    pub fn remove_profile_token(&self, connection: &ServerConnection) {
        self.enqueue(|queue| queue.set(connection.clone(), CredentialKind::ProfileToken, Secret::default()));
    }

    pub fn remove_all(&self, connection: &ServerConnection) {
        self.enqueue(|queue| {
            queue.changes += 1;
            let change = queue.changes;
            for kind in CredentialKind::ALL {
                queue.unsaved.insert((connection.connection_id.clone(), kind), (change, Secret::default()));
            }
            queue.jobs.push_back(Job::RemoveAll { connection: connection.clone(), change });
        });
    }

    /// The credentials of a connection as last changed, moving a login from before connections
    /// existed. The error is ready to show.
    pub fn read(&self, connection: &ServerConnection) -> Result<Credentials, String> {
        let shared = &self.shared;
        let unsaved = |kind| {
            let queue = lock(&shared.queue);
            queue.unsaved.get(&(connection.connection_id.clone(), kind)).map(|(_, secret)| secret.clone())
        };
        let read = |kind| match unsaved(kind) {
            Some(secret) => Ok(secret),
            None => shared.store.read(connection, kind).map(Option::unwrap_or_default),
        };
        let access = match unsaved(CredentialKind::AccessToken) {
            Some(secret) => secret,
            None if connection.provider_kind == ProviderKind::Jellyfin => shared.read_jellyfin(connection)?,
            None => read(CredentialKind::AccessToken)?,
        };
        let refresh = read(CredentialKind::RefreshToken)?;
        Ok(Credentials { access, refresh, profile: read(CredentialKind::ProfileToken)? })
    }

    /// Tries once more what storage did not take, and waits until every change is stored, but not
    /// longer than `limit`. False when something is still not stored.
    pub fn flush(&self, limit: Duration) -> bool {
        let ends = Instant::now() + limit;
        // What was being written already may fail only now, and has its second try coming too.
        let was_running = lock(&self.shared.queue).running;
        self.settled(ends) || (was_running && self.settled(ends))
    }

    fn settled(&self, ends: Instant) -> bool {
        self.enqueue(|_| {});
        let queue = lock(&self.shared.queue);
        let (queue, _) = self
            .shared
            .idle
            .wait_timeout_while(queue, ends.saturating_duration_since(Instant::now()), |queue| queue.running)
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        !queue.running && queue.failed.is_empty()
    }

    fn enqueue(&self, add: impl FnOnce(&mut Queue)) {
        let mut queue = lock(&self.shared.queue);
        add(&mut queue);
        queue.retry_failed();
        if queue.running || queue.jobs.is_empty() {
            return;
        }
        queue.running = true;
        drop(queue);
        let shared = self.shared.clone();
        let pump = std::thread::Builder::new().name("bloom-credentials".into()).spawn(move || shared.pump());
        if let Err(error) = pump {
            log::error!(target: AUTH, "Credentials are stored on this thread: {error}");
            self.shared.pump();
        }
    }
}

impl Drop for Vault {
    fn drop(&mut self) {
        if !self.flush(DRAIN_TIMEOUT) {
            log::warn!(target: AUTH, "Quitting although not every credential change was stored; an account may ask to sign in again");
        }
    }
}

impl Queue {
    fn set(&mut self, connection: ServerConnection, kind: CredentialKind, secret: Secret) {
        self.changes += 1;
        let change = self.changes;
        self.unsaved.insert((connection.connection_id.clone(), kind), (change, secret.clone()));
        self.jobs.push_back(Job::Set { connection, kind, secret, change });
    }

    fn is_latest(&self, connection: &ServerConnection, kind: CredentialKind, change: u64) -> bool {
        self.unsaved.get(&(connection.connection_id.clone(), kind)).is_some_and(|(latest, _)| *latest == change)
    }

    /// Puts failed changes before the waiting ones, as they are older, except what a newer change
    /// has overtaken.
    fn retry_failed(&mut self) {
        for job in std::mem::take(&mut self.failed).into_iter().rev() {
            match job {
                Job::Set { ref connection, kind, change, .. } => {
                    if self.is_latest(connection, kind, change) {
                        self.jobs.push_front(job);
                    }
                }
                Job::RemoveAll { ref connection, change } => {
                    let left: Vec<_> =
                        CredentialKind::ALL.into_iter().filter(|kind| self.is_latest(connection, *kind, change)).collect();
                    if left.len() == CredentialKind::ALL.len() {
                        self.jobs.push_front(job);
                        continue;
                    }
                    // Signed in again meanwhile: the new credentials must stay.
                    for kind in left {
                        let connection = connection.clone();
                        self.jobs.push_front(Job::Set { connection, kind, secret: Secret::default(), change });
                    }
                }
                Job::FinishLegacy { .. } => self.jobs.push_front(job),
            }
        }
    }
}

impl Shared {
    fn pump(&self) {
        loop {
            let job = {
                let mut queue = lock(&self.queue);
                let Some(job) = queue.jobs.pop_front() else {
                    queue.running = false;
                    self.idle.notify_all();
                    return;
                };
                job
            };
            // A panicking store must not leave the queue marked as running forever.
            let run = || self.run(job.clone());
            let stored = std::panic::catch_unwind(std::panic::AssertUnwindSafe(run)).unwrap_or_else(|_| {
                log::error!(target: AUTH, "The credential store failed unexpectedly");
                false
            });
            if !stored {
                lock(&self.queue).failed.push(job);
            }
        }
    }

    /// False when it has to be tried again.
    fn run(&self, job: Job) -> bool {
        match job {
            Job::Set { connection, kind, secret, change } => {
                let stored = if secret.is_empty() {
                    self.store.remove(&connection, kind)
                } else {
                    self.store.write(&connection, kind, &secret)
                };
                self.settle(&connection, &[kind], change, stored)
            }
            Job::RemoveAll { connection, change } => {
                let removed = self.store.remove_all(&connection, &self.config.device_id(), &LegacyLogin::default());
                self.settle(&connection, &CredentialKind::ALL, change, removed)
            }
            Job::FinishLegacy { connection, access } => {
                // Tried again by the next read at the latest.
                self.finish_legacy(&connection, &access);
                true
            }
        }
    }

    fn settle(&self, connection: &ServerConnection, kinds: &[CredentialKind], change: u64, stored: Result<(), String>) -> bool {
        if let Err(error) = stored {
            log::warn!(target: AUTH, "Could not store a credential change, trying again with the next one: {error}");
            return false;
        }
        let mut queue = lock(&self.queue);
        for kind in kinds {
            let name = (connection.connection_id.clone(), *kind);
            if queue.unsaved.get(&name).is_some_and(|(latest, _)| *latest == change) {
                queue.unsaved.remove(&name);
            }
        }
        true
    }

    fn read_jellyfin(&self, connection: &ServerConnection) -> Result<Secret, String> {
        let legacy = self.config.legacy_session().filter(|legacy| legacy.belongs_to(connection));
        let login = legacy.clone().map_or_else(LegacyLogin::default, |legacy| LegacyLogin {
            server_url: legacy.server_url,
            username: legacy.username,
            config_token: legacy.access_token,
        });
        let found = self.store.read_access_token(connection, &self.config.device_id(), &login);
        if let Some(error) = &found.cleanup_error {
            log::warn!(target: AUTH, "Could not remove an old login: {error}");
        }
        match (found.secret, found.error) {
            (Some(secret), error) => {
                if let Some(error) = &error {
                    log::warn!(target: AUTH, "Could not move an old login: {error}");
                }
                if legacy.is_some() && error.is_none() && found.cleanup_error.is_none() {
                    self.config.finish_legacy_session();
                }
                Ok(secret)
            }
            (None, Some(error)) => Err(error),
            (None, None) => Ok(Secret::default()),
        }
    }

    fn finish_legacy(&self, connection: &ServerConnection, access: &Secret) {
        let Some(legacy) = self.config.legacy_session().filter(|legacy| legacy.belongs_to(connection)) else { return };
        let login = LegacyLogin { server_url: legacy.server_url, username: legacy.username, ..LegacyLogin::default() };
        let stored = self.store.read_access_token(connection, &self.config.device_id(), &login);
        match stored.error.or(stored.cleanup_error) {
            Some(error) => log::warn!(target: AUTH, "Could not finish moving an old login: {error}"),
            None if stored.secret.as_ref() == Some(access) => self.config.finish_legacy_session(),
            None => {}
        }
    }
}
