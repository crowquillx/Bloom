//! The app's state, routing and keys. Screens live in [`crate::screens`].

use crate::id::Id;
use crate::keys;
use crate::library::{Brand, Collection, Discovery, Episode, Kind, Library, Person, Season, Target, Title, View};
use crate::demo;
use crate::live::{self, Live};
use crate::metrics::{LayoutMode, Metrics};
use crate::nav::{Dir, Memory, Move, Row};
use crate::screens::settings::Abilities;
use crate::screens::{account, after, collection, discover, grid, home, libraries, onboarding, person, player, request, saver, search, settings, title, upcoming};
use crate::theme;
use crate::ui::dialog::Dialog;
use crate::ui::menu::Menu;
use crate::ui::page::Reading;
use crate::ui::{Ui, chrome};
use bloom_config::Config;
use bloom_config::sidebar::SidebarSettings;
use bloom_models::requests::BrowseKind;
use bloom_config::input::{Action, Binding, Gamepad, GamepadEvent, InputBindings, InputContext, KeyPress};
use rune::{Cx, El, Key, KeyEvent, TextEdit, Tx, el, row};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::ops::{Deref, DerefMut};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Page {
    #[default] Home,
    Movies, Series,
    /// One library.
    Library(Id<View>),
    /// Every library of the kind and server of this one, in a merged space.
    Combined(Id<View>),
    Title(Id<Title>),
    /// One episode, of a series and season.
    Episode(Id<Title>, Id<Season>, Id<Episode>),
    Collection(Id<Collection>),
    Person(Id<Person>),
    /// A category, by its Discover shelf.
    Browse(Id<Discovery>, Id<Brand>),
    Upcoming, Discover, Search, Settings,
    /// What was watched, where the account is signed in, and picking titles it likes.
    History, Devices, Taste,
    Player,
    /// What follows playback.
    After,
}

/// After this long in one place the focus rests, and the artwork behind the page follows it.
const RESTS: f64 = 0.25;
/// Seconds after which Home is read again when someone comes back to it.
const HOME_LASTS: f64 = 30.0;
/// Seconds to press the controller button that is to be bound.
const CAPTURE_WAIT: f64 = 8.0;

/// A page that something was opened from, as it was left.
#[derive(Default)]
pub struct Left { pub page: Page, pub focused: String, pub grid: grid::Grid, pub season: Option<Id<Season>>, pub browse: discover::Browse, pub expanded: bool, pub order: collection::Order }

impl Left { pub fn page(page: Page, focused: &str) -> Self { Self { page, focused: focused.into(), ..Self::default() } } }

/// What the server can shuffle.
#[derive(Clone, Copy, Debug)]
pub struct Shuffles {
    pub library: bool, pub series: bool, pub season: bool,
    /// By how it reads a collection: Jellyfin's, Silo's own, and a viewer's.
    pub collection: [bool; 3],
}

impl Shuffles {
    pub fn collections(&self, kind: Option<bloom_models::CollectionKind>) -> bool { kind.is_none_or(|kind| self.collection[kind as usize]) }
}

impl Default for Shuffles { fn default() -> Self { Self { library: true, series: true, season: true, collection: [true; 3] } } }

/// What the server lets this account do with titles.
#[derive(Clone, Copy, Debug)]
pub struct Can {
    pub watchlist: bool, pub not_interested: bool, pub rate: bool, pub scale: crate::ui::rating::Scale,
    /// Take a card off Continue Watching and Next Up, which Silo undoes, or forget where it stopped.
    pub dismiss: bool, pub forget_position: bool,
    pub upcoming: bool, pub taste: bool,
    pub shuffle: Shuffles,
}

impl Default for Can { fn default() -> Self { Self { watchlist: true, not_interested: true, rate: true, scale: crate::ui::rating::Scale::Stars, dismiss: true, forget_position: true, upcoming: true, taste: true, shuffle: Shuffles::default() } } }

/// Everything that goes when another account comes: what was read for this one, what is open, and
/// where someone is. A switch puts a new one in its place, so what is added here needs no clearing.
///
/// What the server allows and how the space is made up is not here, as that is set anew by the
/// services before or after the switch.
#[derive(Default)]
pub struct Visit {
    /// Home's shelves as the server sent them.
    pub shelves: live::pages::Shelves,
    /// Pages that something changed since they were read.
    pub stale: HashSet<Page>,
    /// The page has nothing to focus yet, so focus waits in the bar.
    pub arriving: bool,
    pub page: Page,
    /// Where Back leads.
    pub back: Vec<Left>,
    /// A card that gets focus once the scroller has built it, and how many frames to wait still.
    pub wanted: Option<(String, u8)>,
    pub memory: Memory,
    pub library: Library,
    /// The title Home's stage shows: a featured one, or on a TV the focused card's.
    pub hero: Option<Id<Title>>,
    pub featured: Vec<Id<Title>>,
    /// When the next featured title comes, on the frame clock.
    pub turn: Option<f64>,
    /// When Home was left. After a while it is read again.
    pub home_left: f64,
    /// What the server recommends has to be worked out anew.
    pub old_picks: bool,
    /// When to do that once more, as a server takes a while to learn from new favorites.
    pub picks_due: Option<f64>,
    /// Pictures for Home where nothing is featured.
    pub wallpapers: Vec<crate::library::Title>,
    pub removed: Option<home::Removal>,
    /// The season shown on a series page.
    pub season: Option<Id<Season>>,
    pub titles: title::State,
    pub grid: grid::Grid,
    pub search: search::Search,
    pub upcoming: upcoming::Filter,
    /// The choice the calendar was read for.
    pub calendar_of: &'static str,
    /// The day it was read on, as it starts with today.
    pub calendar_day: Option<jiff::civil::Date>,
    pub browse: discover::Browse,
    /// The title Discover describes: the last focused.
    pub spot: Option<Id<Title>>,
    /// A person's whole biography is shown.
    pub expanded: bool,
    pub request: Option<request::Request>,
    /// Categories to browse, before the page has a place for them.
    pub browsing: Vec<(BrowseKind, String, Vec<crate::library::Brand>)>,
    pub history: account::History,
    pub devices: account::Devices,
    pub taste: account::Taste,
    /// Home invites the viewer to pick titles they like.
    pub invite: bool,
    /// Pages that are waiting for the server, or that it failed.
    pub reading: HashMap<Page, Reading>,
    pub menu: Option<Menu>,
    /// The menus that led to this one, each with the line taken.
    pub menu_trail: Vec<(Menu, String)>,
    pub dialog: Option<Dialog>,
    /// The number that Left and Right change right now, by element key.
    pub adjusting: Option<String>,
    /// The season Up Next led to, and the one whose choice of tracks goes on in it.
    pub carried: Option<(String, String)>,
    /// Text being typed into settings, by element key.
    pub edits: HashMap<String, TextEdit>,
    /// What it shows from all over the library, once the server said.
    pub saver_titles: Vec<crate::library::Title>,
    pub player: Option<player::Player>,
    pub after: Option<after::After>,
}

