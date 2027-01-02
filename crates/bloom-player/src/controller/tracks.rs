//! Choosing tracks, and remembering the choice here and on the server.

use std::collections::HashMap;
use std::time::Duration;

use bloom_config::config::TrackSelection;
use bloom_config::Config;
use bloom_config::track_preferences::{TitleKind, TitlePreferences, TrackPreferences, TrackPick as SavedPick, TrackPreference};
use bloom_models::MediaSource;
use bloom_models::provider::{TrackPreferenceKind, TrackPreferenceWrite};
use bloom_policy::tracks::{DefaultTrack, PickedTrack, ResolvedTracks, TrackKind, TrackOverride, TrackPick, TrackPicks, TrackRequest, resolve_tracks};

use super::{Controller, Timer};

/// Stepping through a menu must not send every stop.
const WRITE_DELAY: Duration = Duration::from_millis(1500);

#[derive(Default)]
pub(crate) struct TrackWrites {
    pending: Vec<PendingWrite>,
    timer: Option<Timer>,
    /// What each server scope was last told, to correct it when a pick is undone.
    sent: HashMap<(String, TrackKind, String), Option<i32>>,
    /// Picks that still wait for a new stream, by track kind.
    held: HashMap<TrackKind, HeldPick>,
    /// The next track change mpv reports was asked for by the viewer.
    pub audio_cycled: bool,
    pub subtitle_cycled: bool,
}

struct PendingWrite { write: TrackPreferenceWrite, kind: TrackKind, awaits_stream: bool }

struct HeldPick { index: Option<i32>, replaced: Vec<Replaced> }

/// What a held pick replaced, so that a refusal brings it back.
struct Replaced { index: Option<i32>, preference: TrackPreference, write: Option<PendingWrite> }

/// Tracks the caller of a request already decided on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TrackOverrides { pub audio: TrackOverride, pub subtitle: TrackOverride }

pub(crate) fn saved_pick(preference: &TrackPreference) -> TrackPick {
    match preference.pick {
        SavedPick::Unset => TrackPick::Unset,
        SavedPick::Off => TrackPick::Off,
        SavedPick::Explicit(stream_index) => TrackPick::Track(PickedTrack {
            stream_index,
            language: preference.language.clone(),
            title: preference.title.clone(),
            codec: preference.codec.clone(),
            channels: preference.channels.and_then(|channels| i32::try_from(channels).ok()).unwrap_or(0),
            forced: preference.forced_only,
            hearing_impaired: preference.hearing_impaired,
        }),
    }
}

pub(crate) fn preference_of(pick: TrackPick) -> TrackPreference {
    match pick {
        TrackPick::Unset => TrackPreference::default(),
        TrackPick::Off => TrackPreference { pick: SavedPick::Off, ..TrackPreference::default() },
        TrackPick::Track(track) => TrackPreference {
            pick: SavedPick::Explicit(track.stream_index),
            language: track.language,
            forced_only: track.forced,
            hearing_impaired: track.hearing_impaired,
            title: track.title,
            codec: track.codec,
            channels: u32::try_from(track.channels).ok().filter(|&channels| channels > 0),
            ..TrackPreference::default()
        },
    }
}

fn picks(preferences: &TitlePreferences) -> TrackPicks { TrackPicks { audio: saved_pick(&preferences.audio), subtitle: saved_pick(&preferences.subtitle) } }

fn slot(preferences: &mut TitlePreferences, kind: TrackKind) -> &mut TrackPreference {
    match kind { TrackKind::Audio => &mut preferences.audio, TrackKind::Subtitle => &mut preferences.subtitle }
}

fn write_kind(kind: TrackKind) -> TrackPreferenceKind {
    match kind { TrackKind::Audio => TrackPreferenceKind::Audio, TrackKind::Subtitle => TrackPreferenceKind::Subtitle }
}

/// The season's or movie's own choices, with what another season adds where it has none.
pub(crate) fn preferences_with_carry(saved: &TrackPreferences, kind: TitleKind, id: &str, carry_season: &str) -> TitlePreferences {
    let mut own = saved.get(kind, id);
    if kind == TitleKind::Movie || id.is_empty() || carry_season.is_empty() || carry_season == id { return own; }
    // Only a pick carries over; what Bloom chose by itself was never saved.
    let carried = saved.get(TitleKind::Season, carry_season);
    if own.audio.pick == SavedPick::Unset { own.audio = carried.audio; }
    if own.subtitle.pick == SavedPick::Unset { own.subtitle = carried.subtitle; }
    own
}

