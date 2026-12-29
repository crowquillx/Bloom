//! What every title hero is made of, top to bottom, for movies, series and episodes alike.

use crate::app::Bloom;
use crate::id::Id;
use crate::library::{Detail, Library, Person};
use crate::metrics::Metrics;
use crate::ui::Ui;
use crate::ui::button::Button;
use crate::ui::dialog::Dialog;
use crate::ui::page;
use rune::{El, Tx, col, row};

pub struct Copy<'a> {
    pub key: &'static str, pub height: f32,
    pub eyebrow: String, pub name: El, pub subtitle: &'a str,
    pub facts: Vec<String>, pub chips: Vec<El>,
    pub credits: String, pub overview: Option<El>,
    /// How far along it is, and what that means in time.
    pub status: (f32, String),
    pub actions: Option<El>,
}

impl Copy<'_> {
    pub fn view(self, u: &Ui) -> El {
        let (c, m) = (&u.c, &u.m);
        let mut copy = col();
        if !self.eyebrow.is_empty() { copy = copy.child(u.eyebrow(&self.eyebrow).truncate()); }
        copy = copy.child(self.name);
        if !self.subtitle.is_empty() { copy = copy.child(u.medium(self.subtitle).max_lines(if m.is_desktop() { 2 } else { 1 })); }
        copy = copy.child(u.metadata(&self.facts));
        if !self.chips.is_empty() {
            let line = row().flex_wrap().gap(m.space_s).children(self.chips);
            // A TV hero has room for one line of them.
            copy = copy.child(if m.is_desktop() { line } else { line.h((m.caption * 1.8).round()).clip_soft(0.0) });
        }
        if !self.credits.is_empty() { copy = copy.child(u.small(self.credits).truncate()); }
        copy = copy.children(self.overview);
        let (done, text) = self.status;
        if done > 0.0 || !text.is_empty() {
            copy = copy.child(row().key("hero-status").center_y().gap(m.space_m).children((done > 0.0).then(|| crate::screens::progress(u, done))).child(u.small(text).color(c.text.alpha(0.86)).nowrap()));
        }
        if let Some(actions) = self.actions { copy = copy.child(actions); }
        let frame = page::hero_frame(u, self.key, self.height, copy.gap(m.space_m * 0.8), None);
        // On a desk the page scrolls, so a long description may push it down.
        if m.is_desktop() { frame.h_fit().min_h(self.height).pt(m.page_top) } else { frame }
    }
}

/// The hero's own height. A TV gives it what the first shelf leaves.
pub fn height(m: &Metrics, first: Option<f32>) -> f32 {
    let least = page::hero_h(m);
    if m.is_desktop() { least } else { (m.window.1 - first.unwrap_or(0.0) - m.space_m).clamp(least, least + m.px(85.0)) }
}

pub fn actions(u: &Ui, buttons: impl IntoIterator<Item = El>) -> El {
    let m = &u.m;
    // Lines above come and go with the progress. The key keeps the focused button the same one.
    let line = row().key("hero-actions").center_y().gap(m.control_gap).pt(m.space_s).children(buttons);
    // Wider than the words above, and on two lines in a narrow window.
    if m.is_desktop() { line.flex_wrap().w((m.content_w() - 2.0 * m.page_x).min(m.px(820.0))) } else { line }
}

/// An icon button of a hero. A TV has no tooltips, so the focused one says what it does below itself.
pub fn icon(app: &Bloom, u: &Ui, key: &'static str, glyph: &str, label: &str, on: bool, run: impl Fn(&mut Bloom, &mut Tx) + 'static) -> El {
    let button = Button::icon_only(key, glyph, label).filled(on).hero().build(u, run).checked(on).on_focus_change(move |s: &mut Bloom, on, _| s.on_focus(key, on));
    if u.m.is_desktop() || app.focused != key { return button; }
    button.child(u.caption(label).color(u.c.text).nowrap().pin(None, Some(u.m.button_hero + u.m.space_s), None, None))
}

pub fn labelled(u: &Ui, key: &'static str, button: Button, run: impl Fn(&mut Bloom, &mut Tx) + 'static) -> El {
    button.hero().build(u, run).on_focus_change(move |s: &mut Bloom, on, _| s.on_focus(key, on))
}

/// More words than `lines` hold. Wide letters count double.
pub fn is_long(text: &str, lines: usize) -> bool {
    text.chars().map(|c| if c >= '\u{1100}' { 2 } else { 1 }).sum::<usize>() > lines * 58
}

pub const READ: &str = "title-read";

/// The description. A long one takes focus: a desk unfolds it in place, a TV shows it whole in a
/// panel, together with `more`.
pub fn overview(app: &Bloom, u: &Ui, heading: &str, text: &str, more: String, lines: usize) -> El {
    let (c, m) = (&u.c, &u.m);
    if text.is_empty() { return u.prose("No description yet.").color(c.text_3); }
    let words = u.prose(text).color(c.text.alpha(0.86));
    if !is_long(text, lines) { return words.max_lines(lines); }
    let open = m.is_desktop() && app.expanded;
    let words = if open { words } else { words.max_lines(lines) };
    let all = format!("{text}{}{more}", if more.is_empty() { "" } else { "\n\n" });
    let heading = heading.to_owned();
    let block = row().key(READ).role("button").label(if open { "Show less" } else { "Read more" }).w_full().items_end().gap(m.space_m).radius(m.radius_s).cursor(rune::Cursor::Pointer)
        .child(words.grow(1.0).min_w(0.0)).child(u.small(if open { "Less" } else { "More" }).color(c.accent).nowrap());
    u.ring(block.focusable(true), m.radius_s).press_on_return().on_focus_change(|s: &mut Bloom, on, _| s.on_focus(READ, on)).on_press_tx(move |s: &mut Bloom, tx: &mut Tx| {
        if s.is_desktop() { s.expanded ^= true; } else { s.open_dialog(Dialog::note(heading.as_str(), all.as_str(), READ), tx); }
    })
}

/// "Directed by Lena Fischer · Written by Priya Nair".
pub fn credits(library: &Library, people: &[(Id<Person>, String)]) -> String {
    let named = |role: &str| people.iter().filter(|(_, has)| has.eq_ignore_ascii_case(role)).take(2).map(|(at, _)| library.people[*at].name.as_str()).collect::<Vec<_>>().join(" and ");
    [("Created by", "Creator"), ("Directed by", "Director"), ("Written by", "Writer")].iter().map(|(said, role)| (said, named(role))).filter(|(_, names)| !names.is_empty())
        .map(|(said, names)| format!("{said} {names}")).collect::<Vec<_>>().join("  ·  ")
}

/// What only the full description has room for on a TV.
pub fn footnotes(library: &Library, detail: Option<&Detail>) -> String {
    let Some(detail) = detail else { return String::new() };
    [detail.tagline.clone(), credits(library, &detail.people), detail.genres.join(", ")].into_iter().filter(|line| !line.is_empty()).collect::<Vec<_>>().join("\n")
}