pub struct Bloom {
    /// Its fields are used as if they were Bloom's own.
    pub visit: Visit,
    /// The servers. A saved or invented library has none, and its screens answer themselves.
    pub live: Option<Live>,
    /// What the signed-in server allows, and what each source of a merged space does.
    pub can: Can,
    pub cans: HashMap<String, Can>,
    pub workspace: bloom_profiles::WorkspaceState,
    /// The order of the libraries, which the settings file does not hold.
    pub sidebar: Arc<SidebarSettings>,
    /// The names of a merged space's sources, by connection.
    pub sources: HashMap<String, String>,
    pub badges: bloom_profiles::BadgeState,
    pub account: crate::screens::session::Account,
    /// What is known about new versions of Bloom.
    pub update: Option<bloom_updates::UpdateState>,
    /// Confirm does nothing until then, after a page that opened by itself.
    pub ignore_confirm_until: f64,
    /// Everything that is saved. Screens read it while they draw and write it as choices are made.
    pub config: Config,
    pub settings: settings::State,
    /// Somebody was told that the settings can't be saved, which stays on the Settings page while it lasts.
    pub told_unsaved: bool,
    pub abilities: Abilities,
    /// `(id, name)` of the outputs the player can use.
    pub audio_devices: Vec<(String, String)>,
    /// The control that has focus, by element key.
    pub focused: String,
    /// `Some` until first-run setup is finished.
    pub onboarding: Option<onboarding::Onboarding>,
    /// When the focus went elsewhere, until it has rested.
    pub moved: Option<f64>,
    /// The server can narrow the calendar down.
    pub upcoming_filters: bool,
    /// What was chosen there, by connection. It outlives a switch, but not Bloom.
    pub upcoming_choices: HashMap<String, upcoming::Filter>,
    /// Who takes requests, if anyone.
    pub offers: bloom_requests::Availability,
    /// Sources Home could not read when it last said so, and whether each needs a sign-in.
    pub gone: Vec<(String, bool)>,
    /// Numbers the lists that libraries show, on any page: an answer names the one it is for.
    lists: u32,
    /// A short message, and when it goes away on the frame clock.
    pub toast: Option<(String, f64)>,
    /// Where the pointer was last, and whether it is out of the way because keys are used.
    pub pointer: ((f32, f32), bool),
    /// How many repeats of a held key have changed it.
    held_for: u32,
    /// Bloom has the keyboard, rather than mpv or another app.
    pub in_front: bool,
    /// What the TV's keyboard types.
    pub keys: crate::ui::keyboard::Layer,
    pub gamepad: Option<Gamepad>,
    /// The player's controls, where they need a window of their own.
    pub controls: live::controls::Controls,
    /// Keys Bloom made itself and that are still to come. They mean what they are, whatever the
    /// viewer gave them to.
    pub made_keys: u8,
    /// The key at hand is one of those.
    literal: bool,
    /// The last press came from a controller.
    pub by_pad: bool,
    /// The system wants less movement.
    pub calm: Cell<bool>,
    /// The last key that sounds.
    pressed: Option<(Key, Instant)>,
    /// Since when the screensaver is up.
    pub saver: Option<f64>,
    pub spaces: Vec<crate::screens::session::Space>,
    pub space: usize,
    /// The frame clock of the last update.
    pub clock: f64,
    /// The last drawn window size, for keys that depend on the layout.
    pub window: Cell<(f32, f32)>,
    pub shelf_offsets: Rc<RefCell<HashMap<String, f32>>>,
}

impl Deref for Bloom { type Target = Visit; fn deref(&self) -> &Visit { &self.visit } }
impl DerefMut for Bloom { fn deref_mut(&mut self) -> &mut Visit { &mut self.visit } }

/// Pages that are one or more libraries' titles.
pub fn is_library(page: Page) -> bool { matches!(page, Page::Movies | Page::Series | Page::Library(_) | Page::Combined(_)) }

impl Bloom {
    pub fn new(config: Config, live: Option<Live>) -> Self {
        let known = !config.connections().is_empty();
        let onboarding = (!config.onboarding_completed()).then(|| onboarding::Onboarding { known, ..Default::default() });
        let mut own = Self {
            visit: Visit::default(),
            live, can: Can::default(), cans: HashMap::new(), workspace: Default::default(), sources: HashMap::new(), badges: Default::default(), account: Default::default(), ignore_confirm_until: 0.0, upcoming_filters: false, upcoming_choices: HashMap::new(),
            made_keys: 0, literal: false, by_pad: false, calm: Cell::new(false),
            sidebar: Arc::new(SidebarSettings::load(config.paths())), config, settings: settings::State::default(), told_unsaved: false,
            abilities: Abilities { next_up_options: true, favorites_row: true, recommendations: true, watch_tonight: true, poster_badges: true,
                exclusive_audio: cfg!(windows), display_commands: !bloom_config::power::is_flatpak() },
            audio_devices: vec![("auto".into(), "System default".into())],
            focused: String::new(), onboarding, moved: None, gone: Vec::new(), lists: 0,
            offers: Default::default(),
            update: None, toast: None, pointer: Default::default(), held_for: 0, in_front: true, keys: Default::default(), gamepad: None, controls: Default::default(), pressed: None, saver: None, spaces: Vec::new(), space: 0, clock: 0.0,
            window: Cell::new((1280.0, 800.0)), shelf_offsets: Rc::default(),
        };
        if own.live.is_none() { demo::dress(&mut own); }
        own
    }

    pub fn can_with(&self, title: &crate::library::Title) -> Can { self.can_on(title.id.connection()) }

    pub fn can_on(&self, connection: &str) -> Can { self.cans.get(connection).copied().unwrap_or(self.can) }

    pub fn is_desktop(&self) -> bool { self.config.layout_mode() == LayoutMode::Desktop }

    pub fn ui(&self, window: (f32, f32)) -> Ui {
        let (theme, flavor, scheme) = theme::chosen(&self.config);
        let scale = self.config.manual_dpi_scale() as f32;
        Ui { c: theme::colors(&theme, &flavor, &scheme), m: Metrics::new(self.config.layout_mode(), window, scale), animate: self.config.ui_animations_enabled() && !self.sidebar.get().reduce_motion, resting: self.moved.is_none() }
    }

