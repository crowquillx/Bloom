//! Servers that know accounts by token, as `FakeServers` in `tests/WorkspaceRoutingTest.cpp`: a
//! request is answered only when it carries its own connection's credentials.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use bloom_http::testing::{FakeHttp, Reply};
use bloom_http::{Method, Request};
use serde_json::{Value, json};

use super::{answer, body_of, lock, path_of, token_of, url_of};

#[derive(Clone, Debug)]
pub struct Sent {
    pub method: Method,
    pub host: String,
    pub path: String,
    pub token: String,
    pub query: HashMap<String, String>,
    pub body: Value,
}

type Route = Arc<dyn Fn(&Sent) -> Option<Reply> + Send + Sync>;

#[derive(Clone)]
pub struct Account {
    pub user_id: String,
    pub host: String,
    pub offline: bool,
}

pub fn account(user_id: &str, host: &str) -> Account {
    Account { user_id: user_id.into(), host: host.into(), offline: false }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum RefreshMode {
    #[default]
    Renew,
    Reject,
    Offline,
}

#[derive(Default)]
struct State {
    accounts: HashMap<String, Account>,
    /// Refresh token to the access token it renews; both rotate, as on the server.
    refresh_tokens: HashMap<String, String>,
    refresh_mode: RefreshMode,
    refreshes: usize,
    renewed: usize,
    on_refresh: Option<Arc<dyn Fn() + Send + Sync>>,
    on_logout: Option<Arc<dyn Fn() + Send + Sync>>,
    route: Option<Route>,
}

#[derive(Clone)]
pub struct Servers {
    pub http: FakeHttp,
    state: Arc<Mutex<State>>,
}

impl Servers {
    pub fn new() -> Self {
        let http = FakeHttp::new();
        let servers = Self { http: http.clone(), state: Arc::default() };
        let state = servers.state.clone();
        http.handle(move |request| Some(respond(&state, &describe(request))));
        servers
    }

    pub fn add(&self, token: &str, account: Account) {
        lock(&self.state).accounts.insert(token.into(), account);
    }

    pub fn remove(&self, token: &str) -> Option<Account> {
        lock(&self.state).accounts.remove(token)
    }

    pub fn knows(&self, token: &str) -> bool {
        lock(&self.state).accounts.contains_key(token)
    }

    pub fn set_offline(&self, token: &str, offline: bool) {
        lock(&self.state).accounts.get_mut(token).expect("an account").offline = offline;
    }

    /// The access token stops working; its refresh token still does.
    pub fn expire(&self, access: &str, refresh: &str) {
        let account = self.remove(access).expect("an account");
        let mut state = lock(&self.state);
        state.accounts.insert(format!("{access}-expired"), account);
        state.refresh_tokens.insert(refresh.into(), format!("{access}-expired"));
    }

    pub fn set_refresh(&self, mode: RefreshMode) {
        lock(&self.state).refresh_mode = mode;
    }

    pub fn refreshes(&self) -> usize {
        lock(&self.state).refreshes
    }

    /// Runs after the server renewed, before its answer goes out.
    pub fn on_refresh(&self, hook: impl Fn() + Send + Sync + 'static) {
        lock(&self.state).on_refresh = Some(Arc::new(hook));
    }

    /// Runs before the server ends a session.
    pub fn on_logout(&self, hook: impl Fn() + Send + Sync + 'static) {
        lock(&self.state).on_logout = Some(Arc::new(hook));
    }

    /// Answers what the servers do not know, for accounts they do.
    pub fn route(&self, route: impl Fn(&Sent) -> Option<Reply> + Send + Sync + 'static) {
        lock(&self.state).route = Some(Arc::new(route));
    }

    pub fn requests(&self) -> Vec<Sent> {
        self.http.requests().iter().map(describe).collect()
    }

    pub fn count(&self, path: &str) -> usize {
        self.requests().iter().filter(|request| request.path == path).count()
    }

    pub fn logouts(&self) -> Vec<Sent> {
        self.requests().into_iter().filter(is_logout).collect()
    }
}

fn is_logout(request: &Sent) -> bool {
    matches!(request.path.as_str(), "/Sessions/Logout" | "/api/v2/auth/logout")
}

pub fn describe(request: &Request) -> Sent {
    let url = url_of(request);
    Sent {
        method: request.method,
        host: url.host_str().unwrap_or_default().to_owned(),
        path: path_of(request),
        token: token_of(request),
        query: url.query_pairs().into_owned().collect(),
        body: body_of(request),
    }
}

fn respond(state: &Mutex<State>, request: &Sent) -> Reply {
    if request.path == "/api/v2/auth/refresh" {
        return refresh(state, request);
    }
    let (account, route, logout) = {
        let state = lock(state);
        (state.accounts.get(&request.token).cloned(), state.route.clone(), state.on_logout.clone())
    };
    let Some(account) = account.filter(|account| account.host == request.host) else { return answer(401, "") };
    if account.offline {
        return answer(503, "");
    }
    if request.method == Method::Post && is_logout(request) {
        if let Some(hook) = logout {
            hook();
        }
        lock(state).accounts.remove(&request.token);
        return answer(204, "");
    }
    if let Some(reply) = route.and_then(|route| route(request)) {
        return reply;
    }
    let user = &account.user_id;
    match request.path.as_str() {
        "/api/v2/account/me" => {
            let user =
                json!({"id": user, "username": user, "role": "user", "permissions": [], "download_allowed": false});
            answer(200, user.to_string())
        }
        "/api/v2/profiles" => {
            answer(200, r#"{"items":[{"id":"p-1","name":"Main","has_pin":false,"is_child":false,"is_primary":true}]}"#)
        }
        path if path.starts_with("/Users/") => answer(200, json!({"Id": user, "Name": user}).to_string()),
        _ => answer(404, ""),
    }
}

fn refresh(state: &Mutex<State>, request: &Sent) -> Reply {
    let token = request.body["refresh_token"].as_str().unwrap_or_default();
    let (reply, hook) = {
        let mut state = lock(state);
        state.refreshes += 1;
        let renews = match state.refresh_mode {
            RefreshMode::Offline => return answer(503, ""),
            RefreshMode::Reject => None,
            RefreshMode::Renew => state.refresh_tokens.remove(token),
        };
        let Some(old) = renews else { return answer(401, "") };
        state.renewed += 1;
        let (access, refresh) = (format!("access-r{}", state.renewed), format!("refresh-r{}", state.renewed));
        if let Some(account) = state.accounts.remove(&old) {
            state.accounts.insert(access.clone(), account);
        }
        state.refresh_tokens.insert(refresh.clone(), access.clone());
        let body = json!({"access_token": access, "refresh_token": refresh, "expires_in": 900});
        (answer(200, body.to_string()), state.on_refresh.clone())
    };
    if let Some(hook) = hook {
        hook();
    }
    reply
}
