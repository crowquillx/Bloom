#![forbid(unsafe_code)]
// No console window beside Bloom on Windows.
#![cfg_attr(windows, windows_subsystem = "windows")]

mod alone;
mod app;
mod clock;
mod art;
mod demo;
mod icons;
mod id;
mod input;
mod keys;
mod library;
mod live;
mod media;
mod metrics;
mod nav;
mod screens;
mod theme;
mod ui;

use app::{Bloom, view};
use bloom_config::input::{Gamepad, GamepadEvent, InputBindings};
use bloom_config::security::CredentialStore;
use bloom_config::logging::{LogOptions, Logger};
use bloom_config::{Config, Paths};
use bloom_rt::Timers;
use id::Id;
use library::Title;
use metrics::LayoutMode;
use rune::{App, AppSpec, TextEdit};
use screens::onboarding::{ServerKind, Step};

const FONTS: &[&[u8]] = &[
    include_bytes!("../assets/fonts/Inter-Regular.ttf"), include_bytes!("../assets/fonts/Inter-Medium.ttf"),
    include_bytes!("../assets/fonts/Inter-SemiBold.ttf"), include_bytes!("../assets/fonts/Inter-Bold.ttf"),
    include_bytes!("../assets/fonts/InterDisplay-Bold.ttf"), include_bytes!("../assets/fonts/BloomIcons.ttf"),
    include_bytes!("../assets/fonts/BloomIconsFilled.ttf"),
    // For the subtitle preview; mpv gets its own copies.
    include_bytes!("../../bloom-config/assets/mpv-fonts/GandhiSans-Regular.otf"), include_bytes!("../../bloom-config/assets/mpv-fonts/GandhiSans-Bold.otf"),
];