    /// A number no list of titles had before.
    pub fn next_list(&mut self) -> u32 { self.lists += 1; self.lists }

    pub fn toast(&mut self, message: &str, tx: &mut Tx) { self.toast_for(message, 4.0, tx); }

    pub fn toast_for(&mut self, message: &str, seconds: f64, tx: &mut Tx) {
        let until = tx.clock() + seconds;
        self.toast = Some((message.to_owned(), until));
        tx.wake_at(until);
    }

    /// Runs with every update. True when something changed.
    pub fn poll(&mut self, clock: f64, tx: &mut Tx) -> bool {
        if let Some(pad) = &self.gamepad { pad.set_context(self.input_context()); }
        self.clock = clock;
        let said = self.toast.take_if(|toast| clock >= toast.1).is_some();
        // A menu may offer to take it back.
        if self.menu.is_none() { self.removed.take_if(|removal| clock >= removal.until); }
        discover::poll(self);
        let gave_up = self.settings.capture.is_some() && self.settings.capture_until.is_some_and(|until| clock >= until);
        if gave_up {
            self.stop_capture();
            self.toast("No button was pressed, so nothing changed", tx);
        }
        let rested = self.moved.take_if(|moved| clock >= *moved + RESTS).is_some();
        if let Some(moved) = self.moved { tx.wake_at(moved + RESTS); }
        // Each has to run, whatever the others changed.
        live::poll(self, tx) | live::updates::poll(self, tx) | self.reach(tx) | home::poll(self, clock, tx) |
        saver::poll(self, clock, tx) | player::poll(self, clock, tx) | after::poll(self, clock, tx) | title::poll(self, clock, tx) | self.keep_focus(tx) | said | gave_up | rested
    }

    /// A card far down a grid exists only after the scroller got there.
    fn reach(&mut self, tx: &mut Tx) -> bool {
        let Some((key, tries)) = self.wanted.take() else { return false };
        if tries == 0 || tx.focused().is_some_and(|path| path.rsplit('/').next() == Some(&key)) { return false; }
        tx.focus(key.clone(), true);
        self.focused.clone_from(&key);
        self.wanted = Some((key, tries - 1));
        tx.wake_at(self.clock);
        true
    }

    /// A control that went away takes focus with it. On a TV something must always have it.
    fn keep_focus(&mut self, tx: &mut Tx) -> bool {
        if self.is_desktop() || !self.focused.is_empty() || tx.focused().is_some() { return false; }
        if self.memory.current(&self.rows()).is_some() { self.enter_content(tx); } else { self.enter_page(tx); }
        true
    }

    pub fn open_dialog(&mut self, dialog: Dialog, tx: &mut Tx) {
        let first = dialog.first(self);
        (self.dialog, self.keys) = (Some(dialog), Default::default());
        self.shelf_offsets.borrow_mut().remove("dialog-note");
        self.focus(first, tx);
    }

    pub fn close_dialog(&mut self, tx: &mut Tx) {
        self.edits.remove("dialog-field");
        let Some(dialog) = self.dialog.take() else { return };
        // What opened it may be gone, such as a deleted profile's own row.
        if self.rows().iter().any(|row| row.keys.contains(&dialog.opener)) { self.focus(dialog.opener, tx); } else { self.enter_page(tx); }
    }

    pub fn open(&mut self, page: Page, tx: &mut Tx) {
        // A key made its sound already; a click is silent until it leads somewhere.
        if self.pressed.as_ref().is_none_or(|(_, at)| at.elapsed() > Duration::from_millis(300)) { live::engine::sound(self); }
        if page != self.page {
            use std::mem::{replace, take};
            // Every page opens fresh: a library in its own order, a series at the season to continue.
            if self.page == Page::Home { self.home_left = self.clock; }
            // While a page is on its way its toolbar has focus for want of better, which is nothing to come back to.
            let (arriving, focused) = (take(&mut self.arriving), take(&mut self.focused));
            let focused = if arriving { String::new() } else { focused };
            let own = &mut self.visit;
            own.back.push(Left { page: replace(&mut own.page, page), focused, grid: take(&mut own.grid), season: own.season.take(), browse: take(&mut own.browse), expanded: take(&mut own.expanded), order: take(&mut own.titles.order) });
            self.load(page, tx);
            title::opened(self);
        }
        self.enter_page(tx);
    }

    /// Goes to a page of the bar. Only Home stays behind it, so Back leads there however many
    /// others were visited in between.
    pub fn visit_section(&mut self, page: Page, tx: &mut Tx) {
        self.open(page, tx);
        let keep = self.page != Page::Home && self.back.first().is_some_and(|left| left.page == Page::Home);
        self.back.truncate(usize::from(keep));
    }

    /// The last page left, as it was; says what had focus there.
    pub fn restore(&mut self) -> Option<String> {
        let left = self.back.pop()?;
        // The page that was on its way is left, so its answer must not move the focus of this one.
        self.arriving = false;
        (self.page, self.grid, self.season, self.browse, self.expanded, self.titles.order) = (left.page, left.grid, left.season, left.browse, left.expanded, left.order);
        Some(left.focused)
    }

    /// Asks for what a page shows.
    pub fn load(&mut self, page: Page, _: &mut Tx) {
        self.reading.remove(&page);
        self.stale.remove(&page);
        live::pages::load(self, page);
    }

    /// Reads the page once more. The button for it goes away, so the focus waits for the answer as it
    /// does on a page that was just opened.
    pub fn try_again(&mut self, tx: &mut Tx) {
        self.load(self.page, tx);
        self.enter_page(tx);
    }

    /// A title's page, or the request dialog for one the library lacks.
    pub fn open_title(&mut self, title: Id<Title>, tx: &mut Tx) {
        if let Some(offer) = &self.library.titles[title].offer {
            if offer.owned.is_empty() { return request::open(self, title, tx); }
            // It is in the library by now.
            let known = &self.library.titles[title];
            let own = Title { id: Id::new(&self.workspace.active_connection_id, &offer.owned), offer: None, ..known.clone() };
            let title = self.library.meet(own);
            return self.open(Page::Title(title), tx);
        }
        // An episode or season opens as itself, unless its card stands for several.
        if home::is_one_of_many(self, title) { return self.open_series(title, tx); }
        let Some((series, season, episode)) = self.library.titles[title].is_part().then(|| live::pages::part(self, title)).flatten() else { return self.open_series(title, tx) };
        match episode {
            Some(episode) => self.open(Page::Episode(series, season, episode), tx),
            None => { self.open(Page::Title(series), tx); self.season = Some(season); }
        }
    }

