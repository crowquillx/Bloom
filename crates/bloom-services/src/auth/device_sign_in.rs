//! Signing in with a code that someone approves on another device: a Silo device code or Jellyfin
//! Quick Connect.
//!
//! The flow polls at the server's pace until the request is decided or runs out, and withdraws a
//! live request when abandoned. The device code stays in memory. An approved sign-in then goes on
//! exactly like one with a password.

use std::sync::{Arc, Weak};
use std::time::Duration;

use bloom_config::logging::category::AUTH;
use bloom_http::{CancelToken, HttpTransport, RequestOptions, RetryPolicy, RetrySafety};
use bloom_models::provider::{
    ProviderAuthenticationRequest, ProviderAuthenticationResult, ProviderDeviceAuthorizationPoll,
    ProviderDeviceAuthorizationStatus as Status, ProviderRequestContext,
};
use bloom_models::{HttpMethod, Secret};
use bloom_rt::TimerHandle;
use jiff::Timestamp;

use super::*;

const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
const WITHDRAW_TIMEOUT: Duration = Duration::from_secs(10);
const MIN_INTERVAL: Duration = Duration::from_secs(1);
const MAX_INTERVAL: Duration = Duration::from_secs(60);
/// RFC 8628 `slow_down`: five seconds more for every later poll.
const SLOW_DOWN: Duration = Duration::from_secs(5);
/// Silo never holds a request past 30 minutes.
const MAX_LIFETIME: Duration = Duration::from_secs(31 * 60);
const MAX_FAILURES: u32 = 3;
const TICK: Duration = Duration::from_secs(1);

const UNSUPPORTED: &str = "This server can't sign in with a code.";
const UNEXPECTED: &str = "The server sent an unexpected reply. Try again.";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DeviceSignInState {
    #[default]
    Idle,
    Starting,
    /// Showing the code.
    Waiting,
    /// Approved; signing in.
    SigningIn,
    Expired,
    Denied,
    Failed,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DeviceSignInMethod {
    /// A code typed on a web page (Silo).
    #[default]
    Code,
    /// A code typed into another signed-in Jellyfin app.
    QuickConnect,
}

/// What to show of the flow.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct DeviceSignIn {
    pub state: DeviceSignInState,
    pub method: DeviceSignInMethod,
    pub user_code: String,
    /// The page with the code filled in, or without where the server has no such link.
    pub verification_url: String,
    /// The page to type the code on.
    pub verification_page: String,
    /// Someone has opened the request and is deciding.
    pub opened: bool,
    pub seconds_remaining: u64,
    pub error: String,
}

/// Whoever has the code can approve or take over the sign-in, so it never shows.
impl std::fmt::Debug for DeviceSignIn {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DeviceSignIn")
            .field("state", &self.state)
            .field("method", &self.method)
            .field("has_code", &!self.user_code.is_empty())
            .field("opened", &self.opened)
            .field("seconds_remaining", &self.seconds_remaining)
            .field("error", &self.error)
            .finish_non_exhaustive()
    }
}

struct Target {
    adapter: Arc<dyn ProviderAdapter>,
    base_url: String,
    detected: Option<ProviderDetectionResult>,
    method: DeviceSignInMethod,
    can_withdraw: bool,
    attempt: Attempt,
    /// Anonymous: address and device only.
    context: ProviderRequestContext,
}

impl Target {
    /// Jellyfin answers 401 once Quick Connect is turned off; Silo declares no 401 here.
    fn is_turned_off(&self, status: Option<u16>) -> bool {
        status == Some(401) && self.method == DeviceSignInMethod::QuickConnect
    }
}

/// Has its own transport: a session change must not drop a poll.
pub(super) struct DeviceSignInFlow {
    transport: HttpTransport,
    timers: Timers,
    executor: Executor,
    flow: Mutex<Flow>,
}

