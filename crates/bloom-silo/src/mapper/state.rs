//! The viewer's state, as cards, details and the state document spell it.

use bloom_models::media::{NativeState, UserMediaState};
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

/// The state document; `None` when it holds no state.
pub(crate) fn native(wire: &Value, connection_id: &str) -> Option<NativeState> {
    let mut own = State::of(wire).own;
    if let Some(inner) = own.and_then(|own| nested(own, &["user_data", "user_state"])) {
        own = Some(inner);
    }
    let state = State { own, around: wire };
    let recognized = ["played", "is_favorite", "favorite", "is_in_progress"]
        .iter()
        .any(|key| state.value(key).is_boolean())
        || state.value("position_seconds").is_number();
    if !recognized {
        return None;
    }

    let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
    let item_id = ["content_id", "media_item_id"]
        .iter()
        .flat_map(|key| [wire.owned(key), text(state.value(key))])
        .find(|id| !id.is_empty())
        .unwrap_or_default();
    let all = state.user_state();
    Some(NativeState {
        connection_id: connection_id.to_owned(),
        item_id,
        user_state: UserMediaState {
            // The document answers the watch state only.
            in_watchlist: false,
            not_interested: false,
            user_rating: 0,
            ..all
        },
        duration_ms: state.milliseconds("duration_seconds"),
        watched_count: state.int("watched_count"),
        is_in_progress: state.is_in_progress(),
        last_file_id: text(state.value("last_file_id")),
    })
}