    /// A title's page, also for a card of one of its episodes.
    pub fn open_series(&mut self, title: Id<Title>, tx: &mut Tx) {
        let title = self.library.series_of(title);
        self.open(Page::Title(title), tx);
    }

    pub fn open_menu(&mut self, menu: Menu, tx: &mut Tx) {
        // It would have nothing to focus.
        if menu.items.is_empty() { return; }
        let first = menu.first();
        self.menu = Some(menu);
        self.menu_trail.clear();
        self.focus(first, tx);
    }

    /// Does what line `at` of the menu says. When that opens another menu, Back leads here again.
    pub fn choose(&mut self, at: usize, action: &crate::ui::menu::Action, tx: &mut Tx) {
        let mut trail = std::mem::take(&mut self.menu_trail);
        let Some(menu) = self.menu.take() else { return };
        self.focus(menu.opener.clone(), tx);
        action(self, tx);
        if self.menu.is_some() {
            trail.push((menu, crate::ui::menu::key(at)));
            self.menu_trail = trail;
        }
    }

    /// Back to the menu this one was opened from, or out of it.
    fn menu_back(&mut self, tx: &mut Tx) {
        match self.menu_trail.pop() {
            Some((menu, line)) => { self.menu = Some(menu); self.focus(line, tx); }
            None => self.close_menu(tx),
        }
    }

    pub fn close_menu(&mut self, tx: &mut Tx) {
        self.menu_trail.clear();
        if let Some(menu) = self.menu.take() { self.focus(menu.opener, tx); }
    }

    /// The page's rows, top to bottom, as arrows see them.
    pub fn rows(&self) -> Vec<Row> {
        if let Some(dialog) = &self.dialog { return dialog.rows(self); }
        if let Some(menu) = &self.menu { return menu.rows(); }
        if self.request.is_some() { return request::rows(self); }
        if self.grid.panel.is_some() { return grid::panel_rows(self); }
        if let Some(setup) = &self.onboarding { return setup.rows(self); }
        // Search has its keyboard beside the message.
        if self.page != Page::Search && matches!(self.reading.get(&self.page), Some(Reading::Failed(_))) { return vec![Row::new("page-retry-row", ["page-retry".to_owned()])]; }
        let u = self.ui(self.window.get());
        match self.page {
            Page::Home => home::page(self, &u).map(|page| page.rows()).unwrap_or_default(),
            Page::Title(at) => title::page(self, &u, at).map(|page| page.rows()).unwrap_or_default(),
            Page::Episode(title, season, episode) => title::episodes::page(self, &u, Target { title, episode: Some((season, episode)) }).map(|page| page.rows()).unwrap_or_default(),
            Page::Collection(at) => collection::rows(self, &u, at),
            Page::Movies | Page::Series | Page::Library(_) | Page::Combined(_) => grid::rows(self, &u, self.page),
            Page::Settings => settings::form(self).rows(),
            Page::Player => player::rows(self),
            Page::After => after::page(self, &u).map(|page| page.rows()).unwrap_or_default(),
            Page::History => account::history_rows(self, &u),
            Page::Devices => account::device_rows(self),
            Page::Taste => account::taste_rows(self, &u),
            Page::Search => search::rows(self),
            Page::Upcoming => upcoming::rows(self),
            Page::Discover => discover::rows(self, &u),
            Page::Browse(shelf, brand) => discover::browse_rows(self, &u, shelf, brand),
            Page::Person(at) => person::rows(self, at),
        }
    }

    pub fn focus(&mut self, key: String, tx: &mut Tx) {
        let far = if !self.on_page() { None } else if is_library(self.page) { grid::path(self, &key) } else { title::episodes::at_key(self, &key).map(|_| key.clone()) };
        self.wanted = far.is_some().then(|| (key.clone(), 4));
        if far.is_some() { tx.wake_at(self.clock); }
        tx.scroll_into_view(far.unwrap_or_else(|| key.clone()));
        tx.focus(key.clone(), true);
        if self.focused != key { self.moved = Some(self.clock); tx.wake_at(self.clock + RESTS); }
        self.focused = key;
    }

    /// The settings rows on screen: the page's own, or the player's.
    fn form(&self) -> crate::ui::form::Form<'_> { if self.grid.panel.is_some() { grid::form(self) } else if self.page == Page::Player { player::form(self) } else { settings::form(self) } }

    pub fn play(&mut self, title: Id<Title>, tx: &mut Tx) {
        let what = Target::of(&self.library, title);
        crate::screens::actions::play(self, what, crate::screens::actions::From::Resume, tx);
    }

    /// Nothing is open on top of the page.
    pub fn on_page(&self) -> bool { !self.is_covered() && self.onboarding.is_none() }

    /// Something above the page holds focus.
    fn is_covered(&self) -> bool { self.menu.is_some() || self.request.is_some() || self.dialog.is_some() || self.grid.panel.is_some() }

    pub fn enter_page(&mut self, tx: &mut Tx) {
        // Settings opens on its list of sections.
        if self.page == Page::Settings && self.on_page() { return self.focus(settings::rail_key(self.settings.section), tx); }
        if self.page == Page::After && self.on_page() { return self.focus(after::first(self), tx); }
        if self.page == Page::Search && self.on_page() && self.memory.current(&self.rows()).is_none() { return self.focus(search::first(self.is_desktop()), tx); }
        self.enter_content(tx);
    }

    pub fn enter_content(&mut self, tx: &mut Tx) {
        let rows = self.rows();
        // A library opens on its titles, not its toolbar. The bar keeps focus when a page has nothing
        // to focus yet.
        let skip = usize::from((is_library(self.page) || matches!(self.page, Page::Upcoming | Page::Browse(..) | Page::Devices | Page::Taste)) && self.on_page());
        // Above a title's buttons and a collection's titles are things to read and to sort.
        let skip = if self.on_page() && matches!(self.page, Page::Title(_) | Page::Episode(..) | Page::Collection(_) | Page::Person(_)) { title::entry(&rows) } else { skip };
        let found = rows.iter().skip(skip).chain(rows.iter().take(skip)).find_map(|row| self.memory.enter(row));
        let arriving = found.is_none() || matches!(self.reading.get(&self.page), Some(Reading::Busy));
        self.focus(found.unwrap_or_else(|| self.nav_key()), tx);
        self.arriving = arriving;
    }