/// The tracks a file starts with.
pub(crate) fn resolve(config: &Config, source: &MediaSource, preferences: &TitlePreferences, overrides: TrackOverrides) -> ResolvedTracks {
        let default = |choice: TrackSelection| match choice {
            TrackSelection::ServerDefault => DefaultTrack::Server,
            TrackSelection::FileDefault => DefaultTrack::File,
            TrackSelection::Off => DefaultTrack::Off,
            TrackSelection::Forced => DefaultTrack::Forced,
            TrackSelection::Language(language) => DefaultTrack::Language(language),
        };
        resolve_tracks(source, &TrackRequest {
            picks: picks(preferences),
            default_audio: default(config.default_audio_track()),
            default_subtitle: default(config.default_subtitle_track()),
            audio_override: overrides.audio,
            subtitle_override: overrides.subtitle,
            ignore_server_preferences: !config.use_server_track_preferences(),
        })
}

impl Controller {
    /// The menu's audio choice.
    pub fn set_audio_track(&mut self, index: Option<i32>) {
        let previous = self.audio_track();
        let Some(part) = self.part_mut().filter(|_| previous != index) else { return };
        part.audio = index;
        self.plan_for_new_track();
        let mut awaits_stream = false;
        if self.is_watching() {
            let Some(part) = self.part() else { return };
            let stream = &part.descriptor.stream;
            // While a stream is being replaced, even the old stream's track needs a new one.
            let needs_stream = stream.pins_audio_track
                && index.is_some()
                && (index != stream.pinned_audio_track_id.trim().parse().ok() || self.replans.is_in_flight());
            if needs_stream {
                if !self.replans.is_in_flight() { self.replans.previous_audio = Some(previous); }
                awaits_stream = self.request_track_replan();
            }
            if !awaits_stream {
                // Settled here: a refusal of an earlier change must not undo it.
                self.replans.previous_audio = None;
                self.apply_audio_plan();
                match (index, self.mpv_audio_track()) {
                    (Some(_), Some(track)) => self.mpv.set("aid", track),
                    (Some(_), None) => {}
                    (None, _) => self.mpv.set("aid", "auto"),
                }
            }
        }
        self.save_pick(TrackKind::Audio, index, previous, awaits_stream);
    }

    pub fn cycle_audio_track(&mut self) {
        if !self.is_watching() { return; }
        self.track_writes.audio_cycled = true;
        self.mpv.command(&["cycle", "audio"]);
    }

    pub fn cycle_subtitle_track(&mut self) {
        if !self.is_watching() { return; }
        self.track_writes.subtitle_cycled = true;
        self.mpv.command(&["cycle", "sub"]);
    }

    pub fn mpv_audio_track_changed(&mut self, track: Option<i64>) {
        if self.audio_is_reopening() || self.play.as_ref().is_none_or(|play| !play.has_begun) { return; }
        let cycled = std::mem::take(&mut self.track_writes.audio_cycled);
        let Some(part) = self.part_mut() else { return };
        let Some(index) = track.and_then(|track| part.source_track(TrackKind::Audio, track)) else { return };
        if part.audio != Some(index) {
            let previous = part.audio.replace(index);
            self.plan_for_new_track();
            self.apply_audio_plan();
            if cycled { self.save_pick(TrackKind::Audio, Some(index), previous, false); }
        } else if cycled {
            self.save_pick(TrackKind::Audio, Some(index), Some(index), false);
        }
    }

    // --- Remembering ---

    /// Where the server keeps the choice: one per series, or per movie.
    fn write_scope(&self) -> Option<String> {
        self.preference_scope().map(|(kind, id)| if kind == TitleKind::Season { self.play.as_ref().map(|play| play.series_id.clone()).unwrap_or_default() } else { id })
    }

    fn active_source(&self) -> MediaSource { self.part().map(|part| part.source.clone()).unwrap_or_default() }

