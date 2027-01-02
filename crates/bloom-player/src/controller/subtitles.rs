//! Subtitles: the menu, files beside the stream, downloads, delay and look.
//!
//! mpv numbers subtitles as it loads them, so a sidecar has a number only once mpv selected it.
//! Only the selected one is loaded; the others wait until they are picked.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use bloom_config::track_preferences::{TrackPick as SavedPick, TrackPreference};
use bloom_models::{DownloadedSubtitle, MediaSource, MediaStream, MediaStreamKind, SubtitleAppearance, SubtitleAppearancePatch};
use bloom_policy::subtitle_style::{self, MpvProperty};
use bloom_policy::tracks::TrackKind;
use serde_json::json;
use url::Url;

use super::title::Part;
use super::{Controller, Timer};
use crate::state::{PlayerEvent, TrackOption};

pub(crate) const MAX_DELAY_MS: i32 = 600_000;
/// Sidecars that are no stream of the file count down from here.
pub(crate) const SIDECAR_BASE: i32 = -1000;
/// Downloads made while watching count down from here.
const DOWNLOAD_BASE: i32 = -2000;
const RELOAD_TIMEOUT: Duration = Duration::from_secs(10);
const DOWNLOAD_LOAD_TIMEOUT: Duration = Duration::from_secs(15);
/// Removing a burned-in subtitle needs a new stream first.
const DOWNLOAD_REPLAN_TIMEOUT: Duration = Duration::from_secs(45);
const NOT_LOADED: &str = "The downloaded subtitle could not be loaded.";
const NOT_SWITCHED: &str = "The server could not switch to the downloaded subtitle.";
const SIZE_NOTICE_MS: u32 = 1500;

#[derive(Default)]
pub(crate) struct Subtitles {
    /// Sidecars offered to mpv, with mpv's number once it has one.
    sids: BTreeMap<i32, Option<i64>>,
    /// To register once playback runs.
    pub pending_externals: Vec<TrackOption>,
    /// The sidecar mpv is loading; its next unknown number is this one's.
    loading: Option<i32>,
    reload: Option<Reload>,
    /// A reload given up on whose copy may still arrive.
    abandoned: Option<Reload>,
    reload_timer: Option<Timer>,
    download: Option<PendingDownload>,
    download_timer: Option<Timer>,
    /// The options below the viewer's own look.
    pub appearance_base: Vec<String>,
    pub applied_appearance: Vec<MpvProperty>,
    /// What covers the picture from below, in percent of its height.
    pub lift: i32,
}

#[derive(Clone, Copy)]
struct Reload { index: i32, old: i64 }

/// A downloaded subtitle that was picked but is not on screen yet. It is saved only then.
struct PendingDownload { index: i32, previous: Option<i32>, preference: Option<TrackPreference> }

/// What became of asking for a subtitle to be loaded again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SubtitleReload {
    /// `SubtitleReloaded` follows.
    Started,
    /// Not loaded yet, so the new text is what loads.
    FreshLoad,
    /// Not now; ask again.
    Deferred,
    /// The selected subtitle is no file of its own.
    Unavailable,
}

fn upsert(options: &mut Vec<TrackOption>, option: TrackOption) {
    match options.iter_mut().find(|known| known.index == option.index) {
        Some(known) => *known = option,
        None => options.push(option),
    }
}

fn origin(url: &Url) -> (&str, Option<&str>, Option<u16>) { (url.scheme(), url.host_str(), url.port_or_known_default()) }

impl Part {
    /// mpv sends the stream's credentials with every request, so while there are any, a subtitle
    /// from another server must not be opened.
    fn allows_sidecar(&self, url: &Url) -> bool {
        let stream = &self.descriptor.stream;
        stream.headers.iter().next().is_none() || stream.url.as_ref().is_some_and(|stream| origin(stream) == origin(url))
    }