    /// There is something on the page to focus.
    pub fn has_content(&self) -> bool { self.rows().iter().any(|row| !row.keys.is_empty()) }

    /// The destination that is marked in the bar: a title belongs to where it was opened from.
    pub fn section(&self) -> Page {
        std::iter::once(self.page).chain(self.back.iter().rev().map(|from| from.page)).find(|page| !matches!(page, Page::Title(_) | Page::Episode(..) | Page::Collection(_) | Page::Person(_) | Page::Browse(..) | Page::History | Page::Devices | Page::Taste)).unwrap_or_default()
    }

    /// The bar or sidebar entry of the current section.
    pub fn nav_key(&self) -> String {
        let (Page::Library(id) | Page::Combined(id)) = self.section() else { return chrome::nav_key(self.section()) };
        let Some(view) = self.library.view(id) else { return chrome::nav_key(Page::Home) };
        if self.is_desktop() && matches!(self.section(), Page::Library(_)) { return chrome::library_key(view); }
        // The TV's bar has no single libraries, only their kind.
        chrome::nav_key(if view.kind == Kind::Movie { Page::Movies } else { Page::Series })
    }

    pub fn on_focus(&mut self, key: &str, on: bool) {
        if on {
            self.focused = key.to_owned();
            let rows = self.rows();
            self.memory.focused(&rows, key);
        } else if self.focused == key {
            self.focused.clear();
        }
    }

    pub fn arrow(&mut self, dir: Dir, tx: &mut Tx) -> bool {
        self.arriving = false;
        let focused = tx.focused().map_or_else(|| self.focused.clone(), |path| path.rsplit('/').next().unwrap_or(path).to_owned());
        let desktop = self.is_desktop();
        let bar = Row::new("nav", chrome::bar_keys(self));
        if let Some(id) = self.adjusting.clone() {
            if id == focused && matches!(dir, Dir::Left | Dir::Right) {
                self.held_for = if live::controls::held() { self.held_for + 1 } else { 0 };
                let steps = if id == crate::ui::form::DELAY { match self.held_for { 0..10 => 1, 10..30 => 10, 30..60 => 50, _ => 250 } } else { 1 };
                if let Some((set, value)) = self.form().nudge(&id, dir == Dir::Right, steps) { set(self, value, tx); }
                return true;
            }
            self.adjusting = None;
        }
        if !matches!(self.page, Page::Player | Page::After) && self.on_page() && bar.keys.contains(&focused) {
            // The top bar runs left to right; the sidebar top to bottom.
            let along = match (desktop, dir) {
                (false, Dir::Left) | (true, Dir::Up) => Dir::Left,
                (false, Dir::Right) | (true, Dir::Down) => Dir::Right,
                (false, Dir::Down) | (true, Dir::Right) => { self.enter_page(tx); return true; }
                _ => return true,
            };
            if let Move::To(key) = self.memory.step(&[bar], &focused, along) { self.focus(key, tx); }
            return true;
        }
        if self.on_page() && self.page == Page::Settings && settings::from_rail(&focused).is_some() { return self.settings_arrow(&focused, dir, tx); }
        if self.on_page() && matches!(keys::Key::read(&focused), keys::Key::Letter(_)) { return self.rail_arrow(&focused, dir, tx); }
        if self.on_page() && self.page == Page::Search && !desktop && self.memory.knows(&self.rows(), &focused) {
            let to = search::arrow(self, &focused, dir).unwrap_or_else(|| self.nav_key());
            self.focus(to, tx);
            return true;
        }
        // A long text on a couch: there is nothing but Close to go to, so Up and Down read on.
        if self.dialog.as_ref().is_some_and(Dialog::is_note) && matches!(dir, Dir::Up | Dir::Down) {
            let at = self.shelf_offsets.borrow().get("dialog-note").copied().unwrap_or(0.0);
            let step = self.window.get().1 * 0.3;
            tx.scroll_to("dialog-note", 0.0, (at + if dir == Dir::Down { step } else { -step }).max(0.0));
            return true;
        }
        let rows = self.rows();
        self.memory.focused(&rows, &focused);
        match self.memory.step(&rows, &focused, dir) {
            Move::To(key) => self.focus(key, tx),
            // On past the buttons is another featured title.
            Move::Edge if self.page == Page::Home && self.on_page() && focused.starts_with("hero-") && (dir == Dir::Right || dir == Dir::Left && !desktop) => { home::turn(self, if dir == Dir::Right { 1 } else { -1 }); self.ignore_confirm_until = 0.0; }
            Move::Edge if self.is_covered() || matches!(self.page, Page::Player | Page::After) => {}
            Move::Edge if self.page == Page::Settings && dir == Dir::Left => self.enter_page(tx),
            Move::Edge => {
                if dir == Dir::Right && let Some(key) = grid::letter_key(self, &focused) && grid::rail(self).contains(&key) {
                    self.focus(key, tx);
                    return true;
                }
                let to_nav = if desktop { Dir::Left } else { Dir::Up };
                if self.onboarding.is_none() && dir == to_nav { self.focus(self.nav_key(), tx); }
            }
            Move::Unknown => self.enter_page(tx),
        }
        true
    }

    /// The settings sections: a column beside the rows it switches between.
    fn settings_arrow(&mut self, focused: &str, dir: Dir, tx: &mut Tx) -> bool {
        let along = match dir {
            Dir::Right => { self.enter_content(tx); return true; }
            Dir::Left if self.is_desktop() => { self.focus(self.nav_key(), tx); return true; }
            Dir::Left => return true,
            Dir::Up => Dir::Left,
            Dir::Down => Dir::Right,
        };
        match self.memory.step(&[Row::new("settings-rail", settings::rail())], focused, along) {
            Move::To(key) => self.focus(key, tx),
            _ if dir == Dir::Up && !self.is_desktop() => self.focus(self.nav_key(), tx),
            _ => {}
        }
        true
    }

    fn rail_arrow(&mut self, focused: &str, dir: Dir, tx: &mut Tx) -> bool {
        match dir {
            Dir::Left => self.enter_page(tx),
            Dir::Right => {}
            Dir::Up | Dir::Down => {
                let rail = Row::new("rail", grid::rail(self));
                let along = if dir == Dir::Up { Dir::Left } else { Dir::Right };
                if let Move::To(key) = self.memory.step(&[rail], focused, along) { self.focus(key, tx); }
            }
        }
        true
    }

