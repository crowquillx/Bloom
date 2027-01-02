//! Signing in and out, and who is signed in.

use super::pages;
use crate::app::{Bloom, Can, Page, Shuffles};
use crate::demo;
use crate::screens::onboarding;
use crate::screens::account::{Device, Devices};
use crate::screens::onboarding::{Code, Found, Gate, Onboarding, Profile, ServerKind, Step};
use crate::screens::session::{Account, Space};
use crate::ui::page::Reading;
use crate::ui::rating::Scale;
use bloom_models::{CollectionKind, Secret, ShuffleScopeKind};
use bloom_models::provider::{ProviderCapability, ProviderKind};
use bloom_profiles::{WorkspaceError, WorkspaceEvent};
use bloom_services::AuthEvent;
use bloom_services::{DeviceList, Devices as AccountDevices, Revoked};
use bloom_services::library::RatingScale;
use bloom_services::auth::{Attempt, DeviceSignInMethod, DeviceSignInState, SignIn, SignInOptionsState};
use rune::{TextEdit, Tx};
use std::collections::HashMap;

fn kind(kind: ServerKind) -> Option<ProviderKind> { match kind { ServerKind::Jellyfin => Some(ProviderKind::Jellyfin), ServerKind::Silo => Some(ProviderKind::Silo), ServerKind::Detect => None } }

/// An address has no spaces, but a pasted or dictated one may.
pub fn tidy(address: &str) -> String { address.split_whitespace().collect() }

/// Opens the last session, or asks for one.
pub fn restore(s: &mut Bloom) {
    s.reading.insert(Page::Home, Reading::Busy);
    s.ask("sign-in", |reader| reader.auth.restore(), |s, tx, result| match result {
        // Its event reads Home.
        Ok(Some(SignIn::Done)) => {}
        Ok(Some(step)) => { ask_again(s, tx); show(s, step, tx); }
        Ok(None) => ask_again(s, tx),
        Err(error) => s.failed(Page::Home, &error, tx),
    });
}

/// The way in, for someone who is signed in nowhere.
fn ask_again(s: &mut Bloom, tx: &mut Tx) {
    if s.onboarding.is_none() { s.onboarding = Some(Onboarding { adding: true, required: true, step: Step::Server, ..Onboarding::default() }); }
    s.enter_page(tx);
}

/// Follows the steps of a sign-in on screen.
fn show(s: &mut Bloom, step: SignIn, tx: &mut Tx) {
    let (profiles, entering) = s.live.as_ref().map(|live| (live.reader.auth.profiles(), live.reader.auth.profile_to_enter())).unwrap_or_default();
    let Some(setup) = &mut s.onboarding else { return };
    setup.busy = false;
    // Its event led on already.
    if step == SignIn::Done { return; }
    setup.step = Step::SignIn;
    setup.profiles = profiles.into_iter().map(|p| Profile { id: p.id, name: p.name, has_pin: p.has_pin, is_child: p.is_child }).collect();
    // The only profile is chosen without asking.
    setup.gate = match entering { Some(id) if step == SignIn::EnterPin => { setup.pin = TextEdit::new(""); Gate::Pin(id) } _ => Gate::Profiles };
    s.enter_page(tx);
}

/// Something of a sign-in that Back can abandon, also before a worker took it on.
fn attempt(s: &mut Bloom) -> Attempt {
    let new = Attempt::default();
    if let Some(live) = &mut s.live { live.signing = new.clone(); }
    new
}

fn work(s: &mut Bloom, run: impl FnOnce(&super::Reader, &Attempt) -> super::Result<SignIn> + Send + 'static) {
    let attempt = attempt(s);
    if let Some(setup) = &mut s.onboarding { (setup.busy, setup.problem) = (true, String::new()); }
    s.ask("sign-in", move |reader| run(reader, &attempt), |s, tx, result| match result {
        Ok(step) => show(s, step, tx),
        Err(error) => { if let Some(setup) = &mut s.onboarding { (setup.busy, setup.problem) = (false, error.user_message().to_owned()); } }
    });
}