    /// Puts downloads back after the stream was replaced. They keep the number the menu knows
    /// them by, whether or not the new stream lists them.
    pub fn restore_downloads(&mut self, requested: Option<i32>) {
        if self.downloads.is_empty() { return; }
        let mut options = self.subtitle_tracks.to_vec();
        for download in &self.downloads {
            let same = |option: &TrackOption| {
                option.index == download.index || (!download.stored_subtitle_id.is_empty() && option.stored_subtitle_id == download.stored_subtitle_id)
            };
            let Some(option) = options.iter_mut().find(|option| same(option)) else {
                options.push(download.clone());
                continue;
            };
            if self.subtitle == Some(option.index) { self.subtitle = Some(download.index); }
            if !option.is_external || option.external_url.is_none() {
                option.is_external = true;
                option.external_url.clone_from(&download.external_url);
                option.requires_replan = false;
            }
            option.index = download.index;
            option.is_downloaded = true;
            if option.title.trim().is_empty() { option.title.clone_from(&download.title); }
        }
        self.subtitle_tracks = Arc::new(options);
        // Loaded beside the new stream, unless that has another subtitle in its picture.
        if requested != self.subtitle && !self.descriptor.stream.subtitle_burned_in && self.downloads.iter().any(|download| Some(download.index) == requested) {
            self.subtitle = requested;
        }
    }
}

impl Controller {
    fn subtitle_option(&self, index: Option<i32>) -> Option<&TrackOption> { self.part()?.subtitle_track(index?) }

    fn selected_subtitle_is_sidecar(&self) -> bool {
        self.subtitle_track().is_some_and(|index| self.subtitles.sids.contains_key(&index) || self.subtitle_option(Some(index)).is_some_and(|option| option.is_external))
    }

    /// The menu's subtitle choice; `None` turns them off.
    pub fn set_subtitle_track(&mut self, index: Option<i32>) {
        if self.subtitle_track() == index { return; }
        // Another pick replaces a download that is still loading.
        self.settle_download(Err(""));
        self.switch_subtitle(index, true);
    }

    fn switch_subtitle(&mut self, index: Option<i32>, save: bool) {
        let previous = self.subtitle_track();
        let Some(part) = self.part_mut().filter(|_| previous != index) else { return };
        part.subtitle = index;
        if let Some(reload) = self.subtitles.reload.take() {
            self.subtitles.abandoned = Some(reload);
            self.subtitles.reload_timer = None;
        }
        // A subtitle without a number in the file cannot be found again in another one.
        let save = save && index.is_none_or(|index| index >= 0);
        if self.is_watching() {
            if self.subtitle_needs_stream(index) {
                if !self.replans.is_in_flight() { self.replans.previous_subtitle = Some(previous); }
                if self.request_track_replan() {
                    if save { self.save_pick(TrackKind::Subtitle, index, previous, true); }
                    self.apply_subtitle_delay();
                    return;
                }
                self.replans.previous_subtitle = None;
            }
            self.show_subtitle(index);
            self.apply_subtitle_delay();
        }
        if save { self.save_pick(TrackKind::Subtitle, index, previous, false); }
    }

    /// Whether only a new stream can show it: one the stream does not carry, or any change away
    /// from one in the picture.
    fn subtitle_needs_stream(&self, index: Option<i32>) -> bool {
        let Some(part) = self.part() else { return false };
        let stream = &part.descriptor.stream;
        self.subtitle_option(index).is_some_and(|option| option.requires_replan)
            || (stream.subtitle_burned_in && index != stream.pinned_subtitle_track_id.trim().parse().ok())
            || (self.replans.is_in_flight() && !stream.carries_source_tracks)
    }

    fn show_subtitle(&mut self, index: Option<i32>) {
        let Some(number) = index else { return self.mpv.set("sid", "no") };
        if let Some(None) = self.subtitles.sids.get(&number) {
            let Some(option) = self.subtitle_option(index).cloned() else { return };
            self.load_sidecar(&option);
        } else if let Some(sid) = self.mpv_subtitle(number) {
            self.subtitles.loading = None;
            self.mpv.set("sid", sid);
        }
    }