    /// The Menu key, or Start on a pad: the focused card's actions.
    fn card_menu(&mut self, tx: &mut Tx) -> bool {
        if !self.on_page() { return false; }
        if self.page == Page::History { return match account::history_menu(self, &self.focused, crate::ui::menu::At::Below(self.focused.clone())) { Some(menu) => { self.open_menu(menu, tx); true } None => false }; }
        if let Some(menu) = libraries::focused_menu(self) { self.open_menu(menu, tx); return true; }
        if let Some(menu) = title::focused_menu(self) { self.open_menu(menu, tx); return true; }
        let Some(item) = crate::screens::title_of(self, &self.focused) else {
            // On a TV this is the way to a message's button.
            if self.page != Page::Home || self.removed.is_none() { return false; }
            let opener = self.focused.clone();
            self.open_menu(Menu { title: "Home".into(), at: crate::ui::menu::At::Below(opener.clone()), items: vec![home::undo_item()], opener }, tx);
            return true;
        };
        // What the library lacks can only be asked for.
        if self.library.titles[item].offer.is_some() { self.open_title(item, tx); return true; }
        let opener = self.focused.clone();
        let menu = crate::screens::title_menu(self, item, crate::ui::menu::At::Below(opener.clone()), &opener);
        self.open_menu(menu, tx);
        true
    }

    /// Waits for the key or button that `action` gets.
    fn stop_capture(&mut self) {
        if let Some(pad) = &self.gamepad { pad.cancel_capture(); }
        self.settings.capture = None;
    }

    pub fn capture(&mut self, action: Action, tx: &mut Tx) {
        self.settings.capture = Some(action);
        // Every button of a controller may be bound, so there is none to give up with.
        self.settings.capture_until = self.settings.controller.then_some(self.clock + CAPTURE_WAIT);
        if let Some(until) = self.settings.capture_until { tx.wake_at(until); }
        if self.settings.controller && let Some(pad) = &self.gamepad { pad.begin_capture(action); }
        // Without a controller there is nothing to wait for; Back also gives up.
        if self.settings.controller && self.gamepad.as_ref().is_none_or(|pad| !pad.is_available()) {
            self.settings.capture = None;
            self.toast("Connect a controller first", tx);
        }
    }

    /// What a controller's buttons mean right now.
    pub fn input_context(&self) -> InputContext { InputContext::current(self.page == Page::Player, self.is_covered()) }

    fn bind(&mut self, action: Action, binding: Binding, tx: &mut Tx) {
        self.settings.capture = None;
        let bindings = InputBindings::new(self.config.clone());
        // One key does one thing, so it leaves whatever had it.
        let taken = bindings.conflicts(action, binding);
        for other in &taken {
            let rest: Vec<Binding> = bindings.for_action(binding.device(), *other).into_iter().filter(|known| *known != binding).collect();
            bindings.set(binding.device(), *other, &rest);
        }
        bindings.set(binding.device(), action, &[binding]);
        if let Some(other) = taken.first() { self.toast(&format!("Moved from {}", other.label()), tx); }
        self.focus(settings::binding_key(action), tx);
    }

    /// Moving, selecting and going back sound once, however long the key is held.
    fn key_sound(&mut self, ev: &KeyEvent) {
        if !matches!(ev.key, Key::Up | Key::Down | Key::Left | Key::Right | Key::Enter | Key::Escape) { return; }
        let now = Instant::now();
        let held = self.pressed.replace((ev.key.clone(), now)).is_some_and(|(key, at)| key == ev.key && now - at < Duration::from_millis(60));
        if !held { live::engine::sound(self); }
    }

    /// A controller drives the same handling as the keyboard.
    pub fn pad(&mut self, event: GamepadEvent, tx: &mut Tx) {
        if matches!(event, GamepadEvent::Triggered { .. }) { live::engine::note_input(self); if saver::dismiss(self, tx) { return; } self.by_pad = true; }
        match event {
            GamepadEvent::Triggered { action, repeat } => {
                live::controls::hold(repeat);
                if self.settings.capture.is_some() && action == Action::NavBack { self.settings.capture = None; return; }
                if self.page == Page::Player && self.menu.is_none() && self.dialog.is_none() && action.context() == InputContext::Playback {
                    if !self.in_front && self.player.as_ref().is_some_and(|player| player.playing.own_window) && !player::works_unseen(action) { return; }
                    // On a control, Confirm belongs to the control.
                    if action == Action::Select { self.send_key(Key::Enter, tx); } else { player::act(self, action, tx); }
                    return;
                }
                if let Some(key) = action.navigation_key().and_then(crate::input::to_window) {
                    if repeat { self.pressed = Some((key.clone(), Instant::now())); }
                    self.send_key(key, tx);
                }
            }
            GamepadEvent::Captured { action, button } => self.bind(action, Binding::Button(button), tx),
            GamepadEvent::AvailableChanged(_) => {}
        }
    }

    /// A key as if it had been pressed, whatever it was given to.
    pub fn send_key(&mut self, key: Key, tx: &mut Tx) {
        self.made_keys = self.made_keys.saturating_add(1);
        tx.send_key(KeyEvent { key, mods: rune::Mods::default() });
    }

    /// Sees every key before the element with the focus does. True when that must not have it.
    fn preview_key(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        self.key_sound(ev);
        self.literal = self.made_keys > 0;
        self.made_keys = self.made_keys.saturating_sub(1);
        if !self.literal { self.by_pad = false; }
        let confirms = ev.key == Key::Enter || ev.key == Key::Text(" ".into());
        // Holding Confirm presses once.
        if live::controls::held() && !tx.text_focused() && confirms { return true; }
        // A control that has focus must not see the key that ends the screensaver.
        if self.saver.is_some() { return self.key(ev, tx); }
        if tx.text_focused() { return matches!(ev.key, Key::Up | Key::Down | Key::Escape | Key::Function(_) | Key::Command('q' | 'f' | 'k' | ',')) && self.key(ev, tx); }
        // Return may have been given to something else than pressing what has the focus.
        let elsewhere = confirms && !self.literal && (self.page != Page::Player || self.is_covered())
            && (self.settings.capture.is_some() || crate::input::meant(&self.config, ev).is_some_and(|meant| meant.key != Key::Enter));
        elsewhere && self.key(ev, tx)
    }

    /// See [`crate::input::hears_volume_keys`].
    pub fn volume_key(&mut self, press: KeyPress, repeat: bool, tx: &mut Tx) -> bool {
        live::engine::note_input(self);
        if saver::dismiss(self, tx) { return true; }
        if let Some(action) = self.settings.capture {
            if self.settings.controller { self.stop_capture(); } else { self.bind(action, Binding::Key(press), tx); }
            return true;
        }
        player::shortcut(self, press, repeat, tx).unwrap_or(false)
    }

