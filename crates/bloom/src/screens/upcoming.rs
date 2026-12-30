//! Episodes that air in the next 30 days, as an agenda: a date, and that day's episodes beside it.

use crate::app::{Bloom, Page};
use crate::icons;
use crate::library::{Airing, Day, pixels, today};
use crate::nav::Row;
use crate::ui::Ui;
use crate::ui::button::Button;
use crate::ui::card::{Card, Shape};
use crate::ui::page;
use jiff::civil::Date;
use rune::{El, Tx, col, el, row};

/// What a server that supports presets can narrow the calendar to.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Filter { #[default] Following, Trending, All }

impl Filter {
    const ALL: [(Self, &str, &str); 3] = [(Self::Following, "upcoming-following", "Following"), (Self::Trending, "upcoming-trending", "Trending"), (Self::All, "upcoming-all", "All")];

    /// What servers call it.
    pub fn id(self) -> &'static str { match self { Self::Following => "following", Self::Trending => "trending", Self::All => "everything" } }

    fn empty(self) -> (&'static str, &'static str) {
        match self {
            Self::Following => ("Nothing coming up from your shows", "Shows you follow, which are your favorites, your watchlist and shows you've watched, have no episode in the next 30 days."),
            Self::Trending => ("Nothing trending coming up", "No trending show has an episode airing in the next 30 days."),
            Self::All => ("Nothing scheduled", "No episodes air in the next 30 days."),
        }
    }
}

/// "Today", "Tomorrow", or the weekday.
fn weekday(date: Date, today: Date) -> String {
    match today.until(date).map(|span| span.get_days()) {
        Ok(0) => "Today".into(),
        Ok(1) => "Tomorrow".into(),
        _ => date.strftime("%A").to_string(),
    }
}

fn key(airing: &Airing) -> String { format!("airing-{}", airing.id) }

fn days(app: &Bloom) -> impl Iterator<Item = &Day> { app.library.calendar.iter().filter(|day| !day.airings.is_empty()) }

fn choose(s: &mut Bloom, filter: Filter) {
    s.upcoming = filter;
    let connection = s.workspace.active_connection_id.clone();
    s.upcoming_choices.insert(connection, filter);
}

pub fn rows(app: &Bloom) -> Vec<Row> {
    let current = Filter::ALL.iter().find(|filter| filter.0 == app.upcoming).map_or("", |filter| filter.1);
    let every = (app.upcoming_filters && app.upcoming != Filter::All && days(app).next().is_none()).then(|| Row::new("upcoming-none", ["upcoming-every".to_owned()]));
    std::iter::once(Row::new("upcoming-filters", Filter::ALL.iter().filter(|_| app.upcoming_filters).map(|filter| filter.1.to_owned())).start(current))
        .chain(days(app).map(|day| Row::new(format!("day-{}", day.date), day.airings.iter().map(key)))).chain(every).collect()
}