    fn mpv_subtitle(&self, index: i32) -> Option<i64> {
        self.subtitles.sids.get(&index).copied().unwrap_or_else(|| self.part().and_then(|part| part.mpv_track(TrackKind::Subtitle, Some(index))))
    }

    fn sub_add(&self, option: &TrackOption, url: &Url) {
        self.mpv.send(vec![json!("sub-add"), json!(url.as_str()), json!("select"), json!(option.title), json!(option.language)]);
    }

    /// Makes mpv fetch and select a sidecar. False when it must not or cannot.
    fn load_sidecar(&mut self, option: &TrackOption) -> bool {
        let Some(url) = option.external_url.as_ref().filter(|_| self.is_watching()) else { return false };
        if !self.part().is_some_and(|part| part.allows_sidecar(url)) {
            log::warn!(target: "bloom.playback", "A subtitle from another server is not opened with this stream's credentials");
            return false;
        }
        if matches!(self.subtitles.sids.get(&option.index), Some(Some(_))) { return true; }
        self.subtitles.sids.insert(option.index, None);
        self.subtitles.loading = Some(option.index);
        if self.subtitles.download.as_ref().is_some_and(|download| download.index == option.index) { self.arm_download_timeout(DOWNLOAD_LOAD_TIMEOUT); }
        self.sub_add(option, url);
        true
    }

    /// Adds a subtitle file and shows it.
    pub fn add_external_subtitle(&mut self, url: Url, title: &str, language: &str) {
        if !self.is_watching() { return; }
        let count = i32::try_from(self.subtitles.sids.len()).unwrap_or(0);
        let option = TrackOption {
            index: SIDECAR_BASE - count,
            title: if title.trim().is_empty() { "External subtitle".into() } else { title.trim().into() },
            language: language.trim().into(),
            is_external: true,
            external_url: Some(url),
            ..TrackOption::default()
        };
        let Some(part) = self.part_mut() else { return };
        upsert(Arc::make_mut(&mut part.subtitle_tracks), option.clone());
        self.load_sidecar(&option);
    }

    /// Finds the sidecars of the active part; they are offered to mpv once playback runs.
    pub fn queue_external_subtitles(&mut self) {
        let tracks = self.part().map(|part| part.subtitle_tracks.clone()).unwrap_or_default();
        self.subtitles.pending_externals = tracks.iter().filter(|track| track.is_external && track.external_url.is_some()).cloned().collect();
        self.apply_pending_external_subtitles();
    }

    pub fn apply_pending_external_subtitles(&mut self) {
        if !self.is_watching() { return; }
        let selected = self.subtitle_track();
        let pending = std::mem::take(&mut self.subtitles.pending_externals);
        for option in &pending {
            let allowed = option.external_url.as_ref().is_some_and(|url| self.part().is_some_and(|part| part.allows_sidecar(url)));
            if allowed && Some(option.index) != selected { self.subtitles.sids.entry(option.index).or_insert(None); }
        }
        if let Some(option) = pending.iter().find(|option| Some(option.index) == selected) { self.load_sidecar(option); }
    }

    /// The stream or part is another one: mpv forgot every sidecar. `fresh_load` says that the
    /// same file's subtitles load again by themselves.
    pub fn clear_external_subtitles(&mut self, fresh_load: bool) {
        self.subtitles.abandoned = None;
        self.subtitles.reload_timer = None;
        let was_reloading = self.subtitles.reload.take().is_some();
        self.subtitles.sids.clear();
        self.subtitles.loading = None;
        if was_reloading && fresh_load { self.emit(PlayerEvent::SubtitleReloaded { ok: true }); }
    }

    pub fn end_subtitles(&mut self) {
        self.clear_external_subtitles(false);
        self.settle_download(Err(""));
        self.subtitles.pending_externals.clear();
    }

    // --- What mpv shows ---