    pub fn key(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        // Without a focus nobody looked at the key yet.
        let literal = std::mem::take(&mut self.literal) || std::mem::take(&mut self.made_keys) > 0;
        // Someone is here, so what Home features stays a while longer.
        self.turn = None;
        if matches!(ev.key, Key::Up | Key::Down | Key::Left | Key::Right) { self.pointer.1 = true; }
        live::engine::note_input(self);
        if saver::dismiss(self, tx) { return true; }
        if ev.key == Key::Enter && tx.clock() < self.ignore_confirm_until { return true; }
        if let Some(action) = self.settings.capture {
            if ev.key == Key::Escape || self.settings.controller {
                self.stop_capture();
            } else if let Some(press) = crate::input::from_window(ev) { self.bind(action, Binding::Key(press), tx); }
            return true;
        }
        if ev.key == Key::Function(11) || (ev.key == Key::Enter && ev.mods.alt) { live::controls::toggle_full_screen(self, tx); return true; }
        if let Some(done) = player::key(self, ev, tx) { return done; }
        // Keys someone gave to moving, selecting or going back. Where they type, a letter stays one.
        let types = tx.text_focused() || matches!(ev.key, Key::Text(_)) && (self.dialog.as_ref().is_some_and(Dialog::is_prompt) || self.page == Page::Search && self.on_page());
        if !types && !literal && let Some(meant) = crate::input::meant(&self.config, ev) {
            // Confirm belongs to whatever has the focus.
            if meant.key == Key::Enter { self.send_key(Key::Enter, tx); return true; }
            return self.browse(&meant, tx);
        }
        self.browse(ev, tx)
    }

    fn browse(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        if tx.text_focused() && matches!(ev.key, Key::Left | Key::Right | Key::Backspace) { return false; }
        if ev.key == Key::ContextMenu || (ev.key == Key::Function(10) && ev.mods.shift) { return self.card_menu(tx); }
        // A real keyboard types into the field that a TV's keyboard fills, and Enter then submits it.
        if !tx.text_focused() && !ev.mods.alt && self.dialog.as_ref().is_some_and(Dialog::is_prompt) && let Key::Text(text) = &ev.key {
            crate::ui::keyboard::type_text(self, text);
            self.focus("dialog-field".into(), tx);
            return true;
        }
        if self.page == Page::Search && self.on_page() && !tx.text_focused() && !ev.mods.alt && let Key::Text(text) = &ev.key { search::type_text(self, text); return true; }
        match ev.key {
            Key::Up => self.arrow(Dir::Up, tx),
            Key::Down => self.arrow(Dir::Down, tx),
            Key::Left if ev.mods.alt => self.go_back(tx),
            Key::Left => self.arrow(Dir::Left, tx),
            Key::Right => self.arrow(Dir::Right, tx),
            Key::Escape | Key::Backspace => self.go_back(tx),
            // On a desk they scroll. On a couch the focus is what moves, so that it stays in sight.
            Key::PageUp | Key::PageDown | Key::Home | Key::End if !self.is_desktop() && !tx.text_focused() => self.leap(&ev.key, tx),
            // Between the page and the bar, from wherever the focus is.
            Key::Text(ref text) if text == "m" && self.onboarding.is_none() && self.on_page() && self.page != Page::After && !tx.text_focused() => {
                if chrome::bar_keys(self).contains(&self.focused) { self.enter_page(tx); } else { self.focus(self.nav_key(), tx); }
                true
            }
            Key::Command('q') => { tx.quit(); true }
            Key::Command('f' | 'k') if self.onboarding.is_none() => { self.visit_section(Page::Search, tx); true }
            Key::Command(',') if self.onboarding.is_none() => { self.visit_section(Page::Settings, tx); true }
            _ => false,
        }
    }

    /// A screenful on in a grid; a shelf elsewhere.
    fn leap(&mut self, key: &Key, tx: &mut Tx) -> bool {
        let down = matches!(key, Key::PageDown | Key::End);
        let on = self.on_page().then(|| keys::Key::read(&self.focused));
        let grid = match on { Some(keys::Key::Grid(at)) => Some((at, self.grid.found.items.len())), Some(keys::Key::GridCollection(at)) => Some((at, self.grid.collections.len())), _ => None };
        let to = grid.and_then(|(at, count)| {
            let (last, columns) = (count.checked_sub(1)?, self.ui(self.window.get()).m.grid_columns);
            let to = match key { Key::Home => 0, Key::End => last, Key::PageDown => (at + 2 * columns).min(last), _ if at < 2 * columns => at % columns, _ => at - 2 * columns };
            Some(if matches!(on, Some(keys::Key::Grid(_))) { keys::Key::Grid(to) } else { keys::Key::GridCollection(to) }.to_string())
        });
        match to {
            Some(to) => { self.focus(to, tx); true }
            None => matches!(key, Key::Home | Key::End) || self.arrow(if down { Dir::Down } else { Dir::Up }, tx),
        }
    }

    /// The focus is beside the page, in a TV's bar or a list's letters, and the page can have it.
    fn is_beside_page(&self) -> bool {
        if !self.on_page() || matches!(self.page, Page::Player | Page::After) || self.arriving || !self.has_content() { return false; }
        matches!(keys::Key::read(&self.focused), keys::Key::Letter(_)) || !self.is_desktop() && chrome::bar_keys(self).contains(&self.focused)
    }

    pub fn go_back(&mut self, tx: &mut Tx) -> bool {
        if self.adjusting.take().is_some() { return true; }
        if self.is_beside_page() { self.enter_page(tx); return true; }
        if self.dialog.is_some() { self.close_dialog(tx); return true; }
        if self.menu.is_some() { self.menu_back(tx); return true; }
        if self.request.is_some() { request::close(self, tx); return true; }
        if self.grid.panel.is_some() { grid::close_panel(self, tx); return true; }
        if self.page == Page::Settings && self.on_page() && self.settings.section == settings::Section::Spaces && crate::screens::spaces::back(self, tx) { return true; }
        // Out of a setting to the list of sections first.
        if self.page == Page::Settings && self.on_page() && self.rows().iter().any(|row| row.keys.contains(&self.focused)) { self.enter_page(tx); return true; }
        if self.onboarding.is_some() { onboarding::back(self, tx); return true; }
        after::left_behind(self);
        let Some(focused) = self.restore() else {
            if self.page != Page::Home || self.is_desktop() { return false; }
            crate::screens::session::power_menu(self, tx);
            return true;
        };
        if self.page == Page::Home && self.clock - self.home_left > HOME_LASTS { self.stale.insert(Page::Home); }
        // A library that was left before it was there may have lost its answer to another visit.
        if self.stale.contains(&self.page) || is_library(self.page) && self.grid.answer == 0 { self.load(self.page, tx); }
        // Back to the card that was opened, if it is still there.
        let rows = self.rows();
        if self.memory.knows(&rows, &focused) {
            // A TV builds only the shelves around the current one, so that has to be known first.
            self.memory.focused(&rows, &focused);
            self.focus(focused, tx);
        } else { self.enter_page(tx); }
        true
    }
}

