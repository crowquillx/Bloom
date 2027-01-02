//! The link between the screens and the servers. A screen asks with [`Bloom::ask`] or
//! [`Bloom::read`]; the work runs on another thread and its answer is applied by the next poll.
//! A saved or invented library has no [`Live`]. What a screen asks for then is answered by
//! [`crate::demo`], so that the screens need not know.

pub mod account;
pub mod convert;
pub mod controls;
pub mod engine;
pub mod pages;
pub mod pictures;
mod ratings;
pub mod requests;
mod retiming;
pub mod scratch;
mod server;
mod stored;
pub mod subtitles;
pub mod updates;
pub mod writes;

use crate::app::{Bloom, Page};
use crate::ui::page::Reading;
use bloom_config::Config;
use bloom_config::config::PersistenceEvent;
use bloom_config::security::CredentialStore;
use bloom_discovery::{SavedServer, ServerDiscovery};
use bloom_http::HttpTransport;
use bloom_images::{CacheOptions, HttpImageFetcher, ImageCache, PlaybackTrimmer};
use bloom_rt::{Executor, Generation, Notifier, Timers};
use bloom_services::{Auth, AuthOptions, DeviceInfo, LibraryService, PlaybackService, ServiceError, SubtitleAppearanceSync};
use bloom_profiles::{MergedCatalog, PosterBadges, Repository, Workspace};
use rune::Tx;
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, LazyLock};

pub type Result<T> = std::result::Result<T, ServiceError>;
type Job = Box<dyn FnOnce(&mut Bloom, &mut Tx) + Send>;

/// Wakes the window. The app installs it once there is one.
pub static WAKE: LazyLock<Notifier> = LazyLock::new(Notifier::new);

/// Sends answers to the UI thread.
#[derive(Clone)]
pub struct Post { jobs: Sender<Job>, busy: Arc<AtomicUsize> }

impl Post {
    pub fn send(&self, job: impl FnOnce(&mut Bloom, &mut Tx) + Send + 'static) {
        // After the window closed nobody is waiting for it.
        let _ = self.jobs.send(Box::new(job));
        WAKE.notify();
    }

    fn working(&self) -> Working { self.busy.fetch_add(1, Ordering::AcqRel); Working(self.busy.clone()) }
}

/// Counts as work until it is dropped.
struct Working(Arc<AtomicUsize>);
impl Drop for Working { fn drop(&mut self) { self.0.fetch_sub(1, Ordering::AcqRel); } }

/// What a worker has to ask servers with.
#[derive(Clone)]
pub struct Reader { pub auth: Auth, pub library: LibraryService, pub playback: PlaybackService, pub workspace: Workspace, pub merged: MergedCatalog, pub requests: Arc<bloom_requests::MediaRequests>, stored: stored::Stored }

/// Where the answers to one question go. Once the same question is asked again, or the account
/// changed, they are dropped.
#[derive(Clone)]
pub struct Answer { post: Post, slot: String, ticket: u64 }

impl Answer {
    pub fn send(&self, show: impl FnOnce(&mut Bloom, &mut Tx) + Send + 'static) {
        let (slot, ticket) = (self.slot.clone(), self.ticket);
        self.post.send(move |s, tx| if s.live.as_ref().is_some_and(|live| live.tickets.get(&slot) == Some(&ticket)) { show(s, tx); });
    }
}

/// Everything outside Bloom that it talks to. Tests put stand-ins in its place.
#[derive(Clone)]
pub struct World {
    pub credentials: CredentialStore,
    pub transport: Arc<dyn Fn() -> HttpTransport + Send + Sync>,
    pub timers: Arc<dyn Fn() -> Timers + Send + Sync>,
    /// Players in place of this computer's mpv, whose screen and speakers are then left alone too.
    pub mpv: Option<Arc<dyn Fn() -> Arc<dyn bloom_mpv::PlayerBackend> + Send + Sync>>,
}

impl World {
    pub fn system(credentials: CredentialStore) -> Self { Self { credentials, transport: Arc::new(HttpTransport::system), timers: Arc::new(Timers::new), mpv: None } }
}

