//! Asking the server for a title: what to get, how, and what became of it.

use crate::app::Bloom;
use crate::icons;
use crate::library::{Kind, pixels};
use crate::live::requests::{self, Keep};
use crate::nav::Row;
use crate::ui::Ui;
use crate::ui::button::Button;
use crate::ui::form::{Control, Form};
use crate::ui::page;
use rune::{El, SurfaceFit, Tx, col, el, row};
use std::collections::BTreeSet;
use std::rc::Rc;

/// One choice of Seerr's: a server, a quality profile or a folder.
#[derive(Default)]
pub struct Pick { pub options: Vec<(String, String)>, pub at: usize }

/// What the server says about a title before it is requested. A Silo server routes requests itself
/// and offers more afterwards; Seerr asks where the title should go.
#[derive(Default)]
pub struct Options {
    pub server: Pick, pub profile: Pick, pub folder: Pick,
    /// Seasons that can be asked for, and those already there or on their way.
    pub seasons: Vec<u32>, pub covered: Vec<u32>,
    pub only_missing: bool,
    /// Why it cannot be requested.
    pub refused: Option<String>,
    pub following: Option<bool>, pub watchlist: Option<bool>,
    pub watchlist_requests: bool,
    /// The viewer's own request, while it can still be withdrawn.
    pub withdraw: Option<String>,
}

pub struct Request {
    pub title: usize, pub opener: String,
    /// `None` while the server is being asked.
    pub options: Option<Options>,
    pub all_seasons: bool, pub chosen: BTreeSet<u32>,
    pub busy: bool,
    /// What happened, and whether it went wrong.
    pub said: Option<(String, bool)>, pub sent: bool,
}

impl Request {
    fn ready(&self) -> bool {
        // Seerr wants to know where a title goes and in what quality.
        let routed = |options: &Options| options.server.options.is_empty() || !options.profile.options.is_empty() && !options.folder.options.is_empty();
        !self.busy && !self.sent && self.options.as_ref().is_some_and(|options| options.refused.is_none() && routed(options) && (options.seasons.is_empty() || self.all_seasons || !self.chosen.is_empty()))
    }
}

pub fn open(s: &mut Bloom, title: usize, tx: &mut Tx) {
    if s.live.is_some() {
        s.request = Some(Request { title, opener: s.focused.clone(), options: None, all_seasons: true, chosen: BTreeSet::new(), busy: false, said: None, sent: false });
        s.focus("request-close".into(), tx);
        return requests::prepare(s);
    }
    let series = s.library.titles[title].kind == Kind::Series;
    let asked = s.library.titles[title].offer.as_ref().is_some_and(|offer| !offer.status.is_empty());
    let options = Options {
        seasons: if series { vec![2, 3] } else { Vec::new() }, covered: if series { vec![1] } else { Vec::new() }, only_missing: true, watchlist: Some(false), following: asked.then_some(false),
        refused: asked.then(|| "This title has already been requested.".to_owned()), ..Options::default()
    };
    s.request = Some(Request { title, opener: s.focused.clone(), options: Some(options), all_seasons: true, chosen: BTreeSet::new(), busy: false, said: None, sent: false });
    let first = rows(s).last().and_then(|row| row.keys.first().cloned()).unwrap_or_default();
    s.focus(first, tx);
}

/// The choices are here: focus goes to the button that asks for the title, unless it moved.
pub fn ready(s: &mut Bloom, tx: &mut Tx) {
    if s.focused != "request-close" { return; }
    let first = rows(s).last().and_then(|row| row.keys.first().cloned()).unwrap_or_default();
    s.focus(first, tx);
}

pub fn close(s: &mut Bloom, tx: &mut Tx) { if let Some(request) = s.request.take() { s.focus(request.opener, tx); } }

fn send(s: &mut Bloom, tx: &mut Tx) {
    let Some(request) = s.request.as_mut().filter(|request| request.ready()) else { return };
    if s.live.is_some() { return requests::send(s); }
    let title = request.title;
    if let Some(offer) = &mut s.library.titles[title].offer { offer.status = "Pending".into(); }
    close(s, tx);
    s.toast("Request sent. It's waiting for approval.", tx);
}