#[derive(Default)]
struct Flow {
    target: Option<Arc<Target>>,
    /// Ends requests and callbacks of this flow.
    cancel: CancelToken,
    state: DeviceSignInState,
    error: String,
    device_code: Secret,
    user_code: String,
    verification_uri: String,
    verification_uri_complete: String,
    opened: bool,
    interval: Duration,
    failures: u32,
    polling: bool,
    /// One last poll at the deadline, so that an approval just before it is not lost.
    final_poll_sent: bool,
    deadline: Duration,
    lifetime_cap: Duration,
    /// How far the server's clock is ahead.
    server_skew_ms: i64,
    poll_timer: Option<TimerHandle>,
    tick_timer: Option<TimerHandle>,
}

impl Flow {
    /// Ends the flow; a code that no longer works is not shown any longer.
    fn finish(&mut self, state: DeviceSignInState, error: impl Into<String>) {
        log::info!(target: AUTH, "Device sign-in ended: {state:?}");
        self.cancel.cancel();
        *self = Self {
            target: self.target.take(),
            verification_uri: std::mem::take(&mut self.verification_uri),
            cancel: self.cancel.clone(),
            state,
            error: error.into(),
            ..Self::default()
        };
    }

    fn reset(&mut self) -> bool {
        let was_idle = self.state == DeviceSignInState::Idle;
        self.cancel.cancel();
        *self = Self::default();
        !was_idle
    }
}

impl DeviceSignInFlow {
    pub fn new(transport: HttpTransport, timers: Timers, executor: Executor) -> Self {
        Self { transport, timers, executor, flow: Mutex::default() }
    }

    fn view(&self) -> DeviceSignIn {
        let flow = lock(&self.flow);
        let left = if flow.state == DeviceSignInState::Waiting {
            flow.deadline.saturating_sub(self.timers.now())
        } else {
            Duration::ZERO
        };
        let link = if flow.verification_uri_complete.is_empty() {
            &flow.verification_uri
        } else {
            &flow.verification_uri_complete
        };
        DeviceSignIn {
            state: flow.state,
            method: flow.target.as_ref().map(|target| target.method).unwrap_or_default(),
            user_code: flow.user_code.replace('-', " "),
            verification_url: link.clone(),
            verification_page: flow.verification_uri.clone(),
            opened: flow.opened,
            seconds_remaining: left.as_millis().div_ceil(1000) as u64,
            error: flow.error.clone(),
        }
    }

    /// The code was abandoned: withdraws it, so that nobody approves a request nobody waits for.
    fn abandon_if(&self, may: impl Fn(&Target) -> bool) -> bool {
        let mut flow = lock(&self.flow);
        if !flow.target.as_deref().is_some_and(may) {
            return false;
        }
        let withdraw = (flow.state == DeviceSignInState::Waiting)
            .then(|| flow.target.clone().map(|target| (target, flow.device_code.clone())))
            .flatten();
        let changed = flow.reset();
        drop(flow);
        if let Some((target, code)) = withdraw {
            self.withdraw(&target, &code);
        }
        changed
    }

    fn withdraw(&self, target: &Arc<Target>, code: &Secret) {
        if code.is_empty() || !target.can_withdraw {
            return;
        }
        let request = target.adapter.authenticator().create_device_authorization_cancel_request(code);
        let Some(request) = request else { return };
        // Withdrawing twice is the same as once. The answer does not matter: a code left alone
        // still runs out.
        let options = RequestOptions::idempotent()
            .retry(RetryPolicy { max_attempts: 2, ..RetryPolicy::default() })
            .attempt_timeout(WITHDRAW_TIMEOUT);
        let (transport, target, context) = (self.transport.clone(), target.clone(), target.context.clone());
        self.executor.spawn(move || {
            let request = ApiRequest::from(request).build(&*target.adapter, &context);
            let _ = transport.send_with(&options, &CancelToken::new(), || request.clone());
        });
    }
}

impl Auth {
    pub fn device_sign_in(&self) -> DeviceSignIn {
        self.0.device_sign_in.view()
    }