pub struct Live {
    world: World,
    pub reader: Reader,
    pub discovery: ServerDiscovery,
    pub badges: PosterBadges,
    /// The versions of the spaces and badges on screen.
    shown: (u64, u64),
    /// The name of the space that Bloom started with or that was last switched to.
    space: String,
    /// The sign-in that was asked for last.
    signing: bloom_services::auth::Attempt,
    /// The search that is being typed.
    typing: Generation,
    post: Post,
    inbox: Receiver<Job>,
    workers: Executor,
    /// The latest question of each kind.
    tickets: HashMap<String, u64>,
    asked: u64,
    /// Plays, once something was played or Bloom had a moment to look for mpv.
    engine: Option<engine::Engine>,
    /// Counts what was sent, as every change gets an answer of its own.
    written: u64,
    /// Changes the server does not have yet, or refused a moment ago.
    writing: HashMap<writes::Changed, Arc<std::sync::Mutex<writes::Line>>>,
    /// Counts the accounts that were on screen, one after the other.
    visit: u64,
    updates: bloom_updates::Updates,
    trimmer: PlaybackTrimmer,
    /// The version of what is known about updates that is on screen.
    known_update: u64,
}

impl Live {
    pub fn start(config: &Config, world: World) -> Self {
        let (jobs, inbox) = channel();
        let post = Post { jobs, busy: Arc::default() };
        let (timers, transport) = ((world.timers)(), world.transport.clone());
        let auth = Auth::new(AuthOptions {
            config: config.clone(), credentials: world.credentials.clone(), adapters: bloom_services::adapters(), transports: transport.clone(),
            device: DeviceInfo::system(env!("CARGO_PKG_VERSION"), config.device_id()), timers: timers.clone(), executor: Executor::new("bloom-auth", 4),
        });
        // It settles the space of a sign-in before others hear of that.
        let workspace = Workspace::new(auth.clone(), Repository::new(config.clone()), Executor::new("bloom-space", 1), WAKE.clone());
        let switches = post.clone();
        workspace.events().subscribe(move |event| { let event = event.clone(); switches.send(move |s, tx| account::switched(s, &event, tx)); }).forever();
        let events = post.clone();
        auth.events().subscribe(move |event| { let event = event.clone(); events.send(move |s, tx| account::happened(s, &event, tx)); }).forever();
        let library = LibraryService::new(auth.clone());
        let changes = post.clone();
        library.events().subscribe(move |event| { let event = event.clone(); changes.send(move |s, tx| writes::happened(s, &event, tx)); }).forever();
        let merged = MergedCatalog::new(auth.clone(), library.clone(), workspace.spaces().clone(), Executor::new("bloom-merged", 8), WAKE.clone());
        let sources = post.clone();
        merged.events().subscribe(move |_| sources.send(account::sources_changed)).forever();
        let badges = PosterBadges::new(auth.clone(), library.clone(), workspace.spaces().clone(), timers.clone(), Executor::new("bloom-badges", 2), WAKE.clone());
        let fetcher = HttpImageFetcher::new(transport(), Arc::new(bloom_services::artwork_provider(&auth)));
        // `pictures` holds what is decoded. A second copy here would double what they take.
        let options = CacheOptions { max_memory_bytes: 0, ..CacheOptions::from_config(config) };
        let images = Arc::new(ImageCache::new(options, Arc::new(fetcher), WAKE.clone()));
        images.follow_config(config);
        let trimmer = PlaybackTrimmer::new(images.clone(), config.clone());
        pictures::install(images);
        let looks = SubtitleAppearanceSync::new(&auth, library.clone());
        let known = config.clone();
        let saved = move || known.connections().into_iter().map(|c| SavedServer { provider: c.provider_kind, server_id: c.server_id, base_url: c.base_url }).collect();
        let discovery = if world.mpv.is_some() { ServerDiscovery::inert(WAKE.clone()) } else { ServerDiscovery::new(transport(), timers, Executor::new("bloom-find", 4), WAKE.clone(), saved) };
        let playback = PlaybackService::new(auth.clone());
        let settings = post.clone();
        config.changes().subscribe(move |setting| { let setting = setting.clone(); settings.send(move |s, _| pages::setting_changed(s, &setting)); }).forever();
        let files = post.clone();
        config.persistence().subscribe(move |event| if *event == PersistenceEvent::ErrorChanged { files.send(crate::screens::settings::tell_unsaved); }).forever();
        // They may have been unreadable when Bloom started.
        post.send(crate::screens::settings::tell_unsaved);
        let updates = updates::start(config, transport(), &post);
        let requests = requests::start(config, &auth, transport(), &post);
        let reader = Reader { auth, library, playback, workspace, merged, requests, stored: stored::Stored::open(config) };
        engine::at_quit(&reader, looks, updates.clone(), config);
        Self { world, trimmer, updates, known_update: u64::MAX, reader, discovery, badges, shown: (u64::MAX, u64::MAX), space: String::new(), signing: Default::default(), typing: Generation::default(), post, inbox, workers: Executor::new("bloom-read", 8), tickets: HashMap::new(), asked: 0, engine: None, written: 0, writing: HashMap::new(), visit: 0 }
    }