    pub fn mpv_subtitle_track_changed(&mut self, sid: Option<i64>) {
        if self.play.as_ref().is_none_or(|play| !play.has_begun) { return; }
        let is_unknown = |c: &Self, sid: i64| {
            !c.subtitles.sids.values().any(|&known| known == Some(sid)) && c.part().is_none_or(|part| part.source_track(TrackKind::Subtitle, sid).is_none())
        };
        if let Some(reload) = self.subtitles.reload {
            // The old copy stays selected until the new one arrives; "off" in between is noise.
            let Some(sid) = sid.filter(|&sid| sid != reload.old) else { return };
            if is_unknown(self, sid) { return self.finish_reload(reload, sid); }
            // Another known track wins.
            self.subtitles.abandoned = self.subtitles.reload.take();
            self.subtitles.reload_timer = None;
        } else if let (Some(_), Some(sid)) = (self.subtitles.abandoned, sid)
            && is_unknown(self, sid)
            && self.subtitles.loading.is_none()
        {
            // The copy given up on came after all.
            self.subtitles.abandoned = None;
            self.command_remove(sid);
            match self.subtitle_track().and_then(|index| self.mpv_subtitle(index)) {
                Some(selected) => self.mpv.set("sid", selected),
                None => self.mpv.set("sid", "no"),
            }
            return;
        }
        let cycled = std::mem::take(&mut self.track_writes.subtitle_cycled);
        if let Some(sid) = sid {
            let mut known = self.subtitles.sids.iter().find(|(_, known)| **known == Some(sid)).map(|(&index, _)| index);
            let mut newly_loaded = false;
            if known.is_none() && is_unknown(self, sid) && let Some(loading) = self.subtitles.loading {
                self.subtitles.sids.insert(loading, Some(sid));
                known = Some(loading);
                newly_loaded = true;
            }
            if let Some(index) = known {
                if let Some(part) = self.part_mut() { part.subtitle = Some(index); }
                if self.subtitles.loading == Some(index) {
                    self.subtitles.loading = None;
                    self.mpv.set("sid", sid);
                }
                self.apply_subtitle_delay();
                if self.subtitles.download.as_ref().is_some_and(|download| download.index == index) { self.settle_download(Ok(())); }
                if newly_loaded { self.emit(PlayerEvent::ExternalSubtitleLoaded { index }); }
                return;
            }
        }
        let index = match sid {
            None => None,
            Some(sid) => {
                let index = self.part().and_then(|part| part.source_track(TrackKind::Subtitle, sid));
                if index.is_none() { return; }
                index
            }
        };
        let previous = self.subtitle_track();
        if let Some(part) = self.part_mut() { part.subtitle = index; }
        if cycled { self.save_pick(TrackKind::Subtitle, index, previous, false); }
        if previous != index { self.apply_subtitle_delay(); }
    }

    fn command_remove(&self, sid: i64) { self.mpv.send(vec![json!("sub-remove"), json!(sid)]); }

    // --- Loading a re-timed file again ---

    /// Loads the selected sidecar again, after the server changed its timing.
    pub fn reload_selected_subtitle(&mut self) -> SubtitleReload {
        let index = self.subtitle_track();
        let Some(option) = self.subtitle_option(index).filter(|option| option.is_external).cloned() else { return SubtitleReload::Unavailable };
        let Some(url) = &option.external_url else { return SubtitleReload::Unavailable };
        if self.subtitles.reload.is_some() { return SubtitleReload::Deferred; }
        // Not loaded, or dropped by a new stream that loads it again: mpv fetches it then.
        let Some(Some(old)) = self.subtitles.sids.get(&option.index).copied() else { return SubtitleReload::FreshLoad };
        if !self.state().has_started() { return SubtitleReload::Deferred; }
        if !self.part().is_some_and(|part| part.allows_sidecar(url)) { return SubtitleReload::Unavailable; }
        self.start_reload(&option, old);
        SubtitleReload::Started
    }