pub fn view(s: &Bloom, cx: &mut Cx<Bloom>) -> El {
    live::pictures::begin_frame();
    s.window.set(cx.window_size());
    let u = s.ui(cx.window_size());
    cx.foreground(u.c.text);
    s.calm.set(cx.system_reduced_motion());
    cx.reduced_motion(!u.animate || s.calm.get());
    // A text field keeps every key it is given, but arrows, Back and the app's shortcuts have to leave it.
    let controls = cx.window_key() == Some(live::controls::KEY);
    // Everything is in the other window for now.
    if !controls && s.controls.is_open() { return el().w_full().h_full().fill(theme::BLACK); }
    // The screensaver covers everything. What is under it keeps its place and focus, but is not drawn.
    let covered = s.saver.is_some();
    let under = move |e: El| if covered { e.layer_opacity(0.0) } else { e };
    let ground = if covered { theme::BLACK } else if controls { u.c.base.alpha(0.0) } else { u.c.base };
    let root = row().key("root").w_full().h_full().fill(ground).on_key_preview(Bloom::preview_key)
    // The screensaver ends by its own press. A press or a turn of the wheel is a sign of life as well.
    .on_any_press(|s: &mut Bloom, _, _, _: &mut Tx| { live::engine::note_input(s); })
    .on_wheel(|s: &mut Bloom, _, tx: &mut Tx| { live::engine::note_input(s); saver::dismiss(s, tx) })
    .on_pointer_move_local(|s: &mut Bloom, at: rune::PointerEvent, tx: &mut Tx| {
        // Keep the hidden cursor's anchor fixed until the pointer-off layer sees a real move.
        if !s.pointer.1 {
            s.pointer.0 = (at.x, at.y);
            live::engine::note_pointer(s, at.x, at.y);
        }
        // Recording activity changes no pixels. Hover and drag handlers decide when to redraw.
        tx.live_only();
    });
    if let Some(setup) = &s.onboarding { return overlays(s, &u, root.child(under(onboarding::view(s, setup, &u)))); }
    if s.page == Page::After { 
        // The whole window, without the sidebar.
        let wide = Ui { m: Metrics { sidebar_w: 0.0, ..u.m }, ..u };
        return overlays(s, &wide, root.child(under(after::view(s, &wide))));
    }
    if s.page == Page::Player { return overlays(s, &u, root.child(under(player::view(s, &u)))); }
    let page = match s.page {
        Page::Home => home::view(s, &u),
        Page::Title(at) => title::view(s, &u, at),
        Page::Episode(title, season, episode) => title::episodes::view(s, &u, Target { title, episode: Some((season, episode)) }),
        Page::Collection(at) => collection::view(s, &u, at),
        Page::Movies | Page::Series | Page::Library(_) | Page::Combined(_) => grid::view(s, &u, s.page),
        Page::Settings => settings::view(s, &u),
        Page::History => account::history_view(s, &u),
        Page::Devices => account::device_view(s, &u),
        Page::Taste => account::taste_view(s, &u),
        Page::Search => search::view(s, &u),
        Page::Upcoming => upcoming::view(s, &u),
        Page::Discover => discover::view(s, &u),
        Page::Browse(shelf, brand) => discover::browse_view(s, &u, shelf, brand),
        Page::Person(at) => person::view(s, &u, at),
        Page::Player | Page::After => el(),
    };
    let page = el().key("page").grow(1.0).min_w(0.0).h_full().clip_soft(0.0).child(page);
    let root = if u.m.is_desktop() { root.child(under(chrome::sidebar(&u, s))).child(under(page)) }
    else { root.child(under(page.child(chrome::top_bar(&u, s, matches!(s.page, Page::Home | Page::Title(_) | Page::Episode(..) | Page::Discover))))) };
    overlays(s, &u, root)
}

/// What sits above every page, from the bottom up.
fn overlays(s: &Bloom, u: &Ui, mut root: El) -> El {
    if let Some(request) = &s.request { root = root.child(request::view(s, u, request)); }
    if let Some(panel) = s.grid.panel { root = root.child(grid::panel_view(s, u, panel)); }
    if let Some(menu) = &s.menu { root = root.child(menu.view(u)); }
    if let Some(dialog) = &s.dialog { root = root.child(dialog.view(s, u)); }
    if let Some((message, _)) = &s.toast { root = root.child(toast(u, message, s.removed.is_some() && u.m.is_desktop(), s.page == Page::Player)); }
    if let Some(since) = s.saver { root = root.child(saver::view(s, u, since)); }
    // While keys are used the pointer is in the way, and so is what it would light up.
    if s.pointer.1 {
        root = root.child(el().key("pointer-off").absolute(0.0, 0.0).w_full().h_full().hit().cursor(rune::Cursor::Hidden).on_press(|s: &mut Bloom| s.pointer.1 = false).on_pointer_move_local(|s: &mut Bloom, at: rune::PointerEvent, tx: &mut Tx| {
            let (x, y) = s.pointer.0;
            if (at.x - x).abs() + (at.y - y).abs() > 3.0 { s.pointer = ((at.x, at.y), false); live::engine::note_pointer(s, at.x, at.y); } else { tx.live_only(); }
        }));
    }
    root
}

/// Subtitles are at the bottom of a video, so there it is at the top.
fn toast(u: &Ui, message: &str, undo: bool, on_video: bool) -> El {
    let (c, m) = (&u.c, &u.m);
    let bubble = row().center().min_h(m.button_l).px(m.space_l).radius(m.radius_l).fill(c.dialog).border(1.0, c.border).shadow(m.px(8.0), m.px(32.0), c.shadow)
        .gap(m.space_l).child(u.strong(message)).children(undo.then(|| crate::ui::button::Button::new("toast-undo", "Undo").height(m.button_s).build(u, home::undo)));
    row().key("toast").role("status").label(message).pin(Some(0.0), on_video.then_some(m.page_x), Some(0.0), (!on_video).then_some(m.page_bottom)).justify_center().child(bubble)
}
