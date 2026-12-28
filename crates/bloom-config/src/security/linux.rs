//! The desktop's Secret Service, over D-Bus. Items carry the attributes libsecret gave them for
//! the Qt app, so logins saved by it are found.

use super::SecretStore;
use crate::json::lock;
use crate::logging::category;
use bloom_models::Secret;
use secret_service::blocking::{Collection, Item, SecretService as Service};
use secret_service::{EncryptionType, Error};
use std::collections::HashMap;
use std::sync::Mutex;

/// libsecret stores the schema's name as an attribute and matches on it.
const SCHEMA: (&str, &str) = ("xdg:schema", "com.github.bloom.Credentials");

/// One session, kept between calls and replaced when the keyring daemon went away.
#[derive(Default)]
pub struct SecretService { session: Mutex<Option<Service<'static>>> }

impl SecretService {
    fn run<T>(&self, what: &str, action: impl Fn(&Service<'static>) -> Result<T, Error>) -> Result<T, String> {
        let mut session = lock(&self.session);
        let attempt = |session: &mut Option<Service<'static>>| -> Result<T, Error> {
            if session.is_none() { *session = Some(Service::connect(EncryptionType::Dh)?); }
            action(session.as_ref().expect("just connected"))
        };
        let reused = session.is_some();
        let mut result = attempt(&mut session);
        // A kept session outlives neither the daemon nor a logout. Not worth asking again when
        // the user has just dismissed the unlock prompt.
        if reused && result.as_ref().is_err_and(|error| !matches!(error, Error::Prompt)) {
            *session = None;
            result = attempt(&mut session);
        }
        result.map_err(|error| {
            *session = None;
            let error = format!("Failed to {what}: {error}");
            log::warn!(target: category::AUTH, "Secret Service: {error}");
            error
        })
    }
}

impl SecretStore for SecretService {
    fn set(&self, service: &str, account: &str, secret: &Secret) -> Result<(), String> {
        self.run("store secret", |session| {
            let collection = default_collection(session)?;
            if collection.is_locked()? { collection.unlock()?; }
            let label = format!("{service} ({account})");
            collection.create_item(&label, attributes(service, Some(account)), secret.expose().as_bytes(), true, "text/plain").map(drop)
        })
    }

    fn get(&self, service: &str, account: &str) -> Result<Option<Secret>, String> {
        let bytes = self.run("retrieve secret", |session| {
            let found = session.search_items(attributes(service, Some(account)))?;
            if let Some(item) = found.unlocked.first() { return item.get_secret().map(Some); }
            let Some(item) = found.locked.first() else { return Ok(None) };
            item.unlock()?;
            item.get_secret().map(Some)
        })?;
        bytes.map(|bytes| String::from_utf8(bytes).map(Secret::new).map_err(|_| "Failed to retrieve secret: it is not text".to_owned())).transpose()
    }

    fn delete(&self, service: &str, account: &str) -> Result<(), String> {
        self.run("delete secret", |session| {
            for item in all_items(session, attributes(service, Some(account)))? { item.delete()?; }
            Ok(())
        })
    }

    fn accounts(&self, service: &str) -> Result<Vec<String>, String> {
        self.run("list accounts", |session| {
            all_items(session, attributes(service, None))?.iter()
                .filter_map(|item| item.get_attributes().map(|mut attributes| attributes.remove("account")).transpose())
                .collect()
        })
    }
}

fn attributes<'a>(service: &'a str, account: Option<&'a str>) -> HashMap<&'a str, &'a str> {
    [SCHEMA, ("service", service)].into_iter().chain(account.map(|account| ("account", account))).collect()
}

fn default_collection<'a>(session: &'a Service<'static>) -> Result<Collection<'a>, Error> {
    match session.get_default_collection() {
        // A new user account has no keyring yet. libsecret made one too.
        Err(Error::NoResult) => session.create_collection("Default keyring", "default"),
        collection => collection,
    }
}

fn all_items<'a>(session: &'a Service<'static>, attributes: HashMap<&str, &str>) -> Result<Vec<Item<'a>>, Error> {
    let found = session.search_items(attributes)?;
    for item in &found.locked { item.unlock()?; }
    Ok(found.unlocked.into_iter().chain(found.locked).collect())
}