    fn is_busy(&self) -> bool { self.post.busy.load(Ordering::Acquire) > 0 }

    /// Another account: answers for the last one have no place any more. Its changes are still sent.
    /// Signing in is what makes it another account, so how that went is still to be told.
    fn forget_questions(&mut self) { self.tickets.retain(|slot, _| slot == "sign-in" || slot == "code"); self.visit += 1; }
}

/// Nothing is on its way any more. Screenshots wait for it.
pub fn is_settled(s: &Bloom) -> bool { s.live.as_ref().is_none_or(|live| !live.is_busy() && !pictures::is_loading()) }

/// Applies what the workers answered.
pub fn poll(s: &mut Bloom, tx: &mut Tx) -> bool {
    pages::poll(s);
    pages::keep_up(s, tx);
    let Some(live) = &s.live else { return crate::demo::poll(s, tx) };
    let jobs: Vec<Job> = live.inbox.try_iter().collect();
    let answered = !jobs.is_empty();
    for job in jobs { job(s, tx); }
    // Whoever opened the page went to the bar, as there was nothing on it yet.
    if answered && s.arriving && s.on_page() && !matches!(s.reading.get(&s.page), Some(Reading::Busy)) && s.has_content() { s.enter_page(tx); }
    let told = account::shown(s);
    if told { crate::screens::spaces::follow(s, tx); }
    let drawn = pictures::poll();
    let retry = pictures::next_try();
    if let Some(wait) = retry { tx.wake_at(s.clock + wait.as_secs_f64()); }
    account::poll(s, tx) | told | engine::poll(s, tx) | drawn | retry.is_some_and(|wait| wait.is_zero()) | answered
}

impl Bloom {
    /// Runs `work` on another thread. It can answer more than once. Asking about the same `slot`
    /// again drops what the earlier question still answers.
    pub fn ask_for(&mut self, slot: impl Into<String>, work: impl FnOnce(&Reader, &Answer) + Send + 'static) {
        let Some(live) = &mut self.live else { return };
        let slot = slot.into();
        live.asked += 1;
        live.tickets.insert(slot.clone(), live.asked);
        let answer = Answer { post: live.post.clone(), slot, ticket: live.asked };
        let (reader, working) = (live.reader.clone(), live.post.working());
        live.workers.spawn(move || {
            work(&reader, &answer);
            // Held until the answers before it were applied.
            answer.post.send(move |_, _| drop(working));
        });
    }

    /// Nobody waits for the answer about `slot` any more.
    pub fn forget(&mut self, slot: &str) { if let Some(live) = &mut self.live { live.tickets.remove(slot); } }

    pub fn ask<T: Send + 'static>(&mut self, slot: impl Into<String>, work: impl FnOnce(&Reader) -> Result<T> + Send + 'static, show: impl FnOnce(&mut Self, &mut Tx, Result<T>) + Send + 'static) {
        self.ask_for(slot, move |reader, answer| { let result = work(reader); answer.send(move |s, tx| show(s, tx, result)); });
    }

    /// Reads what a page cannot do without. Meanwhile it says that it is loading, and why it
    /// failed if it does.
    pub fn read<T: Send + 'static>(&mut self, page: Page, work: impl FnOnce(&Reader) -> Result<T> + Send + 'static, show: impl FnOnce(&mut Self, &mut Tx, T) + Send + 'static) {
        self.reading.insert(page, Reading::Busy);
        self.ask(format!("{page:?}"), work, move |s, tx, result| match result {
            Ok(value) => { s.reading.remove(&page); show(s, tx, value); }
            Err(error) => s.failed(page, &error, tx),
        });
    }

    pub(crate) fn failed(&mut self, page: Page, error: &ServiceError, tx: &mut Tx) {
        // The next account reads its own pages.
        if !matches!(error, ServiceError::SessionChanged) { self.failed_with(page, error.user_message(), tx); }
    }

    pub(crate) fn failed_with(&mut self, page: Page, reason: &str, tx: &mut Tx) {
        self.reading.insert(page, Reading::Failed(reason.to_owned()));
        // A library that waited for the list of them.
        if page == Page::Home && self.library.views.is_empty() && crate::app::is_library(self.page) { return self.failed_with(self.page, reason, tx); }
        // Someone may still be typing beside the message.
        if self.page == page && self.on_page() && !self.is_desktop() && !self.memory.knows(&self.rows(), &self.focused) { self.enter_page(tx); }
    }
}
