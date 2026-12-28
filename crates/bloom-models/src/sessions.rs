//! Other devices signed in to the account.

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use crate::keys::optional_instant;

/// A device session on the server (Jellyfin).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RemoteSession {
    pub connection_id: String,
    pub id: String,
    pub device_id: String,
    pub device_name: String,
    pub client: String,
    pub client_version: String,
    pub user_id: String,
    pub user_name: String,
    #[serde(with = "optional_instant")]
    pub last_activity_date: Option<Timestamp>,
    #[serde(with = "optional_instant")]
    pub last_playback_check_in: Option<Timestamp>,
    pub is_remote_session: bool,
    pub supports_remote_control: bool,
    /// The current play method, empty when nothing plays.
    pub play_state: String,
    pub has_custom_device_name: bool,
}