    /// Remembers what the viewer picked. A pick that needs a new stream first goes to the server
    /// only once that stream arrived.
    pub fn save_pick(&mut self, kind: TrackKind, index: Option<i32>, previous: Option<i32>, awaits_stream: bool) {
        if !self.content().saves_track_picks() { return; }
        let (Some((title, id)), Some(content)) = (self.preference_scope(), self.write_scope()) else { return };
        if !awaits_stream {
            self.track_writes.held.remove(&kind);
        } else if self.track_writes.held.get(&kind).is_none_or(|held| held.index != index) {
            let mut saved = self.track_preferences.get(title, &id);
            let write = self.take_pending_write(kind, &content);
            let mut replaced = vec![Replaced { index: previous, preference: std::mem::take(slot(&mut saved, kind)), write }];
            if let Some(held) = self.track_writes.held.remove(&kind) { replaced.extend(held.replaced); }
            self.track_writes.held.insert(kind, HeldPick { index, replaced });
        }
        let source = self.active_source();
        let preference = preference_of(TrackPick::new(&source, kind, index));
        self.edit_preferences(|preferences| *slot(preferences, kind) = preference);
        self.write_soon(kind, &content, source, index, awaits_stream);
    }

    /// Saves a pick that is no stream of the file: it is found again by language and kind.
    pub fn save_subtitle_preference(&mut self, preference: TrackPreference) {
        if !self.content().saves_track_picks() { return; }
        let Some(content) = self.write_scope() else { return };
        self.track_writes.held.remove(&TrackKind::Subtitle);
        self.cancel_write(TrackKind::Subtitle, &content);
        self.edit_preferences(|preferences| preferences.subtitle = preference);
    }

    /// The server refused a pick, and `playing` goes on: so does the choice behind it.
    pub fn undo_pick(&mut self, kind: TrackKind, playing: Option<i32>) {
        if !self.content().saves_track_picks() { return; }
        let Some(content) = self.write_scope() else { return };
        let Some(mut held) = self.track_writes.held.remove(&kind) else { return };
        self.cancel_write(kind, &content);
        let restored = if let Some(position) = held.replaced.iter().position(|replaced| replaced.index == playing) {
            let replaced = held.replaced.swap_remove(position);
            if let Some(write) = replaced.write {
                self.edit_preferences(|preferences| *slot(preferences, kind) = replaced.preference);
                self.track_writes.pending.push(PendingWrite { awaits_stream: false, ..write });
                self.arm_write_timer();
                return;
            }
            replaced.preference
        } else if playing.is_some_and(|index| index >= 0) || (kind == TrackKind::Subtitle && playing.is_none()) {
            // The server chose another track than asked for; that one plays now.
            preference_of(TrackPick::new(&self.active_source(), kind, playing))
        } else {
            held.replaced.into_iter().next().map(|replaced| replaced.preference).unwrap_or_default()
        };
        let is_choice = restored.pick != SavedPick::Unset;
        self.edit_preferences(|preferences| *slot(preferences, kind) = restored);
        // A server that was told the undone pick must hear about this one.
        let key = self.api.track_preference_identity().map(|identity| (identity, kind, content.clone()));
        let sent = key.and_then(|key| self.track_writes.sent.get(&key).copied());
        if is_choice && sent.is_some_and(|sent| sent != playing) { self.write_soon(kind, &content, self.active_source(), playing, false); }
    }

    /// The server answered with other tracks than the held picks asked for.
    pub fn undo_ungranted_picks(&mut self, asked_audio: Option<i32>, asked_subtitle: Option<i32>) {
        for (kind, asked, playing) in [(TrackKind::Audio, asked_audio, self.audio_track()), (TrackKind::Subtitle, asked_subtitle, self.subtitle_track())] {
            if playing != asked && self.track_writes.held.get(&kind).is_some_and(|held| held.index == asked) { self.undo_pick(kind, playing); }
        }
    }

    /// Every stream change was answered: the held picks play.
    pub fn release_held_picks(&mut self) {
        if self.replans.is_in_flight() { return; }
        self.track_writes.held.clear();
        let mut released = false;
        for write in &mut self.track_writes.pending { released |= std::mem::take(&mut write.awaits_stream); }
        if released { self.arm_write_timer(); }
    }

