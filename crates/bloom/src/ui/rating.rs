//! The viewer's own rating: five stars, or like and dislike, whichever the server keeps. Choosing
//! the current one again clears it.

use super::Ui;
use super::button::Button;
use crate::app::Bloom;
use crate::icons;
use crate::id::Id;
use crate::library::Title;
use rune::{El, Tx, row};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Scale { #[default] Stars, Likes }

impl Scale { fn choices(self) -> &'static [i8] { match self { Self::Stars => &[1, 2, 3, 4, 5], Self::Likes => &[1, -1] } } }

fn key(choice: i8) -> String { format!("rate-{choice}") }

/// How the title's own server rates.
fn scale(app: &Bloom, title: Id<Title>) -> Scale { app.can_with(&app.library.titles[title]).scale }

pub fn keys(app: &Bloom, title: Id<Title>) -> Vec<String> { scale(app, title).choices().iter().map(|&choice| key(choice)).collect() }

/// Where focus starts: on the current rating.
pub fn first(app: &Bloom, title: Id<Title>) -> String {
    let own = app.library.titles[title].own_rating;
    key(if scale(app, title).choices().contains(&own) { own } else { 1 })
}

/// "Your rating: 4 stars", once there is one.
pub fn said(app: &Bloom, title: Id<Title>) -> Option<String> {
    let own = app.library.titles[title].own_rating;
    let text = match (scale(app, title), own) { (_, 0) => return None, (Scale::Likes, 1..) => "liked".into(), (Scale::Likes, _) => "disliked".into(), (_, 1) => "1 star".into(), (_, n) => format!("{n} stars") };
    Some(format!("Your rating: {text}"))
}

pub fn control(app: &Bloom, u: &Ui, title: Id<Title>) -> El {
    let (m, scale) = (&u.m, self::scale(app, title));
    let own = app.library.titles[title].own_rating;
    row().key("rating").role("group").label(said(app, title).unwrap_or_else(|| "Not rated".into())).gap(m.space_xs).children(scale.choices().iter().map(|&choice| {
        let on = if scale == Scale::Stars { own >= choice } else { own == choice };
        let label = match (scale, choice) { (Scale::Likes, 1) => "Like".into(), (Scale::Likes, _) => "Dislike".into(), (_, 1) => "Rate 1 star".into(), (_, n) => format!("Rate {n} stars") };
        let glyph = match scale { Scale::Stars => icons::STAR, Scale::Likes if choice > 0 => icons::THUMB_UP, Scale::Likes => icons::THUMB_DOWN };
        let button = Button::icon_only(key(choice), glyph, &label).ghost().filled(on).height(if m.is_desktop() { m.button_l } else { m.button_hero });
        button.build(u, move |s: &mut Bloom, tx: &mut Tx| {
            let own = s.library.titles[title].own_rating;
            crate::screens::actions::set_rating(s, title, if own == choice { 0 } else { choice }, tx);
        }).on_focus_change(move |s: &mut Bloom, on, _| s.on_focus(&key(choice), on))
    }))
}