    /// Asks the server found by [`Auth::check_sign_in_options`] for a code. After that the flow
    /// goes on by itself: watch [`Auth::device_sign_in`].
    pub fn start_device_sign_in(&self, address: &str) -> Result<()> {
        self.start_device_sign_in_as(&Attempt::default(), address)
    }

    /// [`start_device_sign_in`](Self::start_device_sign_in) that can be abandoned from the moment
    /// it is asked for.
    pub fn start_device_sign_in_as(&self, attempt: &Attempt, address: &str) -> Result<()> {
        let found = self.found_server();
        let offered = found.options.device
            && found.options.state == SignInOptionsState::Ready
            && found.options.server == address.trim();
        let quick_connect = found.options.quick_connect;
        let adapter = self.adapter(if quick_connect { ProviderKind::Jellyfin } else { ProviderKind::Silo });
        let adapter = adapter
            .filter(|_| offered)
            .ok_or_else(|| ServiceError::refused("This server doesn't offer sign-in with a code."))?;
        self.leave_for(attempt)?;
        let target = Arc::new(Target {
            adapter,
            context: self.0.device.context(&found.base_url),
            base_url: found.base_url,
            detected: found.detected,
            method: if quick_connect { DeviceSignInMethod::QuickConnect } else { DeviceSignInMethod::Code },
            can_withdraw: found.can_withdraw,
            attempt: attempt.clone(),
        });
        let cancel = CancelToken::new();
        {
            let mut flow = lock(&self.0.device_sign_in.flow);
            // Whoever abandons it cancels the attempt first and ends the flow next.
            attempt.check()?;
            flow.reset();
            flow.target = Some(target.clone());
            flow.cancel = cancel.clone();
            flow.state = DeviceSignInState::Starting;
        }
        self.emit(AuthEvent::DeviceSignInChanged);
        self.request_code(&target, &cancel);
        Ok(())
    }

    /// Abandons the flow and withdraws its code.
    pub fn cancel_device_sign_in(&self) {
        self.end_device_sign_in_if(|_| true);
    }

    /// Leaves alone a flow that a newer sign-in started meanwhile.
    pub(super) fn end_abandoned_device_sign_in(&self) {
        self.end_device_sign_in_if(|target| target.attempt.check().is_err());
    }

    fn end_device_sign_in_if(&self, may: impl Fn(&Target) -> bool) {
        if self.0.device_sign_in.abandon_if(may) {
            self.emit(AuthEvent::DeviceSignInChanged);
        }
    }

    /// The sign-in moved on to profiles, a PIN or the app.
    pub(super) fn finish_device_sign_in(&self, attempt: &Attempt) {
        let changed = {
            let mut flow = lock(&self.0.device_sign_in.flow);
            let is_its_own = flow.target.as_ref().is_some_and(|target| target.attempt.0.is_same(&attempt.0));
            is_its_own && flow.state == DeviceSignInState::SigningIn && flow.reset()
        };
        if changed {
            self.emit(AuthEvent::DeviceSignInChanged);
        }
    }

    fn send_device_request(
        &self,
        target: &Target,
        cancel: &CancelToken,
        options: &RequestOptions,
        request: ProviderAuthenticationRequest,
    ) -> Result<Vec<u8>> {
        let transport = &self.0.device_sign_in.transport;
        let options = options.attempt_timeout(REQUEST_TIMEOUT);
        let answer =
            self.send_anonymous(transport, &options, cancel, &*target.adapter, &target.base_url, &request.into())?;
        Ok(answer.body)
    }

    /// Changes the flow unless it was abandoned meanwhile, and says so.
    fn update_flow(&self, cancel: &CancelToken, change: impl FnOnce(&mut Flow)) {
        {
            let mut flow = lock(&self.0.device_sign_in.flow);
            if cancel.is_canceled() {
                return;
            }
            change(&mut flow);
        }
        self.emit(AuthEvent::DeviceSignInChanged);
    }

    fn end_flow(&self, cancel: &CancelToken, state: DeviceSignInState, error: impl Into<String>) {
        self.update_flow(cancel, |flow| flow.finish(state, error));
    }

