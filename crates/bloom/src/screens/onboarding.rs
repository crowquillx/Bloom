//! First-run setup: how Bloom is used, how it looks, which server, sign-in and playback defaults.
//! Every step works with a pad, a keyboard or a mouse, and Back always returns to the last one.

use crate::app::Bloom;
use crate::icons;
use crate::live::account;
use crate::metrics::LayoutMode;
use crate::nav::Row;
use crate::theme::{self, THEMES};
use crate::ui::Ui;
use crate::ui::button::Button;
use crate::ui::menu::{At, Item, Menu};
use bloom_config::Config;
use rune::{El, TextEdit, Tx, col, el, row, spacer, text_input};
use std::f32::consts::PI;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Step { #[default] Layout, Look, Server, Address, SignIn, Playback, Ready }

const STEPS: [(Step, &str); 7] = [
    (Step::Layout, "Layout"), (Step::Look, "Look"), (Step::Server, "Server"), (Step::Address, "Connect"),
    (Step::SignIn, "Sign in"), (Step::Playback, "Playback"), (Step::Ready, "Ready"),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ServerKind {
    Jellyfin,
    Silo,
    /// Bloom asks the server what it is.
    Detect,
}

pub struct Found {
    pub name: String, pub address: String, pub kind: ServerKind,
    /// The address without what everybody knows: host and port.
    pub shown: String,
    /// Bloom has an account there already.
    pub saved: bool,
}

/// Someone in a household that shares one account.
pub struct Profile { pub id: String, pub name: String, pub has_pin: bool, pub is_child: bool }

/// A code to approve on another device.
#[derive(Default)]
pub struct Code { pub text: String, pub page: String, pub quick_connect: bool, pub opened: bool, pub seconds: u64, pub ended: bool, pub signing_in: bool }

/// What signing in asks for right now.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Gate { #[default] Password, Code, Profiles, /// Of the profile with this ID.
    Pin(String) }

pub struct Onboarding {
    /// Setup was finished before; this only adds a server or account.
    pub adding: bool,
    /// Nobody is signed in, so there is nothing to go back to.
    pub required: bool,
    /// Bloom knows a server from before it had a setup.
    pub known: bool,
    pub step: Step,
    pub server: ServerKind,
    pub address: TextEdit,
    pub username: TextEdit,
    pub password: TextEdit,
    pub pin: TextEdit,
    pub found: Vec<Found>,
    /// The network is still being asked for servers.
    pub searching: bool,
    pub gate: Gate,
    pub password_allowed: bool, pub code_allowed: bool, pub quick_connect: bool,
    pub profiles: Vec<Profile>,
    /// The profile whose PIN is asked for.
    pub chosen: String,
    pub code: Code,
    /// The server is being asked.
    pub busy: bool,
    /// Why the last try did not work.
    pub problem: String,
}

impl Default for Onboarding {
    fn default() -> Self {
        let field = || TextEdit::new("");
        Self {
            adding: false, required: false, known: false, step: Step::default(), server: ServerKind::Detect, address: field(), username: field(), password: field(), pin: field(), found: Vec::new(), searching: false,
            gate: Gate::Password, password_allowed: true, code_allowed: true, quick_connect: false, profiles: Vec::new(), chosen: String::new(), code: Code::default(), busy: false, problem: String::new(),
        }
    }
}

impl Onboarding {
    /// Servers that nobody has, for trying the setup without a network.
    pub fn demo() -> Self {
        let found = |name: &str, shown: &str, kind| Found { name: name.into(), address: format!("http://{shown}"), kind, shown: shown.into(), saved: false };
        Self { found: vec![found("Living room", "192.168.1.20:8096", ServerKind::Jellyfin), found("Attic", "192.168.1.31:7000", ServerKind::Silo)], ..Self::default() }
    }
}

const SERVERS: [(ServerKind, &str, &str, &str, &str); 3] = [
    (ServerKind::Jellyfin, "server-jellyfin", icons::SERVER, "Jellyfin", "The free, self-hosted media server."),
    (ServerKind::Silo, "server-silo", icons::VIDEO_LIBRARY, "Silo", "Uses Silo's own API, with profiles, curated rows and watch history."),
    (ServerKind::Detect, "server-detect", icons::SEARCH, "I'm not sure", "Bloom checks the address and works it out."),
];

type Toggle = (&'static str, &'static str, &'static str, fn(&Config) -> bool, fn(&Config, bool));
const TOGGLES: [Toggle; 4] = [
    ("play-next", "Play the next episode automatically", "Counts down at the end of an episode.", Config::autoplay_next_episode, Config::set_autoplay_next_episode),
    ("play-intro", "Skip intros automatically", "Off shows a Skip button instead.", Config::auto_skip_intro, Config::set_auto_skip_intro),
    ("play-rate", "Match the display's refresh rate", "Switches to 24 Hz for films, for example.", Config::framerate_matching_enabled, Config::set_framerate_matching_enabled),
    ("play-hdr", "Turn on HDR for HDR videos", "Restores your display when playback ends.", Config::hdr_enabled, Config::set_hdr_enabled),
];

impl Onboarding {
    /// The steps this run goes through.
    pub fn steps(&self) -> Vec<(Step, &'static str)> {
        let wanted = |step: Step| if self.adding { (Step::Server..=Step::SignIn).contains(&step) } else { !self.known || !(Step::Server..=Step::SignIn).contains(&step) };
        STEPS.into_iter().filter(|(step, _)| wanted(*step)).collect()
    }

    fn at(&self) -> usize { self.steps().iter().position(|s| s.0 == self.step).unwrap_or(0) }

    /// False on the first step, where there is nothing to go back to.
    pub fn back(&mut self) -> bool {
        let at = self.at();
        self.problem.clear();
        self.step = self.steps()[at.saturating_sub(1)].0;
        at > 0
    }

    pub fn next(&mut self) {
        self.step = self.steps()[(self.at() + 1).min(self.steps().len() - 1)].0;
    }

    /// Why this step cannot be left yet.
    pub fn blocked(&self) -> Option<&'static str> {
        match self.step {
            Step::Address if self.address.text.trim().is_empty() => Some("Pick a server or enter its address"),
            Step::SignIn => match self.gate {
                Gate::Password if self.username.text.trim().is_empty() => Some("Enter your username"),
                Gate::Profiles => Some("Choose who is watching"),
                Gate::Pin(_) if self.pin.text.trim().is_empty() => Some("Enter the PIN"),
                Gate::Code => Some("Approve the code on another device"),
                _ => None,
            },
            _ => None,
        }
    }

    pub fn rows(&self, app: &Bloom) -> Vec<Row> {
        let one = |key: &str| Row::new(key, [key.to_owned()]);
        let mut rows = match self.step {
            Step::Layout => vec![Row::new("layouts", ["layout-tv", "layout-desk"].map(String::from))
                .start(if app.config.layout_mode() == LayoutMode::Desktop { "layout-desk" } else { "layout-tv" })],
            Step::Look => {
                let (name, flavor, scheme) = theme::chosen(&app.config);
                let theme = theme::theme(&name);
                vec![
                    Row::new("themes", THEMES.iter().map(|t| format!("theme-{}", t.name))).start(format!("theme-{}", theme.name)),
                    Row::new("flavors", theme.flavors.iter().filter(|f| !f.0.is_empty()).map(|f| format!("flavor-{}", f.0)))
                        .start(format!("flavor-{flavor}")),
                    Row::new("schemes", theme.schemes.iter().map(|s| format!("scheme-{}", s.0)))
                        .start(format!("scheme-{scheme}")),
                ]
            }
            Step::Server => vec![Row::new("servers", SERVERS.map(|s| s.1.to_owned()))
                .start(SERVERS.iter().find(|s| s.0 == self.server).map_or("", |s| s.1))],
            Step::Address => vec![Row::new("found", (0..self.found.len()).map(|i| format!("found-{i}")).chain((!self.searching).then(|| "search-again".to_owned()))), one("address")],
            Step::SignIn => match self.gate {
                Gate::Password => { let mut rows = vec![one("username"), one("password")]; if self.code_allowed { rows.push(one("code")); } rows }
                Gate::Profiles => vec![Row::new("profiles", (0..self.profiles.len()).map(|i| format!("profile-{i}")))],
                Gate::Pin(_) => vec![one("pin")],
                Gate::Code => if self.code.ended { vec![one("code-again")] } else { Vec::new() },
            },
            Step::Playback => TOGGLES.iter().map(|t| one(t.0)).collect(),
            Step::Ready => Vec::new(),
        };
        rows.push(Row::new("actions", ["setup-next"].into_iter().chain(self.can_go_back().then_some("setup-back")).chain(self.offers_saved(app).then_some("setup-saved")).map(String::from)));
        rows
    }
}

impl Onboarding {
    fn can_go_back(&self) -> bool { self.step != Step::Layout && !(self.required && self.step == Step::Server) }

    /// Signed out, but the spaces are still known and most of them can sign in by themselves.
    fn offers_saved(&self, app: &Bloom) -> bool { self.required && self.step == Step::Server && !app.spaces.is_empty() }
}

fn saved_spaces(s: &mut Bloom, tx: &mut Tx) {
    let items = s.spaces.iter().map(|space| {
        let id = space.id.clone();
        Item::new(space.name.as_str(), move |s: &mut Bloom, _: &mut Tx| account::switch(s, id.clone())).detail(space.sources.as_str()).icon(icons::GROUP)
    }).collect();
    s.open_menu(Menu { title: "Saved spaces".into(), at: At::Below("setup-saved".into()), items, opener: "setup-saved".into() }, tx);
}

fn setup(s: &mut Bloom) -> &mut Onboarding { s.onboarding.get_or_insert_default() }

fn advance(s: &mut Bloom, tx: &mut Tx) {
    if setup(s).blocked().is_some() || setup(s).busy { return; }
    let last = setup(s).steps().last().map(|step| step.0) == Some(setup(s).step);
    if s.live.is_some() {
        // The server's answer leads on.
        match (setup(s).step, setup(s).gate.clone()) {
            (Step::Address, _) => return account::check_address(s),
            (Step::SignIn, Gate::Password) => return account::sign_in(s),
            (Step::SignIn, Gate::Pin(_)) => return account::enter_pin(s),
            (Step::SignIn, _) => return,
            _ => {}
        }
    }
    if last {
        s.onboarding = None;
        s.config.set_onboarding_completed(true);
        // A desktop app opens in a window. Settings can change that.
        if s.is_desktop() { s.config.set_launch_in_fullscreen(false); }
    } else { setup(s).next(); }
    s.enter_page(tx);
}

/// Another server or account, from the spaces menu.
pub fn add_server(s: &mut Bloom, tx: &mut Tx) { add_account(s, None, tx); }

/// The new account joins `space`, or gets one of its own.
pub fn add_account(s: &mut Bloom, space: Option<String>, tx: &mut Tx) {
    let blank = if s.live.is_some() { Onboarding::default() } else { Onboarding::demo() };
    s.onboarding = Some(Onboarding { adding: true, step: Step::Server, ..blank });
    account::begin_adding(s, space);
    s.enter_page(tx);
}

/// Back, or out of a setup that was opened later. False when first-run setup is at its start.
pub fn back(s: &mut Bloom, tx: &mut Tx) {
    if account::step_back(s) { return s.enter_page(tx); }
    if let Some(setup) = &mut s.onboarding && !setup.back() && setup.adding && !setup.required {
        s.onboarding = None;
        account::stop_adding(s);
        // The menu it came from.
        return s.focus("nav-space".into(), tx);
    }
    s.enter_page(tx);
}

pub fn view(app: &Bloom, setup: &Onboarding, u: &Ui) -> El {
    let m = &u.m;
    let (title, lead) = match setup.step {
        Step::Layout => ("Where are you watching?", "Bloom has two layouts with the same features. You can switch at any time in Settings."),
        Step::Look => ("Make it yours", "Pick a theme and an accent. Everything updates as you choose."),
        Step::Server => ("What do you connect to?", "Bloom plays from your own media server. You can add more later and browse them together."),
        Step::Address if setup.found.is_empty() && setup.searching => ("Find your server", "Looking on your network. You can also type an address."),
        Step::Address if setup.found.is_empty() => ("Find your server", "Type the address you open your server with in a browser."),
        Step::Address => ("Find your server", "These answered on your network. You can also type an address."),
        Step::SignIn => match setup.gate {
            Gate::Password => ("Sign in", "Bloom keeps your sign-in in this computer's keyring, never in its settings file."),
            Gate::Code if setup.code.quick_connect => ("Use Quick Connect", "On a device that is signed in to Jellyfin, open your profile, choose Quick Connect and type this code."),
            Gate::Code => ("Sign in with a code", "Open this page on your phone or computer and type the code."),
            Gate::Profiles => ("Who's watching?", "Each profile has its own history, watchlist and recommendations."),
            Gate::Pin(_) => ("Enter the PIN", "This profile is locked."),
        },
        Step::Playback => ("How should things play?", "Sensible defaults for this screen. All of these are in Settings too."),
        Step::Ready => ("You're all set", "Bloom is ready. Press Start watching to see your library."),
    };
    let body = match setup.step {
        Step::Layout => layouts(app, u),
        Step::Look => look(app, u),
        Step::Server => servers(setup, u),
        Step::Address => address(app, setup, u),
        Step::SignIn => sign_in(app, setup, u),
        Step::Playback => playback(app, u),
        Step::Ready => ready(app, setup, u),
    };
    let blocked = setup.blocked();
    let next = match setup.step { _ if setup.busy => "One moment…", Step::Ready => "Start watching", Step::SignIn => "Sign in", _ => "Continue" };
    let mut actions = row().center_y().gap(m.control_gap)
        .child(Button::new("setup-next", next).primary().hero().enabled(blocked.is_none()).build(u, advance))
        .child(Button::new("setup-back", if setup.adding && setup.step == Step::Server { "Cancel" } else { "Back" }).ghost().hero().enabled(setup.can_go_back())
            .build(u, |s: &mut Bloom, tx: &mut Tx| { s.go_back(tx); }));
    if setup.offers_saved(app) { actions = actions.child(Button::new("setup-saved", "Open a saved space").icon(icons::GROUP).hero().build(u, saved_spaces)); }
    if !setup.problem.is_empty() { actions = actions.child(row().center_y().gap(m.space_s).child(u.icon(icons::ERROR, m.icon, u.c.error)).child(u.small(setup.problem.as_str()).color(u.c.error))); }
    else if let Some(reason) = blocked { actions = actions.child(u.small(reason).color(u.c.text_3)); }

    // A window has no sidebar during setup, so use its full width in both layouts.
    let page_x = if m.is_desktop() { m.px(56.0) } else { m.page_x };
    let content = col().w_full().h_full().min_h(0.0).px(page_x).py(page_x * 0.75).gap(m.section_gap)
        .child(progress(setup, u))
        .child(col().gap(m.space_s).child(u.display(title)).child(u.prose(lead).max_w(m.hero_copy_w * 1.4)))
        .child(col().key("setup-body").grow(1.0).min_h(0.0).w_full().child(body))
        .child(actions);
    let window = Ui { m: crate::metrics::Metrics { sidebar_w: 0.0, ..*m }, ..*u };
    let art = app.library.titles.first();
    el().key("onboarding").w_full().h_full().child(crate::ui::page::ambient(&window, art.map(|t| (t.id.as_str(), &t.backdrop)))).child(content)
}

fn progress(setup: &Onboarding, u: &Ui) -> El {
    let current = setup.step;
    let m = &u.m;
    let mut line = row().center_y().gap(m.space_m).role("progressbar").label("Setup progress");
    for (step, name) in setup.steps() {
        let (on, done) = (step == current, step < current);
        let dot = m.caption * 0.55;
        let mark = if done { u.icon(icons::CHECK, m.caption, u.c.accent) }
            else { el().size(dot, dot).radius(dot).fill(if on { u.c.accent } else { u.c.border_strong }) };
        line = line.child(row().center_y().gap(m.space_s).child(mark).child(u.caption(name).color(if on { u.c.text } else { u.c.text_3 })));
    }
    line
}

/// A large choice: focusable, and marked with the selection colours when chosen.
fn choice(u: &Ui, key: impl Into<String>, label: &str, on: bool, pick: impl Fn(&mut Bloom, &mut Tx) + 'static) -> El {
    let (c, m) = (&u.c, &u.m);
    let e = el().key(key).role("radio").label(label).checked(on).radius(m.radius_l).cursor(rune::Cursor::Pointer)
        .fill(if on { c.selected } else { c.fill }).border(if on { m.ring_w * 0.7 } else { 1.0 }, if on { c.indicator } else { c.border })
        .hover_border(if on { c.indicator } else { c.border_strong });
    u.ring(e.focusable(true), m.radius_l).press_on_return().on_press_tx(pick)
}

fn layouts(app: &Bloom, u: &Ui) -> El {
    let m = &u.m;
    let option = |key: &str, mode: LayoutMode, title: &str, text: &str, keys: &str| {
        let on = app.config.layout_mode() == mode;
        choice(u, key, title, on, move |s: &mut Bloom, _| s.config.set_layout_mode(mode)).grow(1.0).min_w(0.0)
            .child(col().w_full().px(m.space_l).py(m.space_l).gap(m.space_m)
                .child(preview(u, mode))
                .child(row().w_full().center_y().child(u.title(title)).child(spacer())
                    .child(u.icon(icons::CHECK, m.icon_nav, if on { u.c.accent } else { u.c.text.alpha(0.0) })))
                .child(u.prose(text)).child(u.caption(keys).color(u.c.text_3)))
    };
    row().w_full().max_w(choices_w(u)).items_stretch().gap(m.space_l)
        .child(option("layout-tv", LayoutMode::TenFoot, "On a TV", "Large artwork and text you can read from the couch.", "Remote, controller or arrow keys"))
        .child(option("layout-desk", LayoutMode::Desktop, "At a desk", "A denser window with a sidebar, hover previews and right-click menus.", "Mouse and keyboard"))
}

/// A tiny drawing of the layout itself, in the chosen theme.
fn preview(u: &Ui, mode: LayoutMode) -> El {
    let (c, m) = (&u.c, &u.m);
    let unit = m.space_s;
    let bar = |w: f32, h: f32, color| el().size(w * unit, h * unit).radius(unit * 0.5).fill(color);
    let art = |w: f32, h: f32, on: bool| {
        let e = el().size(w * unit, h * unit).radius(unit * 0.6).linear_gradient(PI * 0.8, [(0.0, c.accent.alpha(0.75)), (1.0, c.accent_2.alpha(0.35))]);
        if on { e.border(m.ring_w * 0.7, c.ring) } else { e }
    };
    let frame = el().w_full().h(26.0 * unit).radius(m.radius_control).clip_rounded(m.radius_control).border(1.0, c.border).gradient(c.base, c.deep);
    match mode {
        LayoutMode::TenFoot => frame.child(col().w_full().h_full().px(2.0 * unit).py(2.0 * unit).justify_between()
            .child(row().center_y().gap(unit * 1.5).child(bar(3.0, 1.4, c.accent)).children((0..4).map(|_| bar(4.0, 1.0, c.border_strong))))
            .child(col().gap(unit).child(bar(20.0, 2.6, c.text)).child(bar(28.0, 1.0, c.text_3)).child(bar(8.0, 2.4, c.primary)))
            .child(row().gap(unit * 1.3).children((0..10).map(|i| art(14.0, 7.9, i == 0))))),
        LayoutMode::Desktop => frame.child(row().w_full().h_full()
            .child(col().w(12.0 * unit).h_full().px(1.5 * unit).py(1.5 * unit).gap(unit * 1.2).fill(c.fill)
                .child(bar(4.0, 1.4, c.accent)).children((0..6).map(|i| bar(if i % 2 == 0 { 7.0 } else { 6.0 }, 0.8, c.border_strong))))
            .child(col().grow(1.0).h_full().px(1.5 * unit).py(1.5 * unit).gap(unit * 1.2)
                .children((0..2).map(|_| col().gap(unit * 0.7).child(bar(9.0, 0.8, c.text_3))
                    .child(row().gap(unit * 0.9).children((0..18).map(|_| art(5.4, 8.1, false)))))))),
    }
}

fn look(app: &Bloom, u: &Ui) -> El {
    let m = &u.m;
    let (theme, flavor, scheme) = theme::chosen(&app.config);
    let current = theme::theme(&theme);
    let group = |name: &str, items: Vec<El>| col().gap(m.space_s * 1.5).child(u.small(name)).child(row().flex_wrap().gap(m.space_m).children(items));
    let swatch = m.button_l * 0.62;
    let pill = |key: String, label: &str, on: bool, paint: El, pick: Box<dyn Fn(&mut Bloom)>| {
        choice(u, key, label, on, move |s: &mut Bloom, _| pick(s))
            .child(row().center_y().h(m.button_l).pl(m.space_s * 1.5).pr(m.space_l).gap(m.space_m).child(paint).child(u.strong(label)))
    };
    let dot = |a, b| el().size(swatch, swatch).radius(swatch / 2.0).border(1.0, u.c.border_strong).linear_gradient(PI * 0.75, [(0.0, a), (1.0, b)]);
    let themes = THEMES.iter().map(|t| {
        let c = theme::colors(t.name, "", "");
        pill(format!("theme-{}", t.name), t.name, t.name == theme, dot(c.base, c.accent), Box::new(move |s| {
            s.config.set_theme(t.name);
            s.config.set_theme_flavor(t.default_flavor);
            s.config.set_theme_color_scheme(t.default_scheme);
        }))
    }).collect();
    let mut body = col().gap(m.space_l).child(group("Theme", themes));
    if current.flavors.len() > 1 {
        body = body.child(group("Flavor", current.flavors.iter().map(|(id, label, _)| {
            let c = theme::colors(current.name, id, &scheme);
            pill(format!("flavor-{id}"), label, *id == flavor, dot(c.base, c.text_3), Box::new(move |s| s.config.set_theme_flavor(id)))
        }).collect()));
    }
    // One row of swatches, however many a theme has, so Up and Down always mean the same thing.
    let size = m.button_l;
    let accents = current.schemes.iter().map(|(id, label)| {
        let on = *id == scheme;
        let accent = theme::colors(current.name, &flavor, id).accent;
        let swatch = row().key(format!("scheme-{id}")).role("radio").label(*label).help(*label).checked(on).size(size, size).center().radius(size / 2.0)
            .fill(accent).border(1.0, u.c.border_strong).cursor(rune::Cursor::Pointer)
            .child(u.icon(icons::CHECK, m.icon_nav, if on { u.c.base } else { accent.alpha(0.0) }));
        u.ring(swatch.focusable(true), size / 2.0).press_on_return().on_press(move |s: &mut Bloom| s.config.set_theme_color_scheme(id))
    }).collect();
    let name = current.schemes.iter().find(|s| s.0 == scheme).map_or("", |s| s.1);
    body.child(group(&format!("Accent · {name}"), accents))
}

fn servers(state: &Onboarding, u: &Ui) -> El {
    let m = &u.m;
    row().w_full().max_w(choices_w(u)).items_stretch().gap(m.space_l)
        .children(SERVERS.map(|(kind, key, glyph, name, text)| {
            let on = state.server == kind;
            choice(u, key, name, on, move |s: &mut Bloom, _| setup(s).server = kind).grow(1.0).min_w(0.0)
                .child(col().w_full().px(m.space_l).py(m.space_l).gap(m.space_m)
                    .child(u.icon(glyph, m.display, if on { u.c.accent } else { u.c.text_2 })).child(u.title(name)).child(u.prose(text)))
        }))
}

/// Side-by-side choices fill a TV and stay a comfortable width on a desk.
fn choices_w(u: &Ui) -> f32 { if u.m.is_desktop() { u.m.px(1080.0) } else { u.m.window.0 - 2.0 * u.m.page_x } }

fn field_width(u: &Ui) -> f32 { u.m.px(if u.m.is_desktop() { 440.0 } else { 900.0 }) }

fn address(app: &Bloom, state: &Onboarding, u: &Ui) -> El {
    let m = &u.m;
    let found = state.found.iter().enumerate().map(|(i, server)| {
        let on = state.address.text == server.address;
        let kind = if server.kind == ServerKind::Silo { "Silo" } else { "Jellyfin" };
        let known = if server.saved { " · Signed in before" } else { "" };
        choice(u, format!("found-{i}"), &server.name, on, move |s: &mut Bloom, _| {
            let setup = setup(s);
            let Some(found) = setup.found.get(i) else { return };
            (setup.server, setup.address, setup.problem) = (found.kind, TextEdit::new(&found.address), String::new());
        }).child(row().center_y().px(m.space_m).py(m.space_m).pr(m.space_l).gap(m.space_m).child(u.icon(icons::SERVER, m.icon_nav, u.c.accent))
            .child(col().child(u.strong(server.name.as_str())).child(u.caption(format!("{kind} · {}{known}", server.shown)))))
    });
    let mut list = row().flex_wrap().center_y().gap(m.space_m).children(found);
    if state.searching {
        let ring = u.icon(icons::REFRESH, m.icon, u.c.text_3).key("searching");
        list = list.child(row().center_y().gap(m.space_s).py(m.space_m).child(if u.animate { ring.looping(rune::LoopSpec::rotation(1.0)) } else { ring }).child(u.small("Looking on your network…").color(u.c.text_3)));
    }
    else {
        list = list.child(Button::new("search-again", "Search again").icon(icons::REFRESH).build(u, |s: &mut Bloom, tx: &mut Tx| if let Some(live) = &s.live {
            live.discovery.refresh();
            s.focus("address".into(), tx);
        }).on_focus_change(|s: &mut Bloom, on, _| s.on_focus("search-again", on)));
    }
    col().gap(m.space_l).child(list).child(field(app, u, "address", "Server address", "http://192.168.1.20:8096", &state.address, false, |o| &mut o.address))
}

fn sign_in(app: &Bloom, state: &Onboarding, u: &Ui) -> El {
    let (c, m) = (&u.c, &u.m);
    let start = |s: &mut Bloom, tx: &mut Tx| { if s.live.is_some() { account::start_code(s); s.enter_page(tx); } };
    match &state.gate {
        Gate::Password => col().gap(m.space_l)
            .child(field(app, u, "username", "Username", "", &state.username, false, |o| &mut o.username))
            .child(field(app, u, "password", "Password", "", &state.password, true, |o| &mut o.password))
            .children(state.code_allowed.then(|| row().child(Button::new("code", if state.quick_connect { "Use Quick Connect instead" } else { "Sign in with a code instead" }).icon(icons::SMARTPHONE).build(u, start)))),
        Gate::Profiles => row().flex_wrap().gap(m.space_l).children(state.profiles.iter().enumerate().map(|(i, profile)| {
            let size = m.px(if m.is_desktop() { 110.0 } else { 220.0 });
            let initial: String = profile.name.chars().next().map(|c| c.to_uppercase().collect()).unwrap_or_default();
            let id = profile.id.clone();
            let face = row().size(size, size).radius(size / 2.0).center().linear_gradient(PI * 0.75, [(0.0, c.accent), (1.0, c.accent_2)]).child(u.display(initial).color(c.on_art));
            let note = match (profile.has_pin, profile.is_child) { (true, _) => "Needs a PIN", (_, true) => "Child", _ => "" };
            choice(u, format!("profile-{i}"), &profile.name, false, move |s: &mut Bloom, _| account::choose_profile(s, id.clone()))
                .child(col().items_center().px(m.space_l).py(m.space_l).gap(m.space_m).child(face).child(u.strong(profile.name.as_str())).child(u.caption(note).color(c.text_3)))
        })),
        Gate::Pin(_) => field(app, u, "pin", "PIN", "", &state.pin, true, |o| &mut o.pin),
        Gate::Code => {
            let code = &state.code;
            if code.ended { return row().child(Button::new("code-again", "Get a new code").icon(icons::REFRESH).build(u, start)); }
            if code.text.is_empty() { return u.body(if state.problem.is_empty() { "Asking the server for a code…" } else { "" }).color(c.text_2); }
            let wait = if code.signing_in { "Approved. Signing in…".into() } else if code.opened { "Opened on another device. Waiting for approval…".into() } else { format!("Waiting for approval. The code is good for {}:{:02} more.", code.seconds / 60, code.seconds % 60) };
            let digits = row().gap(m.space_m).children(code.text.chars().map(|digit| row().center().h(m.px(if m.is_desktop() { 72.0 } else { 140.0 })).min_w(m.px(if m.is_desktop() { 56.0 } else { 108.0 })).radius(m.radius_control).fill(c.fill).border(1.0, c.border_strong).child(u.display(digit.to_string()))));
            let mut body = col().gap(m.space_l);
            if !code.page.is_empty() && !code.quick_connect { body = body.child(u.title(code.page.as_str()).color(c.accent)); }
            body.child(digits.role("text").label(code.text.as_str())).child(u.small(wait).color(c.text_2))
        }
    }
}

/// On a desk, a text field. On a TV, what was entered, and a keyboard to change it with.
fn field(app: &Bloom, u: &Ui, key: &'static str, label: &'static str, hint: &'static str, edit: &TextEdit, secret: bool, access: fn(&mut Onboarding) -> &mut TextEdit) -> El {
    let (c, m) = (&u.c, &u.m);
    let frame = row().w(field_width(u)).h(m.button_l).center_y().px(m.space_m).radius(m.radius_control).fill(c.fill);
    if !m.is_desktop() {
        return col().gap(m.space_s).child(u.small(label)).child(crate::ui::form::typed(app, u, key, label, &edit.text, hint, secret, frame, move |s, text, _| {
            *access(setup(s)) = TextEdit::new(text);
            setup(s).problem.clear();
        }));
    }
    let mut input = text_input(edit, u.body_style()).key(key).label(label).single_line().grow(1.0).color(c.text).caret(c.accent, c.selected)
        .placeholder(hint, c.text_3).no_focus_ring().on_edit(move |s: &mut Bloom| access(setup(s))).on_submit(advance);
    if secret { input = input.secure(); }
    col().gap(m.space_s).child(u.small(label)).child(frame.border(1.0, if edit.focused { c.indicator } else { c.border_strong }).child(input))
}

fn playback(app: &Bloom, u: &Ui) -> El {
    let (c, m) = (&u.c, &u.m);
    col().max_w(m.px(if m.is_desktop() { 620.0 } else { 1200.0 })).w_full().gap(m.space_m).children(TOGGLES.map(|(key, title, text, get, set)| {
        let on = get(&app.config);
        let line = row().key(key).role("switch").label(title).checked(on).w_full().center_y().justify_between().px(m.space_l).py(m.space_m).radius(m.radius_control)
            .fill(c.fill).hover_fill(c.fill_hover).cursor(rune::Cursor::Pointer)
            .child(col().child(u.strong(title)).child(u.small(text))).child(crate::ui::form::switch(u, on));
        u.ring(line.focusable(true), m.radius_control).press_on_return().on_press(move |s: &mut Bloom| set(&s.config, !on))
    }))
}

fn ready(app: &Bloom, state: &Onboarding, u: &Ui) -> El {
    let m = &u.m;
    let layout = if app.config.layout_mode() == LayoutMode::Desktop { "Desktop" } else { "TV" };
    let (theme, _, scheme) = theme::chosen(&app.config);
    let accent = theme::theme(&theme).schemes.iter().find(|s| s.0 == scheme).map_or("", |s| s.1);
    let fact = |glyph, label: &str, value: String| row().center_y().gap(m.space_m).child(u.icon(glyph, m.icon_nav, u.c.accent))
        .child(col().child(u.caption(label)).child(u.strong(value)));
    row().flex_wrap().gap(m.space_xl * 1.6)
        .child(fact(icons::MONITOR, "Layout", layout.into()))
        .child(fact(icons::TUNE, "Look", format!("{theme} · {accent}")))
        .child(fact(icons::SERVER, "Server", if app.account.server.is_empty() { state.address.text.clone() } else { app.account.server.clone() }))
        .child(fact(icons::ACCOUNT, "Signed in as", if app.account.name.is_empty() { state.username.text.clone() } else { app.account.name.clone() }))
}
