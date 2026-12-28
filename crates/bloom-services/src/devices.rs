//! The devices that use an account, and signing them out.
//!
//! Silo lists sign-ins. Jellyfin lists the devices connected for playback, and signing one out
//! deletes the device with all its sessions, which the server allows only to administrators.

use bloom_config::logging::category::AUTH;
use bloom_http::{RequestOptions, UnauthorizedPolicy};
use bloom_jellyfin::requests;
use bloom_models::RemoteSession;
use bloom_models::provider::{ProviderAuthSession, ProviderKind};

use crate::auth::{ApiRequest, Auth, ConnectionSession};
use crate::error::{Result, ServiceError};

const ADMINISTRATORS_ONLY: &str = "Only a server administrator can sign out other devices.";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeviceListKind {
    SignIns,
    Playback,
}

impl DeviceListKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::SignIns => "Authentication Sessions",
            Self::Playback => "Playback Sessions",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::SignIns => "Devices signed in to this account",
            Self::Playback => "Devices currently connected for playback",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum DeviceList {
    SignIns(Vec<ProviderAuthSession>),
    Playback {
        sessions: Vec<RemoteSession>,
        /// This device's own session.
        current: Option<String>,
    },
}

impl DeviceList {
    pub fn current_id(&self) -> Option<&str> {
        match self {
            Self::SignIns(sessions) => {
                sessions.iter().find(|session| session.is_current).map(|session| session.id.as_str())
            }
            Self::Playback { current, .. } => current.as_deref(),
        }
    }