/// Finds out what answers at the typed address, and how to sign in there.
pub fn check_address(s: &mut Bloom, tx: &mut Tx) {
    if s.live.is_none() { return onboarding::go_on(s, tx); }
    let Some(setup) = &mut s.onboarding else { return };
    (setup.busy, setup.problem) = (true, String::new());
    let (choice, address) = (kind(setup.server), tidy(&setup.address.text));
    s.ask("sign-in", move |reader| {
        reader.auth.set_provider_choice(choice);
        reader.auth.check_sign_in_options(&address);
        Ok(reader.auth.sign_in_options())
    }, |s, tx, result| {
        let Some(setup) = &mut s.onboarding else { return };
        setup.busy = false;
        let Ok(options) = result else { return };
        if options.state != SignInOptionsState::Ready { setup.problem = "No media server answered there. Check the address, and that the server is running.".into(); return; }
        (setup.password_allowed, setup.code_allowed, setup.quick_connect) = (options.password, options.device, options.quick_connect);
        setup.server = if options.silo { ServerKind::Silo } else { ServerKind::Jellyfin };
        (setup.step, setup.gate) = (Step::SignIn, Gate::Password);
        s.enter_page(tx);
        if !options.password && options.device { start_code(s); }
    });
}

pub fn sign_in(s: &mut Bloom, tx: &mut Tx) {
    if s.live.is_none() { return onboarding::go_on(s, tx); }
    let Some(setup) = &mut s.onboarding else { return };
    let (address, username, password) = (tidy(&setup.address.text), setup.username.text.trim().to_owned(), Secret::from(setup.password.text.as_str()));
    work(s, move |reader, attempt| reader.auth.sign_in_as(attempt, &address, &username, &password));
}

pub fn choose_profile(s: &mut Bloom, id: String) {
    work(s, move |reader, attempt| reader.auth.select_profile_as(attempt, &id));
}

pub fn enter_pin(s: &mut Bloom) {
    let Some(setup) = &mut s.onboarding else { return };
    let (Gate::Pin(id), pin) = (setup.gate.clone(), Secret::from(setup.pin.text.trim())) else { return };
    setup.pin = TextEdit::new("");
    work(s, move |reader, attempt| reader.auth.verify_pin_as(attempt, &id, &pin));
}

/// A code to approve on another device, instead of typing a password with a remote.
pub fn start_code(s: &mut Bloom) {
    if s.live.is_none() { return; }
    let Some(setup) = &mut s.onboarding else { return };
    (setup.gate, setup.code, setup.problem) = (Gate::Code, Code::default(), String::new());
    let address = tidy(&setup.address.text);
    let attempt = attempt(s);
    s.ask("code", move |reader| reader.auth.start_device_sign_in_as(&attempt, &address), |s, _, result| if let (Err(error), Some(setup)) = (result, &mut s.onboarding) { setup.problem = error.user_message().to_owned(); });
}

/// Leaves the step of a sign-in without finishing it.
pub fn step_back(s: &mut Bloom) -> bool {
    let Some(live) = &s.live else { return false };
    let (auth, attempt) = (live.reader.auth.clone(), live.signing.clone());
    let Some(setup) = &mut s.onboarding else { return false };
    if setup.step == Step::SignIn && (setup.busy || setup.gate == Gate::Code) {
        // Here and not on a thread, so that it cannot reach a sign-in that is started next.
        attempt.cancel();
        // Too late: it is done, and the news of it is on its way.
        if auth.has_signed_in(&attempt) { return true; }
    }
    // Whatever is being asked is about the step that is left, and must not lead on from the one before.
    setup.busy = false;
    setup.problem.clear();
    let step = setup.step;
    s.forget("sign-in");
    s.forget("code");
    let abandon = |attempt: Attempt| { let auth = auth.clone(); std::thread::spawn(move || auth.abandon_sign_in(&attempt)); };
    let Some(setup) = s.onboarding.as_mut().filter(|_| step == Step::SignIn) else { return false };
    match setup.gate {
        // It may have got as far as an account, also when it failed after that. One that was
        // completed before is not what is left here.
        Gate::Password => { if !auth.has_signed_in(&attempt) { abandon(attempt); } false }
        Gate::Code => {
            setup.gate = Gate::Password;
            let password = setup.password_allowed;
            auth.cancel_device_sign_in();
            abandon(attempt);
            password
        }
        Gate::Pin(_) => { setup.gate = Gate::Profiles; true }
        // Half signed in: that session is of no use. Without passwords the way in is the address.
        Gate::Profiles => { setup.gate = Gate::Password; setup.password = TextEdit::new(""); abandon(auth.latest_attempt()); setup.password_allowed }
    }
}