    /// The new copy comes selected and the old one goes once it is there, so the subtitles never
    /// disappear.
    fn start_reload(&mut self, option: &TrackOption, old: i64) {
        let Some(url) = &option.external_url else { return };
        self.subtitles.reload = Some(Reload { index: option.index, old });
        self.subtitles.abandoned = None;
        self.subtitles.reload_timer = Some(self.after(RELOAD_TIMEOUT, |c| {
            // The old copy is still loaded: keep it.
            let Some(reload) = c.subtitles.reload.take() else { return };
            c.subtitles.abandoned = Some(reload);
            if c.subtitle_track() == Some(reload.index) && c.subtitles.sids.get(&reload.index) == Some(&Some(reload.old)) { c.mpv.set("sid", reload.old); }
            if c.subtitles.download.as_ref().is_some_and(|download| download.index == reload.index) { c.settle_download(Err(NOT_LOADED)); }
            c.emit(PlayerEvent::SubtitleReloaded { ok: false });
        }));
        self.sub_add(option, url);
    }

    fn finish_reload(&mut self, reload: Reload, sid: i64) {
        self.subtitles.reload = None;
        self.subtitles.reload_timer = None;
        self.subtitles.sids.insert(reload.index, Some(sid));
        self.command_remove(reload.old);
        if self.subtitles.download.as_ref().is_some_and(|download| download.index == reload.index) { self.settle_download(Ok(())); }
        self.emit(PlayerEvent::SubtitleReloaded { ok: true });
    }

    // --- Downloads ---

    /// Adds a subtitle downloaded while watching and, with `select`, shows it. Whether that
    /// worked comes as an event.
    pub fn add_downloaded_subtitle(&mut self, subtitle: DownloadedSubtitle, select: bool) {
        let Some(url) = subtitle.url.clone().filter(|_| self.is_watching()) else { return };
        let Some(part) = self.part() else { return };
        let allowed = part.allows_sidecar(&url);
        // A stream of the file keeps its number there.
        let index = subtitle.source_index.filter(|&index| index >= 0).unwrap_or_else(|| self.free_download_index());
        let option = TrackOption {
            index,
            title: if subtitle.title.trim().is_empty() { "Downloaded subtitle".into() } else { subtitle.title.trim().into() },
            language: subtitle.language.clone(),
            codec: if subtitle.codec.is_empty() { subtitle.format.clone() } else { subtitle.codec.clone() },
            is_forced: subtitle.is_forced,
            is_hearing_impaired: subtitle.is_hearing_impaired,
            is_external: true,
            external_url: Some(url),
            is_downloaded: true,
            stored_subtitle_id: subtitle.stored_id.clone(),
            sync_key: subtitle.sync_key.clone(),
            ..TrackOption::default()
        };
        if !allowed {
            self.emit(PlayerEvent::DownloadedSubtitleFailed { index, message: NOT_LOADED.into() });
            return;
        }
        // The server saved it over a copy mpv holds already: that one is stale. A copy on screen
        // is replaced without a gap, any other is forgotten.
        let loaded = self.subtitles.sids.get(&index).copied().flatten();
        let reload_selected = loaded.is_some() && self.subtitle_track() == Some(index) && self.subtitles.reload.is_none();
        if let Some(sid) = loaded.filter(|_| !reload_selected) { self.command_remove(sid); }
        if !reload_selected { self.subtitles.sids.insert(index, None); }
        if let Some(part) = self.part_mut() {
            if subtitle.source_index.is_some_and(|index| index >= 0) { list_stream(&mut part.source, &subtitle, &option); }
            upsert(Arc::make_mut(&mut part.subtitle_tracks), option.clone());
            upsert(&mut part.downloads, option.clone());
        }
        if let Some(old) = loaded.filter(|_| reload_selected) { self.start_reload(&option, old); }
        if !select { return; }
        self.settle_download(Err(""));
        let is_stream = subtitle.source_index.is_some_and(|index| index >= 0);
        self.subtitles.download = Some(PendingDownload {
            index,
            previous: self.subtitle_track(),
            // Nothing in the file to point at: later files are searched for its language and kind.
            preference: (!is_stream).then(|| TrackPreference {
                pick: SavedPick::Explicit(None),
                language: subtitle.language.clone(),
                hearing_impaired: subtitle.is_hearing_impaired,
                ..TrackPreference::default()
            }),
        });
        self.subtitles.download_timer = None;
        if self.subtitle_track() != Some(index) {
            self.switch_subtitle(Some(index), false);
        } else if !reload_selected {
            self.load_sidecar(&option);
        }
        // Without a load under way, a new stream has to drop a burned-in subtitle first.
        if self.subtitles.download.is_some() && self.subtitles.download_timer.is_none() { self.arm_download_timeout(DOWNLOAD_REPLAN_TIMEOUT); }
    }