pub fn view(app: &Bloom, u: &Ui) -> El {
    let m = &u.m;
    let filters = row().gap(m.control_gap).children(Filter::ALL.map(|(filter, id, label)| {
        Button::new(id, label).selected(app.upcoming == filter).build(u, move |s: &mut Bloom, tx: &mut Tx| { choose(s, filter); s.load(Page::Upcoming, tx); })
            .on_focus_change(move |s: &mut Bloom, on, _| s.on_focus(id, on))
    }));
    let total: usize = days(app).map(|day| day.airings.len()).sum();
    let detail = match total { 0 => String::new(), 1 => "1 episode in the next 30 days".into(), n => format!("{n} episodes in the next 30 days") };
    // Only one server of several is asked.
    let source = app.sources.get(&app.workspace.active_connection_id);
    let detail = [Some(&detail), source].into_iter().flatten().filter(|part| !part.is_empty()).cloned().collect::<Vec<_>>().join("  ·  ");
    let header = page::header(u, "Upcoming", &detail, app.upcoming_filters.then_some(filters));
    let focused = app.library.calendar.iter().flat_map(|day| &day.airings).find(|airing| app.focused == key(airing)).map(|airing| &app.library.titles[airing.title]);
    let art = focused.map(|title| (title.id.tag(), if title.backdrop.is_some() { &title.backdrop } else { &title.poster }));
    if let Some(waiting) = page::waiting(app, u, "Loading…", "Couldn't load what's coming up") { return page::plain(u, art, header, waiting); }
    if total == 0 {
        let (title, mut text) = if app.upcoming_filters { app.upcoming } else { Filter::All }.empty();
        // Jellyfin has only the episodes that a metadata plugin makes for it.
        if !app.upcoming_filters { text = "No episodes air in the next 30 days. Jellyfin knows of episodes that are not in the library yet only when a metadata plugin creates them, such as the TMDb plugin with \"Create unaired (upcoming) episodes\" on for this library."; }
        let all = (app.upcoming_filters && app.upcoming != Filter::All).then(|| Button::new("upcoming-every", "Show all").build(u, |s: &mut Bloom, tx: &mut Tx| { s.upcoming = Filter::All; s.load(Page::Upcoming, tx); s.focus("upcoming-all".into(), tx); }).on_focus_change(|s: &mut Bloom, on, _| s.on_focus("upcoming-every", on)));
        return page::plain(u, art, header, col().w_full().h_full().justify_center().child(u.state_message(icons::CALENDAR_MONTH, title, text, all)));
    }
    let side = m.px(if m.is_desktop() { 110.0 } else { 250.0 });
    let mut beside = *u;
    (beside.m.page_x, beside.m.sidebar_w) = (m.space_l, m.sidebar_w + m.page_x + side);
    let today = today();
    let list = page::scroller(u, "upcoming-scroll").scroll_margin(m.shelf_room).pt(m.space_s).children(days(app).map(|day| {
        let id = format!("day-{}", day.date);
        let cards = day.airings.iter().map(|airing| card(app, &beside, airing)).collect();
        row().key(id.clone()).w_full().pl(m.page_x).child(date(u, day.date, today).w(side).pt(m.shelf_room))
            .child(el().grow(1.0).min_w(0.0).child(page::track(&beside, app, &format!("{id}-track"), cards)))
    }));
    page::plain(u, art, header, list)
}

fn date(u: &Ui, date: Date, today: Date) -> El {
    let now = date == today;
    col().gap(u.m.space_xs).role("heading").label(date.strftime("%A, %-d %B").to_string())
        .child(u.strong(weekday(date, today)).color(if now { u.c.accent } else { u.c.text_2 }))
        .child(u.display(date.day().to_string()))
        .child(u.small(date.strftime("%B").to_string()).color(u.c.text_3))
}

fn card(app: &Bloom, u: &Ui, airing: &Airing) -> El {
    let (key, at) = (key(airing), airing.title);
    let title = &app.library.titles[at];
    let facts: Vec<&str> = [airing.time.as_str(), airing.number.as_str(), airing.episode.as_str()].into_iter().filter(|fact| !fact.is_empty()).collect();
    let subtitle = facts.join(" · ");
    let mut card = Card::new(u, key.clone(), Shape::Poster, &title.name, &subtitle);
    (card.art, card.source, card.watched, card.focused) = (pixels(&title.poster), &airing.badge, airing.watched, app.focused == key);
    card.build(u, move |s: &mut Bloom, tx: &mut Tx| s.open(Page::Title(at), tx), move |s: &mut Bloom, on, _| s.on_focus(&key, on), None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::civil::date;

    #[test]
    fn near_days_have_names() {
        let today = date(2026, 12, 31);
        assert_eq!([0, 1, 2].map(|n| weekday(today.saturating_add(jiff::Span::new().days(n)), today)), ["Today", "Tomorrow", "Saturday"]);
    }
}
