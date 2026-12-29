//! What to pick before playback: the file, its audio and its subtitles.

use crate::app::Bloom;
use crate::icons;
use crate::library::{Media, Target, Track, minutes};
use crate::media::Stream;
use crate::screens::actions::{self, From};
use crate::ui::menu::{At, Item, Menu};
use bloom_config::config::VersionPreference;
use rune::Tx;

fn versions(app: &Bloom, what: Target) -> usize { app.library.media(what).map_or(0, |media| media.versions.len()) }

/// There is something to pick for this title or episode.
pub fn any(app: &Bloom, what: Target) -> bool {
    versions(app, what) > 1 || app.library.media(what).is_some_and(|media| media.versions.iter().any(|version| !version.audio.is_empty() || !version.subtitles.is_empty()))
}

/// The settings ask for it, there is a choice, and nobody made it on the page.
pub fn must_ask(app: &Bloom, what: Target) -> bool {
    app.config.version_preference() == VersionPreference::Ask && versions(app, what) > 1 && app.library.choice(what).is_none_or(|choice| choice.version.is_none())
}

/// Which file to play, right before playback. Back plays nothing.
pub fn question(app: &Bloom, what: Target, from: From) -> Menu {
    let opener = app.focused.clone();
    let best = app.library.picked(what, app.config.version_preference()).map(|picked| picked.at);
    let items = app.library.media(what).map(|media: &Media| &media.versions[..]).unwrap_or_default().iter().enumerate().map(|(at, version)| {
        Item::new(version.name.as_str(), move |s: &mut Bloom, tx: &mut Tx| actions::start(s, what, from, Some(at), tx)).detail(version.detail.as_str()).checked(best == Some(at))
    }).collect();
    Menu { title: "Which version?".into(), at: At::Below(opener.clone()), items, opener }
}

/// "Japanese · English": what plays now.
pub fn summary(app: &Bloom, what: Target) -> String {
    let Some(picked) = app.library.picked(what, app.config.version_preference()) else { return String::new() };
    let name = |stream: Option<&Stream>, none: &str| stream.map_or_else(|| none.to_owned(), |stream| stream.track.name.clone());
    format!("{} · {}", name(picked.version.audio.get(picked.audio), "No audio"), name(picked.subtitle.and_then(|at| picked.version.subtitles.get(at)), "No subtitles"))
}

/// Version, audio and subtitles with what is chosen. Each opens its own list.
pub fn menu(app: &Bloom, what: Target, opener: &str) -> Menu {
    let mut items = Vec::new();
    if let Some(picked) = app.library.picked(what, app.config.version_preference()) {
        let version = picked.version;
        let mut add = |title: &str, now: String, icon, list: fn(&Bloom, Target, &str) -> Menu| {
            let opener = opener.to_owned();
            items.push(Item::new(title, move |s: &mut Bloom, tx: &mut Tx| { let menu = list(s, what, &opener); s.open_menu(menu, tx); }).detail(now).icon(icon));
        };
        if versions(app, what) > 1 { add("Version", version.name.clone(), icons::HD, version_menu); }
        if let Some(stream) = version.audio.get(picked.audio) { add("Audio", label(&stream.track), icons::AUDIOTRACK, audio_menu); }
        if !version.subtitles.is_empty() { add("Subtitles", picked.subtitle.map_or_else(|| "Off".into(), |at| label(&version.subtitles[at].track)), icons::SUBTITLES, subtitle_menu); }
    }
    Menu { title: "Audio and subtitles".into(), at: At::Below(opener.to_owned()), items, opener: opener.to_owned() }
}

fn label(track: &Track) -> String { if track.detail.is_empty() { track.name.clone() } else { format!("{} · {}", track.name, track.detail) } }

fn version_menu(app: &Bloom, what: Target, opener: &str) -> Menu {
    let now = app.library.picked(what, app.config.version_preference()).map(|picked| picked.at);
    let items = app.library.media(what).map(|media| &media.versions[..]).unwrap_or_default().iter().enumerate().map(|(at, version)| {
        let name = version.name.clone();
        Item::new(version.name.as_str(), move |s: &mut Bloom, tx: &mut Tx| actions::set_version(s, what, Some(name.clone()), tx)).detail(version.detail.as_str()).checked(now == Some(at))
    }).collect();
    Menu { title: "Version".into(), at: At::Below(opener.to_owned()), items, opener: opener.to_owned() }
}

fn audio_menu(app: &Bloom, what: Target, opener: &str) -> Menu {
    let items = app.library.picked(what, app.config.version_preference()).map(|picked| picked.version.audio.iter().enumerate().map(|(at, Stream { track, .. })| {
        let wanted = track.clone();
        Item::new(track.name.as_str(), move |s: &mut Bloom, tx: &mut Tx| actions::set_audio(s, what, wanted.clone(), tx)).detail(track.detail.as_str()).checked(picked.audio == at)
    }).collect()).unwrap_or_default();
    Menu { title: "Audio".into(), at: At::Below(opener.to_owned()), items, opener: opener.to_owned() }
}

fn subtitle_menu(app: &Bloom, what: Target, opener: &str) -> Menu {
    let items = app.library.picked(what, app.config.version_preference()).map(|picked| {
        std::iter::once(Item::new("Off", move |s: &mut Bloom, tx: &mut Tx| actions::set_subtitle(s, what, None, tx)).checked(picked.subtitle.is_none()))
            .chain(picked.version.subtitles.iter().enumerate().map(|(at, Stream { track, .. })| {
                let wanted = track.clone();
                Item::new(track.name.as_str(), move |s: &mut Bloom, tx: &mut Tx| actions::set_subtitle(s, what, Some(wanted.clone()), tx)).detail(track.detail.as_str()).checked(picked.subtitle == Some(at))
            })).collect()
    }).unwrap_or_default();
    Menu { title: "Subtitles".into(), at: At::Below(opener.to_owned()), items, opener: opener.to_owned() }
}

/// "1h 24m left"; empty before anything was watched.
pub fn left(length: &str, progress: f32) -> String {
    let Some(total) = minutes(length).filter(|_| progress > 0.0) else { return String::new() };
    match ((total as f32 * (1.0 - progress)).ceil() as u32).max(1) { n if n >= 60 => format!("{}h {:02}m left", n / 60, n % 60), n => format!("{n} min left") }
}

/// "Ends at 21:45", if it played on from here now.
pub fn ends(length: &str, progress: f32) -> String {
    let Some(total) = minutes(length) else { return String::new() };
    let left = jiff::SignedDuration::from_secs((f64::from(total) * 60.0 * f64::from(1.0 - progress)) as i64);
    jiff::Zoned::now().checked_add(left).map_or_else(|_| String::new(), |end| format!("Ends at {}", crate::clock::text(end.hour(), end.minute())))
}
