//! The screensaver: the library's own artwork, the same darker under a logo that drifts, or black. Everything is worked
//! out from the clock, so nothing has to run while it is up.

use crate::app::Bloom;
use crate::library::{Art, Title, pixels};
use crate::ui::Ui;
use crate::ui::{baked, stretch};
use bloom_config::config::ScreensaverMode;
use rune::{El, Tx, col, el};

/// Seconds each title stays.
const STAY: f64 = 12.0;
/// How far a backdrop grows meanwhile, so no pixel shows the same thing for long.
const GROWTH: f32 = 0.06;

fn titles(app: &Bloom) -> Vec<&Title> {
    if !app.saver_titles.is_empty() { return app.saver_titles.iter().collect(); }
    app.library.titles.iter().filter(|t| t.offer.is_none() && t.backdrop.is_some()).collect()
}

/// A steady walk from 0 to `room` and back.
fn bounce(at: f64, speed: f64, room: f32) -> f32 {
    if room <= 0.0 { return 0.0; }
    let (room, at) = (f64::from(room), at * speed);
    let turn = at.rem_euclid(2.0 * room);
    if turn > room { 2.0 * room - turn } else { turn }.round() as f32
}

/// How many titles one session goes through.
const HANDFUL: i32 = 80;

pub fn open(s: &mut Bloom, tx: &mut Tx) {
    s.saver = Some(s.clock);
    crate::live::engine::give_display_back(s);
    s.saver_titles.clear();
    tx.wake_at(s.clock);
    if s.live.is_none() || s.config.screensaver_mode() == ScreensaverMode::Black { return; }
    // Until they come, and when they don't, what Bloom already showed has to do.
    s.ask("saver", |reader| reader.library.active()?.screensaver_items(Some(HANDFUL)), |s, _, found| if let Ok(items) = found { s.saver_titles = items.iter().map(crate::live::convert::title).collect(); });
}

/// The title of a turn. Far apart in the list, as neighbours are often alike, and never the same few.
fn pick<'a>(titles: &[&'a Title], turn: usize) -> &'a Title { titles[(turn * 7 + turn / titles.len()) % titles.len()] }

/// Any input ends it, and does nothing else. True when it was up.
pub fn dismiss(s: &mut Bloom, tx: &mut Tx) -> bool {
    if s.saver.take().is_none() { return false; }
    crate::live::engine::note_input(s);
    let focused = s.focused.clone();
    if focused.is_empty() { s.enter_page(tx); } else { s.focus(focused, tx); }
    true
}

/// Keeps frames coming while it is up.
pub fn poll(s: &Bloom, clock: f64, tx: &mut Tx) -> bool {
    if s.saver.is_none() { return false; }
    let still = s.config.screensaver_mode() == ScreensaverMode::Black;
    if !still { tx.wake_at(clock + 1.0 / 30.0); }
    !still
}

/// `app::view` makes the window black for it and leaves out what it covers.
pub fn view(app: &Bloom, u: &Ui, since: f64) -> El {
    let (m, (w, h)) = (&u.m, u.m.window);
    let base = el().key("saver").role("img").label("Screensaver").absolute(0.0, 0.0).w_full().h_full().hit().clip_soft(0.0)
        .on_press_tx(|s: &mut Bloom, tx: &mut Tx| { dismiss(s, tx); }).on_pointer_move_local(move |s: &mut Bloom, _, tx: &mut Tx| if s.clock > since + 1.0 { dismiss(s, tx); });
    let titles = titles(app);
    let mode = app.config.screensaver_mode();
    if mode == ScreensaverMode::Black || titles.is_empty() { return base; }
    let time = (app.clock - since).max(0.0);
    let turn = (time / STAY) as usize;
    let title = pick(&titles, turn);
    let white = u.c.on_art;
    let name = |max_w: f32, max_h: f32| match title.logo.as_ref().and_then(Art::get) {
        Some((logo, (lw, lh))) => { let scale = (max_w / lw).min(max_h / lh); (el().size((lw * scale).round(), (lh * scale).round()).pixels_fit(logo, rune::SurfaceFit::Fit), (lw * scale, lh * scale)) }
        None => (u.hero(title.name.as_str()).color(white).max_w(max_w), (max_w, m.hero * 1.1)),
    };
    let bouncing = mode == ScreensaverMode::BouncingLogo;
    let part = ((time / STAY).fract()) as f32;
    let picture = |t: &Title, at: f32| {
        let grow = 1.0 + GROWTH * at;
        let (pw, ph) = (w * grow, h * grow);
        (el().key(format!("saver-{}", t.id)).absolute((w - pw) / 2.0, (h - ph) / 2.0).size(pw, ph), pw)
    };
    let mut e = base;
    // The last picture stays under the new one until that has faded in.
    let fade = (part * STAY as f32 / 1.5).min(1.0);
    if turn > 0 && fade < 1.0 {
        let last = pick(&titles, turn - 1);
        if last.id != title.id && let Some(art) = pixels(&last.backdrop) { let (place, width) = picture(last, 1.0); e = e.child(stretch::covered(place, art, width)); }
    }
    if let Some(art) = pixels(&title.backdrop) { let (place, width) = picture(title, part); e = e.child(stretch::covered(place, art, width).opacity(fade)); }
    let edge = m.page_x;
    let mut copy = col().gap(m.space_m).max_w(m.px(if m.is_desktop() { 460.0 } else { 760.0 }));
    if !bouncing { copy = copy.child(name(w * 0.3, h * 0.16).0); }
    copy = copy.child(u.metadata(&super::facts(title)));
    if !title.overview.is_empty() { copy = copy.child(u.prose(title.overview.as_str()).color(white.alpha(0.7)).max_lines(4)); }
    let copy = copy.opacity(fade);
    // Another corner each time, so no part of the panel carries text for long.
    let copy = match turn % 4 {
        0 => copy.pin(Some(edge), None, None, Some(edge)),
        1 => copy.items_end().pin(None, Some(edge), Some(edge), None),
        2 => copy.pin(Some(edge), Some(edge), None, None),
        _ => copy.items_end().pin(None, None, Some(edge), Some(edge)),
    };
    // Dark enough not to light a room, or wear out a panel.
    let veil = baked::veil(u.c.art_scrim, (w, h), if bouncing { 0.62 } else { 0.25 });
    e = e.child(stretch::shade(el().absolute(0.0, 0.0).w_full().h_full(), &veil)).child(copy.key("saver-copy"));
    if !bouncing { return e; }
    let (logo, (lw, lh)) = name(w * 0.28, h * 0.16);
    let inset = m.space_l;
    let place = (inset + bounce(time, 60.0, w - lw - 2.0 * inset), inset + bounce(time + 3.0, 45.0, h - lh - 2.0 * inset));
    e.child(el().key("saver-logo").absolute(place.0, place.1).opacity(0.8).child(logo))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn the_logo_stays_on_screen() {
        for second in 0..500 { let x = bounce(f64::from(second), 60.0, 700.0); assert!((0.0..=700.0).contains(&x)); }
        assert_eq!((bounce(5.0, 60.0, 700.0), bounce(10.0, 60.0, 0.0)), (300.0, 0.0));
    }

    #[test]
    fn every_title_gets_its_turn() {
        for count in [1, 7, 10, 70, 80] {
            let titles: Vec<Title> = (0..count).map(|n| Title { id: n.to_string(), ..Title::default() }).collect();
            let titles: Vec<&Title> = titles.iter().collect();
            let shown: HashSet<_> = (0..count * 7).map(|turn| &pick(&titles, turn).id).collect();
            assert_eq!(shown.len(), count);
        }
    }
}