/// Named states for headless screenshots and visual tests: `--test-mode --snap out.png --scene home-tv`.
const SCENES: &[(&str, fn(&mut Bloom))] = &[
    ("home-tv", |s| { s.config.set_layout_mode(LayoutMode::TenFoot); s.onboarding = None; }),
    ("home-desk", |s| { s.onboarding = None; s.config.set_layout_mode(LayoutMode::Desktop); }),
    ("library-tv", |s| library(s, app::Page::Series)),
    ("library-desk", |s| { let page = nth_library(s, 0); desk(s, page); screens::grid::read(s); }),
    ("filters-tv", |s| { let page = nth_library(s, 1); library(s, page); s.grid.panel = Some(screens::grid::Panel::Filters); }),
    ("filters-desk", |s| { let page = nth_library(s, 0); desk(s, page); screens::grid::read(s); s.grid.panel = Some(screens::grid::Panel::Filters); }),
    ("shelves-tv", |s| { let page = nth_library(s, 0); library(s, page); s.grid.look = screens::grid::Look::Shelves; }),
    ("collections-tv", |s| { let page = nth_library(s, 0); library(s, page); s.grid.look = screens::grid::Look::Collections; }),
    ("shelves-desk", |s| { let page = nth_library(s, 0); desk(s, page); screens::grid::read(s); s.grid.look = screens::grid::Look::Shelves; }),
    ("history-tv", |s| (s.onboarding, s.page) = (None, app::Page::History)),
    ("history-desk", |s| desk(s, app::Page::History)),
    ("devices-tv", |s| (s.onboarding, s.page) = (None, app::Page::Devices)),
    ("devices-desk", |s| desk(s, app::Page::Devices)),
    ("taste-tv", |s| { (s.onboarding, s.page) = (None, app::Page::Taste); s.taste.picked = s.taste.items.iter().copied().skip(1).step_by(2).take(3).collect(); }),
    ("taste-desk", |s| { desk(s, app::Page::Taste); s.taste.picked = s.taste.items.iter().copied().skip(1).step_by(2).take(5).collect(); }),
    ("shelf-failed-tv", |s| { let page = nth_library(s, 0); library(s, page); broken_shelf(s); }),
    ("shelf-failed-desk", |s| { let page = nth_library(s, 0); desk(s, page); screens::grid::read(s); broken_shelf(s); }),
    ("seasons-failed-tv", |s| (s.onboarding, s.page) = (None, app::Page::Title(without_seasons(s)))),
    ("seasons-failed-desk", |s| { let at = without_seasons(s); desk(s, app::Page::Title(at)); }),
    ("title-tv", |s| (s.onboarding, s.page) = (None, app::Page::Title(detailed(s)))),
    ("title-desk", |s| desk(s, app::Page::Title(detailed(s)))),
    ("movie-tv", |s| (s.onboarding, s.page) = (None, app::Page::Title(movie(s)))),
    ("movie-desk", |s| desk(s, app::Page::Title(movie(s)))),
    ("episode-tv", |s| (s.onboarding, s.page) = (None, episode(s))),
    ("episode-desk", |s| { let page = episode(s); desk(s, page); }),
    ("collection-tv", |s| (s.onboarding, s.page) = (None, collection(s))),
    ("collection-desk", |s| { let page = collection(s); desk(s, page); }),
    ("next-tv", |s| ending(s, 0, false)),
    ("next-ask-tv", |s| ending(s, 0, true)),
    ("next-desk", |s| { s.config.set_layout_mode(LayoutMode::Desktop); ending(s, 0, false); }),
    ("caught-up-tv", |s| { ending(s, 0, false); if let Some(after) = &mut s.after { (after.what, after.counting) = (screens::after::Ending::CaughtUp, None); } }),
    ("movie-end-tv", |s| ending(s, 1, false)),
    ("saver-tv", |s| { s.onboarding = None; s.saver = Some(-4.0); }),
    ("saver-logo-tv", |s| { s.onboarding = None; s.saver = Some(-4.0); s.config.set_screensaver_mode(bloom_config::config::ScreensaverMode::BouncingLogo); }),
    ("search-tv", |s| { (s.onboarding, s.page) = (None, app::Page::Search); }),
    ("search-found-tv", |s| { (s.onboarding, s.page) = (None, app::Page::Search); screens::search::type_text(s, "a"); }),
    ("search-desk", |s| { desk(s, app::Page::Search); screens::search::type_text(s, "vi"); }),
    ("upcoming-tv", |s| (s.onboarding, s.page) = (None, app::Page::Upcoming)),
    ("upcoming-desk", |s| desk(s, app::Page::Upcoming)),
    ("discover-tv", |s| (s.onboarding, s.page) = (None, app::Page::Discover)),
    ("discover-desk", |s| desk(s, app::Page::Discover)),
    ("person-tv", |s| (s.onboarding, s.page) = (None, person(s))),
    ("person-desk", |s| { let page = person(s); desk(s, page); }),
    ("settings-tv", |s| (s.onboarding, s.page) = (None, app::Page::Settings)),
    ("update-tv", |s| about(s, true)), ("about-tv", |s| about(s, false)),
    ("spaces-tv", |s| spaces(s, "")), ("space-tv", |s| spaces(s, "s1")),
    ("space-desk", |s| { spaces(s, "s1"); s.config.set_layout_mode(LayoutMode::Desktop); }),
    ("settings-desk", |s| desk(s, app::Page::Settings)),
    ("player-tv", |s| playing(s, true)),
    ("player-seek-tv", |s| { playing(s, true); if let Some(player) = &mut s.player { player.overlay.seek_only = true; } }),
    ("player-find-tv", |s| { playing(s, true); if let Some(player) = &mut s.player { player.overlay.panel = true; } live::subtitles::open(s); }),
    ("player-panel-tv", |s| { playing(s, true); if let Some(player) = &mut s.player { player.overlay.panel = true; } }),
    ("player-hidden-tv", |s| playing(s, false)),
    ("player-desk", |s| { s.config.set_layout_mode(LayoutMode::Desktop); playing(s, true); }),
    ("setup-layout", |_| {}),
    ("setup-layout-desk", |s| s.config.set_layout_mode(LayoutMode::Desktop)),
    ("setup-look", |s| step(s, Step::Look)),
    ("setup-server", |s| step(s, Step::Server)),
    ("setup-address", |s| step(s, Step::Address)),
    ("setup-signin", |s| step(s, Step::SignIn)),
    ("setup-playback", |s| step(s, Step::Playback)),
    ("setup-ready", |s| step(s, Step::Ready)),
];

fn playing(s: &mut Bloom, controls: bool) {
    let title = detailed(s);
    let mut player = demo::player(s, title);
    // Screenshots keep the controls up however long they take.
    (player.overlay.shown, player.overlay.until) = (controls, f64::MAX);
    (s.onboarding, s.page, s.player) = (None, app::Page::Player, Some(player));
}

/// The screen after the nth title with a page of its own, series first.
fn ending(s: &mut Bloom, nth: usize, asks: bool) {
    use screens::after::{After, Ending};
    let series = detailed(s);
    let movie = movie(s);
    let next = s.library.details[&series].opening_season().and_then(|season| Some(screens::after::Next::at(season, season.episodes.get(1)?))).filter(|_| nth == 0);
    let what = next.map_or(Ending::Movie, |next| Ending::Next(Box::new(next)));
    // Screenshots show the countdown under way.
    let counting = (nth == 0 && !asks).then_some((7.0, 10));
    (s.onboarding, s.page) = (None, app::Page::After);
    s.back.push(app::Left::page(app::Page::Title(if nth == 0 { series } else { movie }), ""));
    s.after = Some(After { title: if nth == 0 { series } else { movie }, what, shuffle: false, asks, counting, attempt: None });
}