    fn request_code(&self, target: &Arc<Target>, cancel: &CancelToken) {
        let device = &self.0.device;
        let authenticator = target.adapter.authenticator();
        let Some(request) = authenticator.create_device_authorization_request(&device.name, &device.platform) else {
            return self.end_flow(cancel, DeviceSignInState::Failed, UNSUPPORTED);
        };
        // Each start opens a request on the server, so it is never repeated.
        let body = match self.send_device_request(target, cancel, &RequestOptions::default(), request) {
            Ok(body) => body,
            Err(error) => {
                let status = error.http_status();
                let gone = target.is_turned_off(status) || status == Some(404);
                let message = match status {
                    Some(429) => "Too many sign-in attempts. Wait a minute, then get a new code.",
                    Some(503) => "This server isn't offering sign-in with a code right now.",
                    _ if gone => "This server isn't offering sign-in with a code right now.",
                    _ => Some(error.user_message())
                        .filter(|text| !text.is_empty())
                        .unwrap_or("Could not reach the server."),
                };
                self.end_flow(cancel, DeviceSignInState::Failed, message);
                if gone {
                    self.offer_was_stale();
                }
                return;
            }
        };
        let authorization = authenticator.parse_device_authorization_response(&body);
        let Some(authorization) = authorization.filter(|authorization| authorization.is_valid()) else {
            return self.end_flow(cancel, DeviceSignInState::Failed, UNEXPECTED);
        };
        let seconds = |seconds: i64| Duration::from_secs(seconds.max(0).unsigned_abs());
        let interval = seconds(authorization.interval_seconds).clamp(MIN_INTERVAL, MAX_INTERVAL);
        log::info!(target: AUTH, "Device sign-in code issued; polling every {} s", interval.as_secs());
        let now = self.0.device_sign_in.timers.now();
        self.update_flow(cancel, |flow| {
            flow.interval = interval;
            flow.deadline = now + seconds(authorization.expires_in_seconds).min(MAX_LIFETIME);
            flow.lifetime_cap = now + MAX_LIFETIME;
            // The relative lifetime counts; the server's absolute expiry only tells its clock.
            flow.server_skew_ms = authorization.expires_at.map_or(0, |ends| {
                let expected = Timestamp::now().as_millisecond() + authorization.expires_in_seconds * 1000;
                ends.as_millisecond() - expected
            });
            flow.device_code = authorization.device_code;
            flow.user_code = authorization.user_code;
            flow.verification_uri = authorization.verification_uri;
            flow.verification_uri_complete = authorization.verification_uri_complete;
            flow.state = DeviceSignInState::Waiting;
            flow.poll_timer = Some(self.poll_after(cancel, interval));
            flow.tick_timer = Some(self.tick_after(cancel));
        });
    }

    /// The server stopped offering codes, so what the form shows for its address is wrong.
    fn offer_was_stale(&self) {
        let address = self.sign_in_options().server;
        self.forget_sign_in_options();
        self.check_sign_in_options(&address);
    }

    fn later(&self, cancel: &CancelToken, delay: Duration, job: fn(&Auth, &CancelToken)) -> TimerHandle {
        let (weak, cancel): (Weak<Inner>, _) = (Arc::downgrade(&self.0), cancel.clone());
        self.0.device_sign_in.timers.after(delay, move || {
            if let Some(auth) = weak.upgrade().map(Auth).filter(|_| !cancel.is_canceled()) {
                job(&auth, &cancel);
            }
        })
    }

    fn poll_after(&self, cancel: &CancelToken, delay: Duration) -> TimerHandle {
        self.later(cancel, delay.clamp(MIN_INTERVAL, MAX_INTERVAL), Self::start_poll)
    }

    fn tick_after(&self, cancel: &CancelToken) -> TimerHandle {
        self.later(cancel, TICK, Self::tick)
    }