fn refresh_code(s: &mut Bloom) {
    let Some(live) = &s.live else { return };
    let now = live.reader.auth.device_sign_in();
    let Some(setup) = s.onboarding.as_mut().filter(|setup| setup.gate == Gate::Code) else { return };
    setup.code = Code {
        text: now.user_code, page: if now.verification_page.is_empty() { now.verification_url } else { now.verification_page }, quick_connect: now.method == DeviceSignInMethod::QuickConnect, opened: now.opened, seconds: now.seconds_remaining,
        ended: matches!(now.state, DeviceSignInState::Expired | DeviceSignInState::Denied | DeviceSignInState::Failed), signing_in: now.state == DeviceSignInState::SigningIn,
    };
    setup.problem = match now.state { DeviceSignInState::Expired => "The code expired.".into(), DeviceSignInState::Denied => "The request was declined.".into(), _ => now.error };
}

fn is_signed_in(s: &Bloom) -> bool { s.live.as_ref().is_some_and(|live| live.reader.auth.is_authenticated()) }

pub fn happened(s: &mut Bloom, event: &AuthEvent, tx: &mut Tx) {
    if matches!(event, AuthEvent::AccountChanged | AuthEvent::SignedIn { .. } | AuthEvent::SignedOut | AuthEvent::SessionExpired { .. }) { super::requests::viewer_changed(s); }
    match event {
        AuthEvent::AccountChanged => pages::forget(s, tx),
        // Whoever is signed in by now counts: another account may have come or gone since.
        AuthEvent::SignedIn { .. } if !is_signed_in(s) => {}
        AuthEvent::SignedOut if is_signed_in(s) => {}
        AuthEvent::SignedIn { .. } => {
            shown(s);
            if let Some(setup) = &mut s.onboarding {
                (setup.busy, setup.problem) = (false, String::new());
                (setup.password, setup.pin) = (TextEdit::new(""), TextEdit::new(""));
                if setup.step == Step::SignIn { if setup.adding { s.onboarding = None; } else { setup.next(); } }
            }
            // A switch between spaces reads everything once it is done.
            if s.live.as_ref().is_some_and(|live| live.reader.workspace.state().read(|state| state.switching)) { return; }
            pages::load(s, Page::Home);
            what(s);
            s.enter_page(tx);
        }
        AuthEvent::SignedOut => ask_again(s, tx),
        AuthEvent::SessionExpired { .. } => {
            s.toast("Your sign-in has ended. Please sign in again.", tx);
            let address = s.live.as_ref().and_then(|live| live.reader.auth.active_connection()).map(|connection| (connection.base_url, connection.username));
            ask_again(s, tx);
            if let (Some((address, username)), Some(setup)) = (address, &mut s.onboarding) { (setup.address, setup.username, setup.step) = (TextEdit::new(&address), TextEdit::new(&username), Step::Address); }
        }
        AuthEvent::DeviceSignInChanged => refresh_code(s),
        AuthEvent::ProfilesChanged | AuthEvent::StepChanged(_) if s.onboarding.as_ref().is_some_and(|setup| setup.gate == Gate::Code) => {
            use bloom_services::auth::SignInStep;
            let step = s.live.as_ref().map(|live| live.reader.auth.step());
            match step { Some(SignInStep::Profile) => show(s, SignIn::ChooseProfile, tx), Some(SignInStep::Pin) => show(s, SignIn::EnterPin, tx), _ => {} }
        }
        _ => {}
    }
}

/// Another space, or another account of it, is signed in.
pub fn switched(s: &mut Bloom, event: &WorkspaceEvent, tx: &mut Tx) {
    if let WorkspaceEvent::SwitchFailed(error) = event { return s.toast(&error.user_message(), tx); }
    // Not when Bloom starts or someone signs in.
    let choosing = s.onboarding.is_none();
    super::requests::viewer_changed(s);
    pages::forget(s, tx);
    // A saved space opened instead of signing in again.
    s.onboarding.take_if(|setup| setup.adding);
    shown(s);
    // The screen may have had the new name before this was told, so it cannot say where Bloom was.
    let now = s.workspace.active_space_name.clone();
    let before = s.live.as_mut().map(|live| std::mem::replace(&mut live.space, now.clone())).unwrap_or_default();
    if choosing && !before.is_empty() && now != before { s.toast(&format!("Switched to {now}"), tx); }
    pages::load(s, Page::Home);
    what(s);
    s.enter_page(tx);
}

/// The merged space has other sources or shows other libraries.
pub fn sources_changed(s: &mut Bloom, tx: &mut Tx) {
    what(s);
    if s.page == Page::Home { s.load(Page::Home, tx); } else { s.stale.insert(Page::Home); }
    if s.page == Page::Search { crate::screens::search::run(s); }
}

