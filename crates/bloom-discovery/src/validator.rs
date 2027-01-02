use std::time::Duration;

use bloom_http::{CancelToken, HttpTransport, Redirects, Request, RequestOptions};
use bloom_models::provider::ProviderKind;
use serde_json::Value;
use url::Url;

use crate::advert::base_url;
use crate::{ServerIdentity, jellyfin, silo};

/// Confirms that a found address serves the advertised server.
pub trait CandidateValidator: Send + Sync {
    /// Blocks for a bounded time. Returns the identity the address reports if it is `server_id`.
    fn validate(&self, provider: ProviderKind, url: &Url, server_id: &str, cancel: &CancelToken) -> Option<ServerIdentity>;
}

const ATTEMPT_TIMEOUT: Duration = Duration::from_secs(3);
const MAX_RESPONSE_BYTES: u64 = 64 * 1024;

/// Asks the providers' public identity routes. The reads carry no credentials or device identity,
/// follow no redirect, since the candidate itself must answer, and are made once.
pub struct PublicIdentityValidator { transport: HttpTransport, timeout: Duration }

impl PublicIdentityValidator {
    pub fn new(transport: HttpTransport) -> Self { Self { transport, timeout: ATTEMPT_TIMEOUT } }

    fn read(&self, base: &Url, path: &str, cancel: &CancelToken) -> Option<Value> {
        let options = RequestOptions::default().immediate(1).attempt_timeout(self.timeout);
        let request = Request::get(format!("{}{path}", base_url(base)))
            .header("Accept", "application/json")
            .redirects(Redirects::Manual)
            .max_response_bytes(MAX_RESPONSE_BYTES);
        let answer = self.transport.send_with(&options, cancel, || Some(request.clone())).ok()?;
        (200..300).contains(&answer.status).then(|| answer.json().ok()).flatten()
    }
}

impl CandidateValidator for PublicIdentityValidator {
    fn validate(&self, provider: ProviderKind, url: &Url, server_id: &str, cancel: &CancelToken) -> Option<ServerIdentity> {
        let (path, map): (_, fn(&Value) -> Option<ServerIdentity>) = match provider {
            ProviderKind::Jellyfin => (jellyfin::IDENTITY_PATH, jellyfin::identity),
            ProviderKind::Silo => (silo::IDENTITY_PATH, silo::identity),
        };
        let mut identity = map(&self.read(url, path, cancel)?).filter(|identity| identity.server_id == server_id)?;
        if provider == ProviderKind::Silo {
            // The name is only a label: without it, the advertised one is shown.
            let branding = self.read(url, silo::BRANDING_PATH, cancel);
            identity.server_name = branding.as_ref().map(silo::branding_name).unwrap_or_default();
        }
        Some(identity)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::resolver::tests::SILO_ID;
    use bloom_http::testing::{FakeHttp, Reply};

    fn validate(fake: &FakeHttp, provider: ProviderKind, base: &str, id: &str) -> Option<ServerIdentity> {
        let validator = PublicIdentityValidator { transport: fake.transport(), timeout: Duration::from_millis(50) };
        validator.validate(provider, &Url::parse(base).unwrap(), id, &CancelToken::new())
    }

    fn silo_server() -> FakeHttp {
        let fake = FakeHttp::new();
        fake.on("GET", silo::IDENTITY_PATH, Reply::json(200, format!(r#"{{"server_id":"{SILO_ID}"}}"#)));
        fake
    }

    #[test]
    fn silo_confirms_its_id_and_then_gives_its_name() {
        let fake = silo_server();
        fake.on("GET", silo::BRANDING_PATH, Reply::json(200, r#"{"server_name":"Den Silo","login_subtitle":"","storage_available":true}"#));
        let found = validate(&fake, ProviderKind::Silo, "http://10.0.0.2:8080", SILO_ID).unwrap();
        assert_eq!((found.server_id.as_str(), found.server_name.as_str()), (SILO_ID, "Den Silo"));
        let requests = fake.requests();
        let urls: Vec<&str> = requests.iter().map(|request| request.url.as_str()).collect();
        assert_eq!(urls, ["http://10.0.0.2:8080/api/v2/system/identity", "http://10.0.0.2:8080/api/v2/theme/branding"]);
        for request in &requests {
            let names: Vec<&str> = request.headers.iter().map(|(name, _)| name).collect();
            assert_eq!(names, ["Accept"], "no credentials and no device identity");
        }
        // Another server's id is not this server.
        assert_eq!(validate(&fake, ProviderKind::Silo, "http://10.0.0.2:8080", "someone-else"), None);
    }

    #[test]
    fn a_failed_name_read_keeps_the_identity() {
        assert_eq!(validate(&silo_server(), ProviderKind::Silo, "http://10.0.0.2:8080", SILO_ID).unwrap().server_name, "");
    }

    #[test]
    fn redirects_errors_and_large_or_silent_answers_are_refused() {
        let jellyfin = |reply: Reply| {
            let fake = FakeHttp::new();
            fake.on("GET", "/base/System/Info/Public", reply);
            let found = validate(&fake, ProviderKind::Jellyfin, "http://10.0.0.2:8096/base", "abc");
            assert_eq!(fake.requests().len(), 1);
            assert_eq!(fake.requests()[0].redirects, Redirects::Manual);
            found
        };
        let body = |size: usize| {
            let (head, tail) = (r#"{"Id":"abc","ServerName":"Den","pad":""#, r#""}"#);
            format!("{head}{}{tail}", "x".repeat(size - head.len() - tail.len()))
        };
        let limit = MAX_RESPONSE_BYTES as usize;
        assert_eq!(jellyfin(Reply::json(200, body(limit))).unwrap().server_name, "Den");
        assert_eq!(jellyfin(Reply::json(200, body(limit + 1))), None);
        assert_eq!(jellyfin(Reply::json(302, body(100)).header("Location", "http://127.0.0.1:1/System/Info/Public")), None);
        assert_eq!(jellyfin(Reply::json(500, body(100))), None);
        assert_eq!(jellyfin(Reply::new(200, "[")), None);
        assert_eq!(jellyfin(Reply::hang()), None);
        assert_eq!(PublicIdentityValidator::new(FakeHttp::new().transport()).timeout, Duration::from_secs(3));
    }
}
