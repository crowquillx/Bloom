//! The viewer's state, as cards, details and the state document spell it.

use bloom_models::media::UserMediaState;
use serde_json::{Map, Value};

use super::milliseconds;
use crate::json::Wire;

/// The object holding the state: the first of `user_data`, `user_state` and `state`.
fn nested<'a>(wire: &'a impl Wire, keys: &[&str]) -> Option<&'a Map<String, Value>> {
    keys.iter().find_map(|key| wire.at(key).as_object())
}

/// State members, each read from the state object or else from the entry around it.
pub(crate) struct State<'a, W> {
    pub(crate) own: Option<&'a Map<String, Value>>,
    around: &'a W,
}

impl<'a, W: Wire> State<'a, W> {
    pub(crate) fn of(wire: &'a W) -> Self {
        Self {
            own: nested(wire, &["user_data", "user_state", "state"]),
            around: wire,
        }
    }

    fn value(&self, key: &str) -> &'a Value {
        match self.own {
            Some(own) if own.has(key) => own.at(key),
            _ => self.around.at(key),
        }
    }

    fn flag(&self, key: &str) -> bool {
        self.value(key).as_bool().unwrap_or_default()
    }

    fn int(&self, key: &str) -> i32 {
        crate::json::int32(self.value(key)).unwrap_or_default()
    }

    fn milliseconds(&self, key: &str) -> i64 {
        milliseconds(self.value(key).as_f64().unwrap_or_default())
    }

    pub(crate) fn is_in_progress(&self) -> bool {
        self.milliseconds("position_seconds") > 0 || self.flag("is_in_progress")
    }

    pub(crate) fn user_state(&self) -> UserMediaState {
        UserMediaState {
            watched: self.flag("played"),
            favorite: self
                .value("is_favorite")
                .as_bool()
                .unwrap_or_else(|| self.flag("favorite")),
            in_watchlist: self.flag("in_watchlist"),
            not_interested: self.flag("not_interested"),
            // Absent when unrated.
            user_rating: Some(self.int("user_rating"))
                .filter(|stars| (1..=5).contains(stars))
                .unwrap_or_default(),
            position_ms: self.milliseconds("position_seconds"),
            unplayed_item_count: self.int("unplayed_count"),
            last_played_at: self
                .value("last_played_at")
                .as_str()
                .or_else(|| self.value("progress_updated_at").as_str())
                .unwrap_or_default()
                .to_owned(),
            ..UserMediaState::default()
        }
    }
}