/// Copies the spaces and badges to the screen when they changed.
pub fn shown(s: &mut Bloom) -> bool {
    let Some(live) = &mut s.live else { return false };
    let now = (live.reader.workspace.state().version(), live.badges.state().version());
    let before = std::mem::replace(&mut live.shown, now);
    if before.1 != now.1 { s.badges = live.badges.state().get(); s.abilities.poster_badges = s.badges.available; }
    if before.0 != now.0 {
        s.workspace = live.reader.workspace.state().get();
        if live.space.is_empty() { live.space.clone_from(&s.workspace.active_space_name); }
        let state = &s.workspace;
        s.spaces = state.spaces.iter().map(|space| Space { name: space.name.clone(), sources: space.detail.clone(), id: space.id.clone() }).collect();
        s.space = state.spaces.iter().position(|space| space.active).unwrap_or(0);
        s.account = state.connections.iter().find(|connection| connection.live).map(|connection| Account { name: connection.account_label.clone(), server: connection.server_label.clone(), kind: connection.provider_name.into() }).unwrap_or_default();
        // Cards say where they are from only where that differs.
        s.sources = if state.merged { state.spaces.iter().filter(|space| space.active).flat_map(|space| &space.members).filter(|source| source.member.enabled).map(|source| (source.member.connection_id.clone(), source.label.clone())).collect() } else { HashMap::new() };
    }
    before != now
}

/// Asks what each server on screen can do, as menus and pages depend on it.
fn what(s: &mut Bloom) {
    let mut all: Vec<Option<String>> = vec![None];
    all.extend(s.sources.keys().filter(|id| **id != s.workspace.active_connection_id).cloned().map(Some));
    s.ask_for("abilities", move |reader, answer| std::thread::scope(|scope| for connection in &all {
        scope.spawn(move || {
            let Ok(library) = reader.library.of(connection.as_deref()) else { return };
            let _ = library.load_not_interested_support();
            if connection.is_none() { library.probe_airings(); }
            let _ = library.load_shuffle_support();
            let cards = library.home_card_capabilities();
            let scale = library.rating_scale();
            let can = Can {
                watchlist: cards.watchlist, not_interested: library.supports_not_interested(), dismiss: cards.dismissals, forget_position: cards.resume_reset, rate: scale.is_some(),
                scale: if scale == Some(RatingScale::Likes) { Scale::Likes } else { Scale::Stars }, upcoming: library.supports_upcoming_airings(), taste: library.supports_taste_seed(),
                shuffle: Shuffles {
                    library: library.supports_shuffle(ShuffleScopeKind::Library), series: library.supports_shuffle(ShuffleScopeKind::Series), season: library.supports_shuffle(ShuffleScopeKind::Season),
                    collection: [CollectionKind::BoxSet, CollectionKind::Library, CollectionKind::User].map(|kind| library.supports_shuffle(ShuffleScopeKind::Collection(kind))),
                },
            };
            let rows = (library.supports_favorites_row(), library.supports_recommendations(), library.supports_watch_tonight(), library.supports(ProviderCapability::NextUpOptions));
            let (id, own) = (library.connection_id().to_owned(), connection.is_none());
            answer.send(move |s, _| {
                s.cans.insert(id, can);
                if own { s.can = can; (s.abilities.favorites_row, s.abilities.recommendations, s.abilities.watch_tonight, s.abilities.next_up_options) = rows; }
            });
        });
    }));
}

/// Another space.
pub fn switch(s: &mut Bloom, space: String, tx: &mut Tx) {
    if s.live.is_none() { return demo::switch(s, &space, tx); }
    s.ask("sign-in", move |reader| Ok(reader.workspace.switch(&space)), |s, tx, result| match result {
        Ok(Ok(SignIn::Done)) | Ok(Err(WorkspaceError::Superseded)) | Err(_) => {}
        Ok(Ok(step)) => { ask_again(s, tx); if let Some(setup) = &mut s.onboarding { setup.required = false; } show(s, step, tx); }
        Ok(Err(error)) => s.toast(&error.user_message(), tx),
    });
}

/// Leaves the session for a while, to sign in to another account. It joins `space`, or gets one
/// of its own.
pub fn begin_adding(s: &mut Bloom, space: Option<String>) {
    if s.live.is_none() { return demo::find_servers(s); }
    s.ask("adding", move |reader| { reader.workspace.begin_add(space.as_deref()); Ok(()) }, |_, _, _| {});
}

pub fn stop_adding(s: &mut Bloom) {
    s.ask("adding", |reader| Ok(reader.workspace.cancel_add()), |s, tx, result| if let Ok(Err(error)) = result && !matches!(error, WorkspaceError::Superseded) { s.toast(&error.user_message(), tx); });
}