    fn tick(&self, cancel: &CancelToken) {
        let now = self.0.device_sign_in.timers.now();
        let mut last_poll = false;
        self.update_flow(cancel, |flow| {
            if flow.state != DeviceSignInState::Waiting {
                return;
            }
            // A poll in flight may still bring the approval.
            if now >= flow.deadline && !flow.polling {
                if flow.final_poll_sent {
                    // A request that ran out needs no withdrawal.
                    return flow.finish(DeviceSignInState::Expired, "");
                }
                flow.final_poll_sent = true;
                flow.poll_timer = None;
                last_poll = true;
            }
            flow.tick_timer = Some(self.tick_after(cancel));
        });
        if last_poll {
            self.start_poll(cancel);
        }
    }

    fn start_poll(&self, cancel: &CancelToken) {
        let (target, code) = {
            let mut flow = lock(&self.0.device_sign_in.flow);
            if cancel.is_canceled() || flow.state != DeviceSignInState::Waiting || flow.polling {
                return;
            }
            let Some(target) = flow.target.clone() else { return };
            flow.polling = true;
            (target, flow.device_code.clone())
        };
        let Some(request) = target.adapter.authenticator().create_device_authorization_poll_request(&code) else {
            return self.end_flow(cancel, DeviceSignInState::Failed, UNSUPPORTED);
        };
        let (weak, cancel): (Weak<Inner>, _) = (Arc::downgrade(&self.0), cancel.clone());
        self.0.device_sign_in.executor.spawn(move || {
            if let Some(auth) = weak.upgrade().map(Auth) {
                auth.poll(&target, &cancel, &code, request);
            }
        });
    }

    fn poll(&self, target: &Arc<Target>, cancel: &CancelToken, code: &Secret, request: ProviderAuthenticationRequest) {
        // A status read may be repeated once. An answer that carries the tokens does so only once,
        // so a lost one is left to the next poll.
        let options = if request.method == HttpMethod::Get {
            let retry = RetryPolicy { max_attempts: 2, ..RetryPolicy::default() };
            RequestOptions { safety: RetrySafety::Idempotent, retry, ..RequestOptions::default() }
        } else {
            RequestOptions::default()
        };
        let answer = self.send_device_request(target, cancel, &options, request);
        if cancel.is_canceled() {
            return;
        }
        lock(&self.0.device_sign_in.flow).polling = false;
        match answer {
            Ok(body) => {
                let poll = target.adapter.authenticator().parse_device_authorization_poll_response(&body);
                self.handle_poll(target, cancel, code, poll);
            }
            Err(error) => self.handle_poll_error(target, cancel, code, &error),
        }
    }

    fn handle_poll(
        &self,
        target: &Arc<Target>,
        cancel: &CancelToken,
        code: &Secret,
        poll: ProviderDeviceAuthorizationPoll,
    ) {
        let signing_in = |flow: &mut Flow| {
            flow.state = DeviceSignInState::SigningIn;
            flow.device_code = Secret::default();
            flow.poll_timer = None;
            flow.tick_timer = None;
        };
        match poll.status {
            Status::Pending => {
                let now = self.0.device_sign_in.timers.now();
                let wait = Duration::from_secs(poll.poll_after_seconds.unwrap_or(0).max(0).unsigned_abs());
                self.update_flow(cancel, |flow| {
                    flow.failures = 0;
                    flow.opened = poll.opened;
                    if let Some(ends) = poll.expires_at {
                        let left = ends.as_millisecond() - flow.server_skew_ms - Timestamp::now().as_millisecond();
                        if let Ok(left @ 1..) = u64::try_from(left) {
                            flow.deadline = (now + Duration::from_millis(left)).min(flow.lifetime_cap);
                        }
                    }
                    flow.poll_timer = Some(self.poll_after(cancel, flow.interval.max(wait)));
                });
            }
            Status::Approved(result) => {
                log::info!(target: AUTH, "Device sign-in approved");
                self.update_flow(cancel, signing_in);
                self.accept_device_login(target, cancel, *result);
            }
            Status::Authorized => {
                log::info!(target: AUTH, "Device sign-in authorized; exchanging the code");
                self.update_flow(cancel, signing_in);
                self.exchange(target, cancel, code);
            }
            Status::Denied => self.end_flow(cancel, DeviceSignInState::Denied, ""),
            Status::Expired | Status::Canceled => self.end_flow(cancel, DeviceSignInState::Expired, ""),
            Status::Consumed => {
                self.end_flow(cancel, DeviceSignInState::Failed, "This code was already used. Get a new code.");
            }
            Status::Invalid => {
                self.0.device_sign_in.withdraw(target, code);
                self.end_flow(cancel, DeviceSignInState::Failed, UNEXPECTED);
            }
        }
    }

