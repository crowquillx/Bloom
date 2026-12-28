//! The `/api/v2` authentication contract.

use bloom_models::dates::parse_instant;
use bloom_models::provider::{
    ProviderAuthenticationRequest, ProviderAuthenticationResult, ProviderAuthenticator,
    ProviderDeviceAuthorization, ProviderDeviceAuthorizationCapability,
    ProviderDeviceAuthorizationPoll, ProviderDeviceAuthorizationStatus,
    ProviderProfileAuthenticationResult, ProviderSignInMethods,
};
use bloom_models::secret::Secret;
use serde_json::{Map, Value, json};

use crate::encoding;
use crate::json::{Wire, compact, parse_object, positive_integer};

/// The device authorization protocol Bloom speaks.
const DEVICE_PROTOCOL_VERSION: i64 = 2;
/// The schema's bounds on what an approver is shown.
const MAX_DEVICE_NAME: usize = 128;
const MAX_DEVICE_PLATFORM: usize = 64;

/// What a Silo problem envelope says about authentication.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SiloAuthenticationFailure {
    InvalidCredentials,
    InvalidToken,
    SessionRevoked,
    Unauthorized,
    Forbidden,
    NotFound,
    BadRequest,
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SiloAuthenticationError {
    pub failure: SiloAuthenticationFailure,
    /// The last segment of the problem type.
    pub code: String,
    pub message: String,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct SiloAuthenticator;

impl SiloAuthenticator {
    /// Reads an `application/problem+json` body; `None` for any other envelope.
    pub fn parse_error_response(&self, response: &[u8]) -> Option<SiloAuthenticationError> {
        let problem = parse_object(response)?;
        let kind = encoding::strict_url(problem.text("type"))?;
        let code = kind.path().rsplit('/').next().unwrap_or_default();
        if kind.scheme() != "https"
            || code.is_empty()
            || !problem.at("status").is_number()
            || !problem.at("title").is_string()
        {
            return None;
        }
        use SiloAuthenticationFailure as Failure;
        Some(SiloAuthenticationError {
            failure: match code {
                "invalid_credentials" => Failure::InvalidCredentials,
                "invalid_token" => Failure::InvalidToken,
                "session_revoked" => Failure::SessionRevoked,
                "unauthorized" => Failure::Unauthorized,
                "forbidden" | "user_disabled" => Failure::Forbidden,
                "not_found" => Failure::NotFound,
                "bad_request" => Failure::BadRequest,
                _ => Failure::Other,
            },
            code: code.to_owned(),
            message: problem.at("detail").as_str()?.to_owned(),
        })
    }
}

impl ProviderAuthenticator for SiloAuthenticator {
    fn create_login_request(
        &self,
        username: &str,
        password: &str,
        provider: &str,
    ) -> ProviderAuthenticationRequest {
        let mut body = json!({ "username": username, "password": password });
        let provider = provider.trim();
        if !provider.is_empty() {
            body["provider"] = provider.into();
        }
        post("/api/v2/auth/login", &body)
    }

    fn parse_login_response(&self, response: &[u8]) -> Option<ProviderAuthenticationResult> {
        token_pair(&parse_object(response)?)
    }

    fn session_validation_endpoint(&self, _account_id: &str) -> String {
        "/api/v2/account/me".into()
    }

    fn parse_session_validation_response(
        &self,
        response: &[u8],
    ) -> Option<ProviderAuthenticationResult> {
        let account = parse_object(response)?;
        let complete = account.at("role").is_string()
            && account
                .at("permissions")
                .as_array()
                .is_some_and(|permissions| permissions.iter().all(Value::is_string))
            && account.at("download_allowed").is_boolean();
        complete.then(|| account_identity(&account)).flatten()
    }

    fn create_refresh_request(
        &self,
        refresh_token: &Secret,
    ) -> Option<ProviderAuthenticationRequest> {
        (!refresh_token.is_empty()).then(|| ProviderAuthenticationRequest {
            refresh_token: refresh_token.clone(),
            ..post(
                "/api/v2/auth/refresh",
                &json!({ "refresh_token": refresh_token.expose() }),
            )
        })
    }

    fn parse_refresh_response(&self, response: &[u8]) -> Option<ProviderAuthenticationResult> {
        let tokens = parse_object(response)?;
        Some(ProviderAuthenticationResult {
            access_token: token(&tokens, "access_token")?,
            // Left out when the server did not rotate it; present but unusable is malformed.
            refresh_token: match tokens.get("refresh_token") {
                None => Secret::default(),
                Some(_) => token(&tokens, "refresh_token")?,
            },
            expires_in_seconds: Some(positive_integer(tokens.at("expires_in"))?),
            ..ProviderAuthenticationResult::default()
        })
    }

    fn create_profile_login_request(
        &self,
        profile_id: &str,
        pin: &Secret,
    ) -> Option<ProviderAuthenticationRequest> {
        let endpoint = encoding::with_id("/api/v2/profiles/{}/verify-pin", profile_id)?;
        (!pin.is_empty()).then(|| ProviderAuthenticationRequest {
            profile_id: profile_id.trim().to_owned(),
            ..post(&endpoint, &json!({ "pin": pin.expose() }))
        })
    }

    fn parse_profile_login_response(
        &self,
        response: &[u8],
    ) -> Option<ProviderProfileAuthenticationResult> {
        let answer = parse_object(response)?;
        Some(if answer.at("valid").as_bool()? {
            ProviderProfileAuthenticationResult::Accepted {
                profile_token: token(&answer, "profile_token")?,
            }
        } else {
            ProviderProfileAuthenticationResult::IncorrectPin
        })
    }

    fn sign_in_methods_endpoint(&self) -> Option<String> {
        Some("/api/v2/auth/providers".into())
    }

    fn parse_sign_in_methods(&self, response: &[u8]) -> Option<ProviderSignInMethods> {
        let answer = parse_object(response)?;
        answer
            .at("items")
            .is_array()
            .then(|| ProviderSignInMethods {
                password_sign_in: answer.at("password_login").as_bool(),
            })
    }

    fn device_authorization_capability_endpoint(&self) -> Option<String> {
        Some("/api/v2/auth/device/capability".into())
    }

    fn parse_device_authorization_capability(
        &self,
        response: &[u8],
    ) -> Option<ProviderDeviceAuthorizationCapability> {
        let answer = parse_object(response)?;
        let state = answer.at("state").as_str()?;
        let versions = answer.at("protocol_versions").as_array()?;
        let speaks_version = versions
            .iter()
            .any(|version| positive_integer(version) == Some(DEVICE_PROTOCOL_VERSION));
        Some(ProviderDeviceAuthorizationCapability {
            // "allowed" is optional; only an explicit false withholds the flow.
            available: state == "available"
                && speaks_version
                && answer.at("allowed").as_bool() != Some(false),
            cancel: answer.flag("cancel"),
        })
    }

    fn create_device_authorization_request(
        &self,
        device_name: &str,
        device_platform: &str,
    ) -> Option<ProviderAuthenticationRequest> {
        let mut body = Map::new();
        for (key, value, limit) in [
            ("device_name", device_name, MAX_DEVICE_NAME),
            ("device_platform", device_platform, MAX_DEVICE_PLATFORM),
        ] {
            let value = encoding::truncated(value.trim(), limit);
            if !value.is_empty() {
                body.insert(key.into(), value.into());
            }
        }
        Some(post("/api/v2/auth/device/start", &body.into()))
    }

    fn parse_device_authorization_response(
        &self,
        response: &[u8],
    ) -> Option<ProviderDeviceAuthorization> {
        let answer = parse_object(response)?;
        let authorization = ProviderDeviceAuthorization {
            device_code: answer.text("device_code").into(),
            user_code: answer.trimmed("user_code"),
            // Silo codes are approved on a page.
            verification_uri: web_link(answer.text("verification_uri"))?,
            verification_uri_complete: web_link(answer.text("verification_uri_complete"))
                .unwrap_or_default(),
            expires_in_seconds: positive_integer(answer.at("expires_in"))?,
            interval_seconds: positive_integer(answer.at("interval"))?,
            expires_at: parse_instant(answer.text("expires_at")),
        };
        authorization.is_valid().then_some(authorization)
    }

    fn create_device_authorization_poll_request(
        &self,
        device_code: &Secret,
    ) -> Option<ProviderAuthenticationRequest> {
        device_code_request("/api/v2/auth/device/poll", device_code)
    }

    fn parse_device_authorization_poll_response(
        &self,
        response: &[u8],
    ) -> ProviderDeviceAuthorizationPoll {
        parse_poll(response).unwrap_or_default()
    }

    fn create_device_authorization_cancel_request(
        &self,
        device_code: &Secret,
    ) -> Option<ProviderAuthenticationRequest> {
        device_code_request("/api/v2/auth/device/cancel", device_code)
    }
}

fn parse_poll(response: &[u8]) -> Option<ProviderDeviceAuthorizationPoll> {
    use ProviderDeviceAuthorizationStatus as Status;
    let answer = parse_object(response)?;
    let status = match answer.text("status") {
        "pending" => Status::Pending,
        // Tokens arrive exactly once, on the poll that collects the approval.
        "approved" => {
            let mut tokens = token_pair(answer.at("tokens").as_object()?)?;
            // A temporary session is bound to a profile and names it. A full sign-in goes on to
            // the profile choice.
            if answer.flag("temporary") {
                tokens.profile_id = answer.owned("profile_id");
                tokens.profile_token = answer.text("profile_token").into();
            }
            Status::Approved(Box::new(tokens))
        }
        "denied" => Status::Denied,
        "expired" => Status::Expired,
        "canceled" => Status::Canceled,
        "consumed" => Status::Consumed,
        _ => return None,
    };
    Some(ProviderDeviceAuthorizationPoll {
        status,
        opened: answer.flag("opened"),
        poll_after_seconds: positive_integer(answer.at("poll_after")),
        expires_at: parse_instant(answer.text("expires_at")),
    })
}

fn post(endpoint: &str, body: &Value) -> ProviderAuthenticationRequest {
    ProviderAuthenticationRequest::post(endpoint, compact(body).into_bytes())
}

fn device_code_request(
    endpoint: &str,
    device_code: &Secret,
) -> Option<ProviderAuthenticationRequest> {
    (!device_code.is_empty())
        .then(|| post(endpoint, &json!({ "device_code": device_code.expose() })))
}

fn token(object: &Map<String, Value>, key: &str) -> Option<Secret> {
    let token = object.text(key);
    (!token.is_empty()).then(|| token.into())
}

fn token_pair(object: &Map<String, Value>) -> Option<ProviderAuthenticationResult> {
    Some(ProviderAuthenticationResult {
        access_token: token(object, "access_token")?,
        refresh_token: token(object, "refresh_token")?,
        expires_in_seconds: Some(positive_integer(object.at("expires_in"))?),
        ..account_identity(object.at("user").as_object()?)?
    })
}

fn account_identity(user: &Map<String, Value>) -> Option<ProviderAuthenticationResult> {
    let (account_id, username) = (user.owned("id"), user.owned("username"));
    (!account_id.is_empty() && !username.is_empty()).then(|| ProviderAuthenticationResult {
        account_id,
        username,
        ..ProviderAuthenticationResult::default()
    })
}

/// Only absolute web links are shown to a person.
fn web_link(text: &str) -> Option<String> {
    let text = text.trim();
    encoding::strict_url(text)
        .is_some_and(|url| encoding::is_web(&url))
        .then(|| text.to_owned())
}