    fn free_download_index(&self) -> i32 {
        let used = |index: i32| self.play.iter().flat_map(|play| &play.parts).any(|part| part.downloads.iter().any(|known| known.index == index) || part.subtitle_track(index).is_some());
        (i32::MIN..=DOWNLOAD_BASE).rev().find(|&index| !used(index)).unwrap_or(DOWNLOAD_BASE)
    }

    fn arm_download_timeout(&mut self, timeout: Duration) {
        self.subtitles.download_timer = Some(self.after(timeout, |c| c.settle_download(Err(NOT_LOADED))));
    }

    /// The picked download is on screen, or never will be. An empty message means that the viewer
    /// moved on.
    fn settle_download(&mut self, result: Result<(), &str>) {
        self.subtitles.download_timer = None;
        let Some(download) = self.subtitles.download.take() else { return };
        let index = download.index;
        if let Err(message) = result {
            if !message.is_empty() && self.subtitle_track() == Some(index) && let Some(part) = self.part_mut() { part.subtitle = download.previous; }
            self.emit(PlayerEvent::DownloadedSubtitleFailed { index, message: message.to_owned() });
            return;
        }
        if self.subtitle_track() == Some(index) {
            match download.preference {
                None => self.save_pick(TrackKind::Subtitle, Some(index), download.previous, false),
                Some(preference) => self.save_subtitle_preference(preference),
            }
        }
        self.emit(PlayerEvent::DownloadedSubtitleLoaded { index });
    }

    /// After a new stream: the server may have kept another subtitle.
    pub fn check_pending_download(&mut self) {
        if self.subtitles.download.as_ref().is_some_and(|download| self.subtitle_track() != Some(download.index)) { self.settle_download(Err(NOT_SWITCHED)); }
    }

    pub fn subtitle_streams(&self) -> Vec<MediaStream> { self.part().map(|part| part.source.subtitle_streams().cloned().collect()).unwrap_or_default() }

    // --- Delay ---

    /// A re-timed subtitle has its own delay; the season's applies to the rest.
    fn delay_key(&self) -> Option<&str> {
        let option = self.subtitle_option(self.subtitle_track()).filter(|option| option.is_external)?;
        Some(option.sync_key.as_str()).filter(|key| self.play.as_ref().is_some_and(|play| play.delay_overrides.contains_key(*key)))
    }

    pub fn subtitle_delay(&self) -> i32 {
        let Some(play) = &self.play else { return 0 };
        self.delay_key().and_then(|key| play.delay_overrides.get(key).copied()).unwrap_or(play.subtitle_delay_ms)
    }

    pub fn set_subtitle_delay(&mut self, delay_ms: i32) {
        let delay_ms = delay_ms.clamp(-MAX_DELAY_MS, MAX_DELAY_MS);
        let key = self.delay_key().map(str::to_owned);
        let Some(play) = &mut self.play else { return };
        if let Some(key) = key {
            if play.delay_overrides.insert(key.clone(), delay_ms) != Some(delay_ms) { self.save_delay_override(&key, Some(delay_ms)); }
        } else if std::mem::replace(&mut play.subtitle_delay_ms, delay_ms) != delay_ms && play.content.saves_subtitle_delay() {
            self.edit_preferences(|preferences| preferences.subtitle_delay_ms = delay_ms);
        }
        self.apply_subtitle_delay();
    }