    /// Playback ended before the server answered: it never confirmed those picks.
    pub fn drop_held_picks(&mut self) {
        self.track_writes.held.clear();
        self.track_writes.pending.retain(|write| !write.awaits_stream);
    }

    fn take_pending_write(&mut self, kind: TrackKind, content: &str) -> Option<PendingWrite> {
        let position = self.track_writes.pending.iter().position(|pending| pending.kind == kind && pending.write.content_id == content)?;
        Some(self.track_writes.pending.remove(position))
    }

    fn cancel_write(&mut self, kind: TrackKind, content: &str) {
        self.track_writes.pending.retain(|pending| pending.kind != kind || pending.write.content_id != content);
        if self.track_writes.pending.iter().all(|pending| pending.awaits_stream) { self.track_writes.timer = None; }
    }

    fn write_soon(&mut self, kind: TrackKind, content: &str, media_source: MediaSource, index: Option<i32>, awaits_stream: bool) {
        self.cancel_write(kind, content);
        let is_a_choice = match kind {
            TrackKind::Audio => index.is_some_and(|index| index >= 0),
            // `None` turns subtitles off. A downloaded one the file does not list has no number there.
            TrackKind::Subtitle => index.is_none_or(|index| index >= 0),
        };
        if content.is_empty() || !is_a_choice || media_source == MediaSource::default() || !self.config.use_server_track_preferences() { return; }
        let Some(request_identity) = self.api.track_preference_identity() else { return };
        let write = TrackPreferenceWrite { kind: write_kind(kind), content_id: content.to_owned(), request_identity, media_source, stream_index: index };
        self.track_writes.pending.push(PendingWrite { write, kind, awaits_stream });
        if !awaits_stream { self.arm_write_timer(); }
    }

    fn arm_write_timer(&mut self) { self.track_writes.timer = Some(self.after(WRITE_DELAY, Self::send_track_writes)); }

    /// Choices of another account or profile are never sent.
    pub fn drop_stale_track_writes(&mut self) {
        let identity = self.api.track_preference_identity().filter(|_| self.config.use_server_track_preferences());
        self.track_writes.pending.retain(|pending| Some(&pending.write.request_identity) == identity.as_ref());
        self.track_writes.sent.retain(|(sent_as, _, _), _| Some(sent_as) == identity.as_ref());
    }

    fn send_track_writes(&mut self) {
        self.track_writes.timer = None;
        self.drop_stale_track_writes();
        let (held, ready): (Vec<_>, Vec<_>) = std::mem::take(&mut self.track_writes.pending).into_iter().partition(|pending| pending.awaits_stream);
        self.track_writes.pending = held;
        for PendingWrite { write, kind, .. } in ready {
            self.track_writes.sent.insert((write.request_identity.clone(), kind, write.content_id.clone()), write.stream_index);
            self.ask(move |api| api.write_track_preference(&write), |_, result| {
                // The choice is kept here either way.
                if let Err(error) = result { log::warn!(target: "bloom.playback", "The server did not take the track choice: {}", error.user_message); }
            });
        }
    }

    /// A track chosen on a detail page, before anything plays. `series` is empty for a movie.
    pub fn choose_track(&mut self, title: TitleKind, id: &str, series: &str, kind: TrackKind, source: MediaSource, index: Option<i32>) {
        if id.is_empty() { return; }
        let mut preferences = self.track_preferences.get(title, id);
        *slot(&mut preferences, kind) = preference_of(TrackPick::new(&source, kind, index));
        self.track_preferences.set(title, id, preferences);
        let content = if title == TitleKind::Season { series } else { id };
        self.write_soon(kind, content, source, index, false);
    }

    /// The first episode of a new season keeps what the last season's episodes used.
    pub fn save_carried_preferences(&mut self) {
        let Some(play) = &mut self.play else { return };
        let (carry, season) = (std::mem::take(&mut play.carry_season_id), play.season_id.clone());
        if carry.is_empty() || season.is_empty() || !self.content().saves_track_picks() { return; }
        // Only here: the server keeps one choice for the whole series and has it already.
        let carried = preferences_with_carry(&self.track_preferences, TitleKind::Season, &season, &carry);
        self.track_preferences.set(TitleKind::Season, &season, carried);
    }
}