/// With a new version to install, and the notice about it.
fn about(s: &mut Bloom, notice: bool) {
    (s.onboarding, s.page, s.settings.section) = (None, app::Page::Settings, screens::settings::Section::About);
    s.update = Some(bloom_updates::UpdateState { show_startup_popup: notice, ..demo::update() });
}

fn spaces(s: &mut Bloom, open: &str) {
    use screens::spaces::Level;
    (s.onboarding, s.page, s.settings.section) = (None, app::Page::Settings, screens::settings::Section::Spaces);
    s.workspace = demo::workspace();
    if !open.is_empty() { s.settings.level = Level::Space(open.into()); }
}

fn desk(s: &mut Bloom, page: app::Page) {
    s.config.set_layout_mode(LayoutMode::Desktop);
    (s.onboarding, s.page) = (None, page);
}

fn library(s: &mut Bloom, page: app::Page) {
    (s.onboarding, s.page) = (None, page);
    screens::grid::read(s);
}

/// A shelf whose other titles could not be read, short enough to show its end.
fn broken_shelf(s: &mut Bloom) {
    s.grid.look = screens::grid::Look::Shelves;
    let grid = &mut s.grid;
    if let Some(shelf) = grid.shelves.first_mut() { shelf.items.truncate(2); grid.more.insert(shelf.id.clone()); grid.broken.insert(shelf.id.clone()); }
}

/// A series whose seasons the server did not say.
fn without_seasons(s: &mut Bloom) -> Id<Title> {
    let at = detailed(s);
    let detail = s.library.details.entry(at).or_default();
    (detail.seasons, detail.no_seasons) = (Vec::new(), Some(ui::page::Reading::Failed("The server took too long to answer.".into())));
    at
}

fn movie(s: &Bloom) -> Id<Title> { s.library.titles.ids().find(|&id| s.library.details.contains_key(&id) && s.library.titles[id].kind == library::Kind::Movie).unwrap_or_default() }

fn collection(s: &Bloom) -> app::Page { app::Page::Collection(s.library.collections.ids().next().unwrap_or_default()) }

fn person(s: &Bloom) -> app::Page { app::Page::Person(s.library.people.ids().next().unwrap_or_default()) }

/// The nth library in the sidebar.
fn nth_library(s: &Bloom, nth: usize) -> app::Page { app::Page::Library(s.library.views[nth].id) }

/// The episode to continue of the first series.
fn episode(s: &Bloom) -> app::Page {
    let title = detailed(s);
    let (season, episode) = library::Target::of(&s.library, title).episode.unwrap_or_default();
    app::Page::Episode(title, season, episode)
}

/// The first series whose own page has seasons.
fn detailed(s: &Bloom) -> Id<Title> {
    s.library.titles.ids().find(|id| s.library.details.get(id).is_some_and(|detail| !detail.seasons.is_empty())).unwrap_or_default()
}

fn step(s: &mut Bloom, step: Step) {
    let setup = s.onboarding.get_or_insert_default();
    (setup.step, setup.server) = (step, ServerKind::Jellyfin);
    if step >= Step::Address { setup.address = TextEdit::new(&setup.found[0].address); }
    if step >= Step::SignIn { setup.username = TextEdit::new("lina"); }
}

fn main() {
    // What it prints still goes to the console it was started from.
    #[cfg(windows)]
    bloom_mpv::use_parent_console();
    // The process that makes seek previews is this program too.
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|arg| arg == bloom_mpv::seek_preview::HELPER_FLAG) { std::process::exit(bloom_mpv::seek_preview::run_helper(&args[1..])); }
    if let Some(unknown) = unknown_option(&args) { eprintln!("Unknown option '{unknown}'.\n\n{HELP}"); std::process::exit(1); }
    if let Some(answer) = command_line(&args) { println!("{answer}"); return; }
    // Pictures, tests and profiles for trying things out have settings of their own.
    let alone = if is_rehearsal() || live::scratch::dir().is_some() { None } else { let Some(alone) = alone::claim(Paths::system().as_ref()) else { return }; Some(alone) };
    rune::tooling::set_app_id(alone::APP_ID);
    let app = App::new(spec()).compositor(ui::stretch::Stretch::default()).on_visibility(live::engine::visible).on_focus(|s, on, _| s.in_front = on).on_window_key(|key| live::controls::hold(key.repeat()));
    let handle = app.handle();
    let wake = handle.clone();
    live::WAKE.install(move || wake.wake());
    app.settle_ready(std::time::Duration::from_secs(20), |s: &Bloom| live::is_settled(s)).on_ready(move |window| {
        let (pad, window) = (handle.clone(), window.clone());
        handle.update(move |s: &mut Bloom, tx| {
            s.enter_page(tx);
            if s.config.launch_in_fullscreen() && !is_rehearsal() { tx.toggle_full_screen(); }
            let events = bloom_rt::Signal::new();
            events.subscribe(move |event: &GamepadEvent| { let event = *event; pad.update(move |s, tx| live::controls::pressed(s, event, tx)); }).forever();
            s.gamepad = Some(Gamepad::start(InputBindings::new(s.config.clone()), events));
            live::controls::main_window(s, window.clone());
            live::engine::warm_up(s, tx);
            live::updates::check_at_startup(s);
        });
    }).run();
    live::engine::quit();
    if let Some(log) = LOG.get() { log.shut_down(); }
    // Everything is written, so the next one may start.
    drop(alone);
    if screens::session::RESTART.load(std::sync::atomic::Ordering::Relaxed) && let Ok(own) = std::env::current_exe()
        && let Err(error) = std::process::Command::new(own).args(std::env::args_os().skip(1)).spawn() { eprintln!("Bloom could not start again: {error}"); }
}