    /// The delay of one re-timed subtitle; `None` gives it the season's again.
    pub fn set_delay_override(&mut self, sync_key: &str, delay_ms: Option<i32>) {
        if sync_key.is_empty() { return; }
        let delay_ms = delay_ms.map(|delay| delay.clamp(-MAX_DELAY_MS, MAX_DELAY_MS));
        let before = self.subtitle_delay();
        let Some(play) = &mut self.play else { return };
        let old = match delay_ms {
            Some(delay) => play.delay_overrides.insert(sync_key.to_owned(), delay),
            None => play.delay_overrides.remove(sync_key),
        };
        if old == delay_ms { return; }
        self.save_delay_override(sync_key, delay_ms);
        if self.subtitle_delay() != before { self.apply_subtitle_delay(); }
    }

    fn save_delay_override(&self, sync_key: &str, delay_ms: Option<i32>) {
        if self.content().saves_subtitle_delay() { self.edit_preferences(|preferences| preferences.set_delay_override(sync_key, delay_ms)); }
    }

    pub fn apply_subtitle_delay(&self) {
        if !self.state().is_running() { return; }
        let mut delay = f64::from(self.subtitle_delay()) / 1000.0;
        // A sidecar follows the file's clock, which a server stream may have started late.
        if self.selected_subtitle_is_sidecar() { delay -= self.part().map_or(0.0, Part::timeline_offset); }
        self.mpv.set("sub-delay", delay);
    }

    // --- Look ---

    pub fn apply_subtitle_appearance(&mut self) {
        if !self.mpv.is_running() { return; }
        let wanted = subtitle_style::lifted(subtitle_style::mpv_properties(&self.config.subtitle_appearance(), &self.subtitles.appearance_base), self.subtitles.lift);
        for (name, value) in subtitle_style::changed_properties(&self.subtitles.applied_appearance, &wanted) { self.mpv.set(name, value); }
        self.subtitles.applied_appearance = wanted;
    }

    pub fn lift_subtitles(&mut self, percent: i32) {
        self.subtitles.lift = percent;
        self.apply_subtitle_appearance();
    }

    pub fn adjust_subtitle_size(&mut self, steps: i32) {
        let limits = SubtitleAppearance::SIZE_PERCENT;
        let before = self.config.subtitle_appearance().size_percent;
        self.set_subtitle_size(before + steps * limits.step);
        let size = self.config.subtitle_appearance().size_percent;
        let at_limit = match steps {
            _ if size != before => "",
            1.. if size >= limits.max => " (largest)",
            ..=-1 if size <= limits.min => " (smallest)",
            _ => return,
        };
        self.mpv.show_osd(&format!("Subtitle size {size}%{at_limit}"), SIZE_NOTICE_MS);
    }

    pub fn reset_subtitle_size(&mut self) {
        let before = self.config.subtitle_appearance().size_percent;
        self.set_subtitle_size(SubtitleAppearance::default().size_percent);
        let size = self.config.subtitle_appearance().size_percent;
        if size != before { self.mpv.show_osd(&format!("Subtitle size {size}%"), SIZE_NOTICE_MS); }
    }

    fn set_subtitle_size(&self, percent: i32) {
        self.config.edit_subtitle_appearance(&SubtitleAppearancePatch { size_percent: Some(SubtitleAppearance::SIZE_PERCENT.snap(percent)), ..SubtitleAppearancePatch::default() });
    }
}

/// Lists a download among the file's streams, so that a pick of it is remembered by what it is.
fn list_stream(source: &mut MediaSource, subtitle: &DownloadedSubtitle, option: &TrackOption) {
    let stream = MediaStream {
        index: option.index,
        kind: MediaStreamKind::Subtitle,
        codec: subtitle.codec.clone(),
        language: subtitle.language.clone(),
        title: subtitle.stream_title.clone(),
        display_title: option.title.clone(),
        is_forced: subtitle.is_forced,
        is_hearing_impaired: subtitle.is_hearing_impaired,
        is_external: true,
        ..MediaStream::default()
    };
    match source.media_streams.iter_mut().find(|known| known.kind == MediaStreamKind::Subtitle && known.index == option.index) {
        Some(known) => *known = stream,
        None => source.media_streams.push(stream),
    }
}