    pub fn len(&self) -> usize {
        match self {
            Self::SignIns(sessions) => sessions.len(),
            Self::Playback { sessions, .. } => sessions.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Revoked {
    /// Holds who is left.
    Other(DeviceList),
    /// This device signed itself out. A Silo sign-in is already forgotten; with Jellyfin the
    /// caller signs out.
    ThisDevice,
}

/// What became of signing out every other device.
#[derive(Clone, Debug, PartialEq)]
pub struct RevokedOthers {
    pub left: DeviceList,
    /// The last refusal, when some devices are still there because of one.
    pub failure: Option<ServiceError>,
}

/// The devices of one connection's account.
#[derive(Clone)]
pub struct Devices {
    auth: Auth,
    session: ConnectionSession,
}

impl Devices {
    /// For a connection, or the active one for `None`. Blocks when its sign-in is not loaded yet.
    pub fn of(auth: &Auth, connection_id: Option<&str>) -> Result<Self> {
        Ok(Self { auth: auth.clone(), session: auth.session_or_active(connection_id)? })
    }

    pub fn kind(&self) -> DeviceListKind {
        match self.session.adapter().provider_kind() {
            ProviderKind::Silo => DeviceListKind::SignIns,
            ProviderKind::Jellyfin => DeviceListKind::Playback,
        }
    }

    /// Whether other devices can be signed out. While the account's rights are unknown the server
    /// decides. [`crate::AuthEvent::FactsChanged`] tells when this may have changed.
    pub fn can_revoke_others(&self) -> bool {
        match self.kind() {
            DeviceListKind::SignIns => true,
            DeviceListKind::Playback => self.session.facts().is_administrator.unwrap_or(true),
        }
    }

    pub fn list(&self) -> Result<DeviceList> {
        if self.kind() == DeviceListKind::SignIns {
            return self.auth.read_auth_sessions(&self.session).map(DeviceList::SignIns);
        }
        let request = ApiRequest::get(requests::sessions().endpoint);
        let options = RequestOptions::idempotent().unauthorized(UnauthorizedPolicy::ExpireSession);
        let answer = self.session.send(&options, &request)?.json();
        let answer = answer.ok().and_then(|answer| match answer {
            serde_json::Value::Array(sessions) => Some(sessions),
            _ => None,
        });
        let sessions =
            answer.ok_or_else(|| ServiceError::InvalidResponse("Invalid response format from server".into()))?;
        let sessions = self.session.adapter().map_remote_sessions(&sessions, self.session.id());
        let own_device = &self.auth.device().device_id;
        let current = sessions.iter().find(|session| !own_device.is_empty() && session.device_id == *own_device);
        Ok(DeviceList::Playback { current: current.map(|session| session.id.clone()), sessions })
    }

    /// Signs out the device behind one entry of the list.
    pub fn revoke(&self, list: &DeviceList, id: &str) -> Result<Revoked> {
        if id.is_empty() {
            return Err(ServiceError::refused("Session ID is required"));
        }
        let (sessions, current) = match list {
            DeviceList::SignIns(sessions) => {
                let own = sessions.iter().any(|session| session.id == id && session.is_current);
                let left = self.auth.end_auth_session(&self.session, sessions, id)?;
                return Ok(if own { Revoked::ThisDevice } else { Revoked::Other(DeviceList::SignIns(left)) });
            }
            DeviceList::Playback { sessions, current } => (sessions, current),
        };
        self.require_administrator()?;
        let device = sessions.iter().find(|session| session.id == id).map(|session| session.device_id.as_str());
        let device = device
            .filter(|device| !device.is_empty())
            .ok_or_else(|| ServiceError::refused("The selected session has no device identifier."))?;
        self.remove_device(device)?;
        if current.as_deref() == Some(id) || self.own_device(list) == Some(device) {
            log::warn!(target: AUTH, "This device was signed out of its server");
            return Ok(Revoked::ThisDevice);
        }
        Ok(Revoked::Other(without(list, device)))
    }

    /// Signs out every device but this one, after reading the list again. Jellyfin only.
    pub fn revoke_others(&self) -> Result<RevokedOthers> {
        if self.kind() == DeviceListKind::SignIns {
            return Err(ServiceError::refused("Bulk authentication-session revocation is not supported."));
        }
        self.require_administrator()?;
        let mut left = self.list()?;
        let DeviceList::Playback { sessions, .. } = left.clone() else { unreachable!("Jellyfin lists playback") };
        let own = self
            .own_device(&left)
            .map(str::to_owned)
            .ok_or_else(|| ServiceError::refused("The current Jellyfin device could not be identified."))?;
        let mut failure = None;
        let mut asked = vec![own, String::new()];
        for RemoteSession { device_id, .. } in sessions {
            if asked.contains(&device_id) {
                continue;
            }
            match self.remove_device(&device_id) {
                Ok(()) => left = without(&left, &device_id),
                Err(error @ ServiceError::SessionChanged) => return Err(error),
                Err(error) => {
                    failure = Some(error);
                    if !self.can_revoke_others() {
                        break;
                    }
                }
            }
            asked.push(device_id);
        }
        Ok(RevokedOthers { left, failure })
    }

    fn require_administrator(&self) -> Result<()> {
        if self.can_revoke_others() { Ok(()) } else { Err(ServiceError::refused(ADMINISTRATORS_ONLY)) }
    }

    /// The device this app runs on, as the list names it, else as it signs in.
    fn own_device<'a>(&'a self, list: &'a DeviceList) -> Option<&'a str> {
        let DeviceList::Playback { sessions, current } = list else { return None };
        let listed = sessions.iter().find(|session| Some(&session.id) == current.as_ref());
        let known = self.auth.device().device_id.as_str();
        listed.map(|session| session.device_id.as_str()).or(Some(known)).filter(|device| !device.is_empty())
    }

    fn remove_device(&self, device_id: &str) -> Result<()> {
        let options = RequestOptions::default().unauthorized(UnauthorizedPolicy::ExpireSession);
        let request = ApiRequest::delete(requests::remove_device(device_id).endpoint);
        self.session.send(&options, &request).map(drop).map_err(|error| {
            if error.http_status() != Some(403) {
                return error;
            }
            // It will keep refusing, so nobody should be offered this again.
            self.auth.mark_not_administrator(self.session.id());
            error.with_message(|_| ADMINISTRATORS_ONLY.to_owned())
        })
    }
}

fn without(list: &DeviceList, device_id: &str) -> DeviceList {
    match list {
        DeviceList::Playback { sessions, current } => DeviceList::Playback {
            sessions: sessions.iter().filter(|session| session.device_id != device_id).cloned().collect(),
            current: current.clone(),
        },
        other => other.clone(),
    }
}