fn form(app: &Bloom) -> Form<'_> {
    let mut form = Form::new(&app.config);
    let Some(request) = &app.request else { return form };
    let Some(options) = &request.options else { return form };
    let edit = |change: fn(&mut Request, usize)| -> Rc<dyn Fn(&mut Bloom, usize, &mut Tx)> { Rc::new(move |s, at, _| if let Some(request) = &mut s.request { change(request, at); }) };
    if options.refused.is_none() {
        for (id, name, pick, set) in [
            ("request-server", "Server", &options.server, Rc::new(|s: &mut Bloom, at, _: &mut Tx| {
                if let Some(o) = s.request.as_mut().and_then(|request| request.options.as_mut()) { o.server.at = at; }
                requests::server(s, at);
            }) as Rc<dyn Fn(&mut Bloom, usize, &mut Tx)>),
            ("request-profile", "Quality", &options.profile, edit(|r, at| if let Some(o) = &mut r.options { o.profile.at = at; })),
            ("request-folder", "Folder", &options.folder, edit(|r, at| if let Some(o) = &mut r.options { o.folder.at = at; })),
        ] {
            if !pick.options.is_empty() { form.add(id, name, "", Control::Choice { options: pick.options.iter().map(|option| option.1.clone()).collect(), at: Some(pick.at), set }); }
        }
        if !options.seasons.is_empty() {
            let covered = options.covered.iter().map(u32::to_string).collect::<Vec<_>>().join(", ");
            let help = if covered.is_empty() { String::new() } else { format!("Already there or requested: season {covered}") };
            form.add("request-all", if options.only_missing { "All missing seasons" } else { "All seasons" }, help,
                Control::Toggle { on: request.all_seasons, set: Rc::new(|s, on, _| if let Some(request) = &mut s.request { request.all_seasons = on; }) });
            let mut all: Vec<u32> = options.seasons.iter().chain(&options.covered).copied().collect();
            all.sort_unstable();
            for season in all.into_iter().filter(|_| !request.all_seasons) {
                if options.covered.contains(&season) { form.add(format!("request-season-{season}"), format!("Season {season}"), "Already there or requested", Control::Toggle { on: true, set: Rc::new(|_, _, _| {}) }).enabled(false); continue; }
                form.add(format!("request-season-{season}"), format!("Season {season}"), "", Control::Toggle { on: request.chosen.contains(&season), set: Rc::new(move |s, on, _| if let Some(request) = &mut s.request {
                    if on { request.chosen.insert(season); } else { request.chosen.remove(&season); }
                }) });
            }
        }
    }
    let extra = |what: Keep, change: fn(&mut Options) -> &mut Option<bool>| -> Rc<dyn Fn(&mut Bloom, bool, &mut Tx)> { Rc::new(move |s, on, _| {
        if let Some(options) = s.request.as_mut().and_then(|request| request.options.as_mut()) { *change(options) = Some(on); }
        requests::keep(s, what, on);
    }) };
    if let Some(on) = options.following { form.add("request-follow", "Tell me when it's available", "", Control::Toggle { on, set: extra(Keep::Following, |o| &mut o.following) }); }
    if let Some(on) = options.watchlist {
        form.add("request-watchlist", "On my watchlist", if options.watchlist_requests { "Adding it also requests it." } else { "" }, Control::Toggle { on, set: extra(Keep::Watchlist, |o| &mut o.watchlist) });
    }
    form
}

pub fn rows(app: &Bloom) -> Vec<Row> {
    let Some(request) = &app.request else { return Vec::new() };
    let withdraw = request.options.as_ref().is_some_and(|options| options.withdraw.is_some()).then_some("request-withdraw");
    let mut rows = form(app).rows();
    rows.push(Row::new("request-actions", request.ready().then_some("request-send").into_iter().chain(withdraw).chain(["request-close"]).map(String::from)));
    rows
}

pub fn view(app: &Bloom, u: &Ui, request: &Request) -> El {
    let (c, m) = (&u.c, &u.m);
    let title = &app.library.titles[request.title];
    let poster_w = m.px(if m.is_desktop() { 150.0 } else { 300.0 });
    let mut poster = row().key("request-poster").size(poster_w, (poster_w * 1.5).round()).radius(m.radius_art).fill(c.placeholder);
    poster = match pixels(&title.poster) { Some(art) => poster.pixels_fit(art, SurfaceFit::Fill), None => poster.center().child(u.icon(icons::MOVIE, m.display, c.text_3)) };
    let kind = if title.kind == Kind::Movie { "Movie" } else { "Series" };
    let mut body = col().grow(1.0).min_w(0.0).gap(m.space_m).child(u.header(title.name.as_str()).wrap().w_full()).child(u.metadata(&[kind.into(), title.years.clone()]))
        .child(u.prose(title.overview.as_str()).w_full().max_lines(3));
    let options = form(app);
    if request.options.is_none() { body = body.child(u.body("Asking the server…").color(c.text_3)); }
    if let Some(reason) = request.options.as_ref().and_then(|options| options.refused.as_ref()) {
        body = body.child(row().center_y().gap(m.space_s).child(u.icon(icons::INFO, m.icon, c.text_2)).child(u.body(reason.as_str())));
    }
    if request.options.as_ref().is_some_and(|options| options.refused.is_none() && !options.server.options.is_empty() && (options.profile.options.is_empty() || options.folder.options.is_empty())) && !request.busy {
        body = body.child(u.body("This server has no quality profile or folder to put it in. Set them up in Seerr, or pick another server.").color(c.error).wrap().w_full());
    }
    let count = options.len();
    if count > 0 {
        let room = (count as f32 * (m.button_l + m.space_s) + m.space_l).min(m.window.1 * 0.42);
        body = body.child(el().w_full().h(room).child(page::scroller(u, "request-options").pb(m.space_s).child(options.view(app, u))));
    }
    if let Some((said, wrong)) = &request.said { body = body.child(u.body(said.as_str()).color(if *wrong { c.error } else { c.text })); }
    let mut actions = row().w_full().justify_end().gap(m.control_gap);
    if request.options.as_ref().is_some_and(|options| options.refused.is_none()) {
        actions = actions.child(Button::new("request-send", "Request").primary().enabled(request.ready()).busy(request.busy).build(u, send));
    }
    if request.options.as_ref().is_some_and(|options| options.withdraw.is_some()) { actions = actions.child(Button::new("request-withdraw", "Withdraw request").enabled(!request.busy).build(u, |s: &mut Bloom, _: &mut Tx| requests::withdraw(s))); }
    actions = actions.child(Button::new("request-close", "Close").build(u, close));
    let panel = row().key("request").role("dialog").label(format!("Request {}", title.name)).hit().w(m.px(if m.is_desktop() { 640.0 } else { 1300.0 })).px(m.dialog_pad).py(m.dialog_pad).gap(m.dialog_pad)
        .radius(m.radius_dialog).fill(c.dialog).border(1.0, c.border).shadow(m.px(12.0), m.px(48.0), c.shadow).child(poster).child(body.child(actions));
    row().key("request-veil").absolute(0.0, 0.0).w_full().h_full().center().fill(c.scrim).hit().on_press_tx(close).child(el().child(panel))
}
