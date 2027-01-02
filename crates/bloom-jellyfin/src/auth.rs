use bloom_models::provider::{
    ProviderAuthenticationRequest, ProviderAuthenticationResult, ProviderAuthenticator,
    ProviderDeviceAuthorization, ProviderDeviceAuthorizationCapability,
    ProviderDeviceAuthorizationPoll, ProviderDeviceAuthorizationStatus,
};
use bloom_models::{Secret, ServerSubtitleMode, ServerTrackPreferences};
use serde_json::{Map, Value, json};

use crate::query::pct;
use crate::wire::{Wire, parse_object};

/// How long the server keeps a Quick Connect request. It does not say, so its fixed timeout is the
/// local deadline.
const QUICK_CONNECT_LIFETIME_SECONDS: i64 = 600;
const QUICK_CONNECT_POLL_SECONDS: i64 = 5;

/// Password sign-in and Quick Connect.
#[derive(Clone, Copy, Debug, Default)]
pub struct JellyfinAuthenticator;

impl ProviderAuthenticator for JellyfinAuthenticator {
    fn create_login_request(
        &self,
        username: &str,
        password: &str,
        _provider: &str,
    ) -> ProviderAuthenticationRequest {
        let body = json!({"Username": username, "Pw": password});
        ProviderAuthenticationRequest::post(
            "/Users/AuthenticateByName",
            body.to_string().into_bytes(),
        )
    }

    fn parse_login_response(&self, response: &[u8]) -> Option<ProviderAuthenticationResult> {
        let root = parse_object(response)?;
        let result = root
            .get("User")
            .and_then(Value::as_object)
            .map(account)
            .unwrap_or_default();
        Some(ProviderAuthenticationResult {
            access_token: root.text("AccessToken").into(),
            ..result
        })
    }

    fn session_validation_endpoint(&self, account_id: &str) -> String {
        format!("/Users/{}", pct(account_id))
    }

    fn parse_session_validation_response(
        &self,
        response: &[u8],
    ) -> Option<ProviderAuthenticationResult> {
        // The bare user, not the login envelope.
        parse_object(response).as_ref().map(account)
    }

    fn device_authorization_capability_endpoint(&self) -> Option<String> {
        Some("/QuickConnect/Enabled".into())
    }

    fn parse_device_authorization_capability(
        &self,
        response: &[u8],
    ) -> Option<ProviderDeviceAuthorizationCapability> {
        let available = match response.trim_ascii() {
            b"true" => true,
            b"false" => false,
            _ => return None,
        };
        Some(ProviderDeviceAuthorizationCapability {
            available,
            cancel: false,
        })
    }

    fn create_device_authorization_request(
        &self,
        _device_name: &str,
        _device_platform: &str,
    ) -> Option<ProviderAuthenticationRequest> {
        // The authorization header names the device.
        Some(ProviderAuthenticationRequest::post(
            "/QuickConnect/Initiate",
            Vec::new(),
        ))
    }

    fn parse_device_authorization_response(
        &self,
        response: &[u8],
    ) -> Option<ProviderDeviceAuthorization> {
        let root = parse_object(response)?;
        let started = ProviderDeviceAuthorization {
            device_code: root.text("Secret").into(),
            user_code: root.str("Code").trim().to_owned(),
            expires_in_seconds: QUICK_CONNECT_LIFETIME_SECONDS,
            interval_seconds: QUICK_CONNECT_POLL_SECONDS,
            ..Default::default()
        };
        started.is_valid().then_some(started)
    }

    fn create_device_authorization_poll_request(
        &self,
        device_code: &Secret,
    ) -> Option<ProviderAuthenticationRequest> {
        (!device_code.is_empty()).then(|| {
            ProviderAuthenticationRequest::get(format!(
                "/QuickConnect/Connect?secret={}",
                pct(device_code.expose())
            ))
        })
    }

    fn parse_device_authorization_poll_response(
        &self,
        response: &[u8],
    ) -> ProviderDeviceAuthorizationPoll {
        use ProviderDeviceAuthorizationStatus::{Authorized, Expired, Invalid, Pending};
        let status = match parse_object(response) {
            None => Invalid,
            // The server no longer knows this request.
            Some(root) if root.str("Secret").is_empty() => Expired,
            Some(root) => match root.get("Authenticated") {
                Some(Value::Bool(true)) => Authorized,
                Some(Value::Bool(false)) => Pending,
                _ => Invalid,
            },
        };
        ProviderDeviceAuthorizationPoll {
            status,
            ..Default::default()
        }
    }

    fn create_device_authorization_exchange_request(
        &self,
        device_code: &Secret,
    ) -> Option<ProviderAuthenticationRequest> {
        let body = json!({"Secret": device_code.expose()})
            .to_string()
            .into_bytes();
        (!device_code.is_empty()).then(|| {
            ProviderAuthenticationRequest::post("/Users/AuthenticateWithQuickConnect", body)
        })
    }
}

fn account(user: &Map<String, Value>) -> ProviderAuthenticationResult {
    let policy = |key: &str| user.get("Policy")?.get(key)?.as_bool();
    // Admin-only routes such as `DELETE /Devices` depend on this. `None` without a policy.
    let is_administrator = policy("IsAdministrator");
    // Administrators may manage subtitles without the flag of their own.
    let can_manage_subtitles = match (policy("EnableSubtitleManagement"), is_administrator) {
        (Some(true), _) | (_, Some(true)) => Some(true),
        (Some(false), Some(false)) => Some(false),
        _ => None,
    };
    ProviderAuthenticationResult {
        account_id: user.text("Id"),
        username: user.text("Name"),
        is_administrator,
        can_manage_subtitles,
        playback_defaults: user
            .get("Configuration")
            .and_then(Value::as_object)
            .map(playback_defaults),
        ..Default::default()
    }
}

/// The account's language defaults. `RememberAudioSelections` and `RememberSubtitleSelections` act
/// only inside the server's own playback info, so they are not read.
fn playback_defaults(configuration: &Map<String, Value>) -> ServerTrackPreferences {
    // `Default` leaves subtitles to the file's flags, which is no preference of the account's own.
    let subtitle_mode = match configuration.str("SubtitleMode") {
        "Always" => Some(ServerSubtitleMode::Always),
        "Smart" => Some(ServerSubtitleMode::Auto),
        "OnlyForced" => Some(ServerSubtitleMode::Forced),
        "None" => Some(ServerSubtitleMode::Off),
        _ => None,
    };
    ServerTrackPreferences {
        audio_language: configuration
            .str("AudioLanguagePreference")
            .trim()
            .to_owned(),
        play_default_audio_track: configuration
            .get("PlayDefaultAudioTrack")
            .and_then(Value::as_bool)
            .unwrap_or(true),
        subtitle_mode,
        subtitle_language: configuration
            .str("SubtitleLanguagePreference")
            .trim()
            .to_owned(),
        show_forced_subtitles: (subtitle_mode == Some(ServerSubtitleMode::Off)).then_some(false),
        ..Default::default()
    }
}
