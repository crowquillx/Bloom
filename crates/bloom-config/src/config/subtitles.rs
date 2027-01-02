//! How subtitles look, and what is still to be sent to a server that syncs it.

use super::{Config, Save, Setting};
use crate::json::{at, object_mut, put, text};
use bloom_models::{SubtitleAppearance, SubtitleAppearancePatch};
use serde_json::Value;

const APPEARANCE: [&str; 2] = ["playback", "subtitle_appearance"];
const SYNC: [&str; 2] = ["playback", "subtitle_appearance_sync"];

impl Config {
    pub fn subtitle_appearance(&self) -> SubtitleAppearance { self.read(|settings| SubtitleAppearance::from_config(at(settings, &APPEARANCE))) }

    /// The user chose the look here, so no server's look replaces it.
    pub fn is_subtitle_appearance_user_modified(&self) -> bool { self.read(is_user_modified) }

    /// Where the look was adopted from, as the caller of [`Config::adopt_subtitle_appearance`]
    /// named it.
    pub fn subtitle_appearance_source(&self) -> String { self.read(|settings| source(settings).to_owned()) }

    /// A change by the user.
    pub fn edit_subtitle_appearance(&self, patch: &SubtitleAppearancePatch) {
        self.edit(Save::Later, |settings| {
            let current = SubtitleAppearance::from_config(at(settings, &APPEARANCE));
            let next = current.with(patch);
            if next == current { return Vec::new(); }
            store(settings, &next, true, "");
            vec![Setting::SubtitleAppearance, Setting::SubtitleAppearanceEdited]
        });
    }

    /// Always reports a reset, so a server's copy is reset too.
    pub fn reset_subtitle_appearance(&self) {
        let reset = SubtitleAppearance::default();
        self.edit(Save::Now, |settings| {
            if SubtitleAppearance::from_config(at(settings, &APPEARANCE)) == reset && !is_user_modified(settings) && source(settings).is_empty() { return Vec::new(); }
            store(settings, &reset, false, "");
            vec![Setting::SubtitleAppearance]
        });
        self.changes().emit(Setting::SubtitleAppearanceReset);
    }

    /// Takes a server's look unless the user has made their own. False when they have.
    pub fn adopt_subtitle_appearance(&self, appearance: &SubtitleAppearance, scope: &str) -> bool {
        // Through the stored form, so out-of-range numbers snap.
        let adopted = SubtitleAppearance::from_config(&appearance.to_config());
        let (mut refused, mut stored) = (false, false);
        self.edit(Save::Later, |settings| {
            refused = is_user_modified(settings);
            let looks_different = adopted != SubtitleAppearance::from_config(at(settings, &APPEARANCE));
            if refused || (!looks_different && scope == source(settings)) { return Vec::new(); }
            store(settings, &adopted, false, scope);
            stored = true;
            if looks_different { vec![Setting::SubtitleAppearance] } else { Vec::new() }
        });
        if stored { self.commit(Save::Later); }
        !refused
    }

    /// An edit the server of `scope` has not got yet.
    pub fn is_subtitle_write_pending(&self, scope: &str) -> bool { self.sync_flag(scope, "write_pending") }
    pub fn set_subtitle_write_pending(&self, scope: &str, pending: bool) { self.set_sync_flag(scope, "write_pending", pending, Save::Later); }

    /// A reset the server of `scope` has not got yet.
    pub fn is_subtitle_delete_pending(&self, scope: &str) -> bool { self.sync_flag(scope, "delete_pending") }

    /// Saved at once: a reset is rare and must survive a crash right after it.
    pub fn set_subtitle_delete_pending(&self, scope: &str, pending: bool) { self.set_sync_flag(scope, "delete_pending", pending, Save::Now); }

    fn sync_flag(&self, scope: &str, flag: &str) -> bool { self.read(|settings| at(settings, &SYNC).get(scope).is_some_and(|entry| at(entry, &[flag]) == true)) }

    fn set_sync_flag(&self, scope: &str, flag: &str, on: bool, save: Save) {
        if scope.is_empty() || self.sync_flag(scope, flag) == on { return; }
        {
            let mut state = crate::json::lock(&self.0.state);
            let sync = object_mut(&mut state.doc, &["settings", SYNC[0], SYNC[1]]);
            let entry = object_mut(sync.entry(scope).or_insert(Value::Null), &[]);
            if on { entry.insert(flag.to_owned(), true.into()); } else { entry.remove(flag); }
            if entry.is_empty() { sync.remove(scope); }
        }
        self.commit(save);
    }
}

fn is_user_modified(settings: &Value) -> bool { *at(settings, &[APPEARANCE[0], APPEARANCE[1], "user_modified"]) == true }
fn source(settings: &Value) -> &str { text(at(settings, &[APPEARANCE[0], APPEARANCE[1], "source_scope"])) }

fn store(settings: &mut Value, appearance: &SubtitleAppearance, by_user: bool, source: &str) {
    let mut stored = appearance.to_config();
    stored["user_modified"] = by_user.into();
    if !source.is_empty() { stored["source_scope"] = source.into(); }
    put(settings, &APPEARANCE, stored);
}