static LOG: std::sync::OnceLock<Logger> = std::sync::OnceLock::new();

const HELP: &str = "Bloom - Media Client for Jellyfin and Silo Servers

Usage: bloom [options]

  -h, --help     Show this help
      --version  Show the version
  -v, --verbose  Log everything for this run, also to the console, whatever the settings say
      --test-mode  Open with an invented library instead of your servers";

/// What an option asks to print instead of opening Bloom.
fn command_line(args: &[String]) -> Option<String> {
    let has = |names: &[&str]| args.iter().any(|arg| names.contains(&arg.as_str()));
    if has(&["-h", "--help"]) { return Some(HELP.to_owned()); }
    has(&["--version"]).then(|| format!("Bloom {}", env!("CARGO_PKG_VERSION")))
}

/// Options of the headless pictures and tests take values, so then nothing is checked.
fn unknown_option(args: &[String]) -> Option<&str> {
    if args.iter().any(|arg| matches!(arg.as_str(), "--snap" | "--scene" | "--strip")) { return None; }
    const KNOWN: [&str; 6] = ["-h", "--help", "--version", "-v", "--verbose", "--test-mode"];
    args.iter().map(String::as_str).find(|arg| arg.starts_with('-') && !KNOWN.contains(arg))
}

/// Opens the settings, with a log that has been running since before.
fn open_config(paths: Paths) -> Config {
    let verbose = std::env::args().any(|arg| matches!(arg.as_str(), "-v" | "--verbose"));
    let log = LOG.get_or_init(|| Logger::install(&paths, LogOptions { console: verbose, verbose }, env!("CARGO_PKG_VERSION")));
    bloom_config::cache_migration::migrate(&paths);
    let config = Config::open(paths, Timers::new());
    config.follow_logging(log).forever();
    config
}

/// Screenshots, tests and `--test-mode` start from defaults and leave the user's own settings alone.
fn is_rehearsal() -> bool { cfg!(test) || std::env::args().any(|arg| matches!(arg.as_str(), "--test-mode" | "--snap" | "--scene" | "--strip")) }

fn start() -> Bloom {
    let scratch = live::scratch::dir();
    let own = if let Some(dir) = &scratch { Some((live::scratch::paths(), live::scratch::credentials(dir.clone()))) } else if is_rehearsal() { None } else { Some((Paths::system(), CredentialStore::system())) };
    let Some((paths, credentials)) = own else { return Bloom::new(fresh(scratch_config()), None) };
    let config = fresh(paths.map_or_else(scratch_config, open_config));
    let live = live::Live::start(&config, live::World::system(credentials));
    if scratch.is_some() { live::scratch::sign_in(&live); }
    let mut s = Bloom::new(config, Some(live));
    live::account::restore(&mut s);
    s
}

/// Before the first choice, setup starts from Bloom's own look.
fn fresh(config: Config) -> Config {
    if !config.onboarding_completed() { config.set_theme("Bloom"); }
    config
}

fn scratch_config() -> Config {
    static COUNT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let count = COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    Config::new(Paths::under(std::env::temp_dir().join(format!("bloom-scratch-{}-{count}", std::process::id()))), Timers::manual())
}

fn spec() -> AppSpec<Bloom> {
    AppSpec {
        min_size: Some((720.0, 480.0)), scenes: SCENES, fonts: FONTS, families: ("Inter", "ui-monospace"),
        on_key: Some(Bloom::key), poll: Some(live::controls::poll_main), ..AppSpec::new("Bloom", (1280.0, 800.0), start, view)
    }
}

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_live;
#[cfg(test)]
mod tests_title;