    fn handle_poll_error(&self, target: &Arc<Target>, cancel: &CancelToken, code: &Secret, error: &ServiceError) {
        let status = error.http_status();
        if status == Some(429) {
            return self.update_flow(cancel, |flow| {
                flow.interval = (flow.interval + SLOW_DOWN).min(MAX_INTERVAL);
                flow.poll_timer = Some(self.poll_after(cancel, flow.interval));
            });
        }
        // The server no longer knows this code.
        if status == Some(404) {
            return self.end_flow(cancel, DeviceSignInState::Expired, "");
        }
        if target.is_turned_off(status) {
            self.end_flow(cancel, DeviceSignInState::Expired, "");
            return self.offer_was_stale();
        }
        if !status.is_none_or(|status| status == 408 || status >= 500) {
            self.0.device_sign_in.withdraw(target, code);
            let message = Some(error.user_message()).filter(|text| !text.is_empty());
            return self.end_flow(cancel, DeviceSignInState::Failed, message.unwrap_or("Sign-in with a code failed."));
        }
        let mut lost = false;
        self.update_flow(cancel, |flow| {
            flow.failures += 1;
            log::warn!(target: AUTH, "Device sign-in poll {} failed: HTTP {status:?}", flow.failures);
            lost = flow.failures >= MAX_FAILURES;
            if lost {
                flow.finish(DeviceSignInState::Failed, "Lost contact with the server. Get a new code to try again.");
            } else {
                flow.poll_timer = Some(self.poll_after(cancel, flow.interval * (flow.failures + 1)));
            }
        });
        if lost {
            self.0.device_sign_in.withdraw(target, code);
        }
    }

    fn exchange(&self, target: &Arc<Target>, cancel: &CancelToken, code: &Secret) {
        let authenticator = target.adapter.authenticator();
        let Some(request) = authenticator.create_device_authorization_exchange_request(code) else {
            return self.end_flow(cancel, DeviceSignInState::Failed, UNSUPPORTED);
        };
        // The exchange opens a session and the code is good for one, so it is never repeated.
        match self.send_device_request(target, cancel, &RequestOptions::default(), request) {
            Ok(body) => {
                match authenticator.parse_login_response(&body).filter(ProviderAuthenticationResult::is_valid) {
                    Some(result) => self.accept_device_login(target, cancel, result),
                    None => self.end_flow(cancel, DeviceSignInState::Failed, UNEXPECTED),
                }
            }
            Err(error) => {
                let message = match error.http_status() {
                    Some(401 | 404) => "The server no longer accepts this code. Get a new code.",
                    _ => Some(error.user_message())
                        .filter(|text| !text.is_empty())
                        .unwrap_or("Couldn't finish signing in. Get a new code to try again."),
                };
                self.end_flow(cancel, DeviceSignInState::Failed, message);
            }
        }
    }

    fn accept_device_login(&self, target: &Arc<Target>, cancel: &CancelToken, result: ProviderAuthenticationResult) {
        let adapter = target.adapter.clone();
        let outcome = self.accept_login(&target.attempt, adapter, &target.base_url, target.detected.clone(), result);
        match outcome {
            Ok(_) | Err(ServiceError::SessionChanged) => self.finish_device_sign_in(&target.attempt),
            // Profiles can still fail to load after the approval.
            Err(error) => self.end_flow(cancel, DeviceSignInState::Failed, error.user_message()),
        }
    }
}