pub fn sign_out(s: &mut Bloom, tx: &mut Tx) {
    if s.live.is_none() { return onboarding::add_server(s, tx); }
    s.ask("sign-in", |reader| { reader.workspace.sign_out(); Ok(()) }, |_, _, _| {});
}

/// Forgets a saved account for good.
pub fn remove(s: &mut Bloom, connection: String) {
    s.ask("remove-account", move |reader| Ok(reader.workspace.remove_connection(&connection)), |s, tx, result| if let Ok(Err(error)) = result { s.toast(&error.user_message(), tx); });
}

// Devices

pub fn devices(s: &mut Bloom) {
    s.read(Page::Devices, |reader| { let devices = AccountDevices::of(&reader.auth, None)?; Ok((devices.list()?, devices.can_revoke_others())) }, |s, _, (list, can_revoke)| list_devices(s, list, can_revoke));
}

fn list_devices(s: &mut Bloom, known: DeviceList, can_revoke: bool) {
    let day = |at: jiff::Timestamp| at.to_zoned(jiff::tz::TimeZone::system()).strftime(if crate::clock::is_12_hour() { "%-d %b %Y, %-I:%M %p" } else { "%-d %b %Y, %H:%M" }).to_string();
    let joined = |parts: Vec<String>| parts.into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" · ");
    let named = |name: &str| if name.is_empty() { "Unknown device".to_owned() } else { name.to_owned() };
    let account = s.live.as_ref().and_then(|live| live.reader.auth.active_connection()).map(|connection| connection.username).unwrap_or_default();
    let list = match &known {
        DeviceList::SignIns(devices) => devices.iter().map(|device| Device {
            name: named(&device.device_name), id: device.id.clone(), current: device.is_current,
            detail: joined(vec![device.ip_address.clone(), device.created_at.map(|at| format!("Signed in {}", day(at))).unwrap_or_default()]),
        }).collect(),
        DeviceList::Playback { sessions, current } => sessions.iter().map(|device| Device {
            name: named(&device.device_name), id: device.id.clone(), current: current.as_ref() == Some(&device.id),
            detail: joined(vec![
                format!("{} {}", device.client, device.client_version).trim().to_owned(),
                // An administrator sees everybody's.
                if device.user_name == account { String::new() } else { device.user_name.clone() },
                device.last_activity_date.map(|at| format!("Last active {}", day(at))).unwrap_or_default(),
            ]),
        }).collect(),
    };
    s.devices = Devices { list, can_revoke, all_at_once: matches!(known, DeviceList::Playback { .. }), known: Some(known) };
}

/// Signs one device out, or every other one for `None`. The page has already dropped them.
pub fn revoke(s: &mut Bloom, id: Option<String>) {
    let Some(known) = s.devices.known.clone() else { return };
    s.ask("revoke", move |reader| {
        let devices = AccountDevices::of(&reader.auth, None)?;
        let left = match id {
            Some(id) => match devices.revoke(&known, &id)? { Revoked::Other(left) => Some(left), Revoked::ThisDevice => None },
            None => { let answer = devices.revoke_others()?; if let Some(failure) = answer.failure { return Err(failure); } Some(answer.left) }
        };
        Ok((left, devices.can_revoke_others()))
    }, |s, tx, result| match result {
        Ok((Some(left), can_revoke)) => list_devices(s, left, can_revoke),
        Ok((None, _)) => sign_out(s, tx),
        Err(error) => { s.toast(error.user_message(), tx); s.load(Page::Devices, tx); }
    });
}

/// Lists what the network search has found so far, while the address is asked for.
pub fn poll(s: &mut Bloom, _: &mut Tx) -> bool {
    let Some(live) = &s.live else { return false };
    let searching = s.onboarding.as_ref().is_some_and(|setup| setup.step == Step::Address);
    live.discovery.set_active(searching);
    let Some(setup) = s.onboarding.as_mut().filter(|_| searching) else { return false };
    let state = live.discovery.state().get();
    let found: Vec<Found> = state.servers.into_iter().map(|server| Found { name: if server.name.is_empty() { server.address.clone() } else { server.name }, address: server.url, shown: server.address, saved: server.saved, kind: if server.provider == ProviderKind::Silo { ServerKind::Silo } else { ServerKind::Jellyfin } }).collect();
    let changed = setup.searching != state.searching || setup.found.len() != found.len();
    (setup.searching, setup.found) = (state.searching, found);
    changed
}
