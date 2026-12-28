//! Serde helpers for the places where the canonical JSON repeats or encodes a value.

use serde::ser::SerializeMap;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::media::{MediaRef, UserMediaState};

pub(crate) fn is_default<T: Default + PartialEq>(value: &T) -> bool {
    *value == T::default()
}

/// `Option<i32>` as a number with -1 for "absent", the encoding existing caches use.
pub(crate) mod absent_is_minus_one {
    use super::*;

    pub fn serialize<S: Serializer>(value: &Option<i32>, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_i32(value.unwrap_or(-1))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<i32>, D::Error> {
        Ok(Option::<i32>::deserialize(deserializer)?.filter(|value| *value >= 0))
    }
}

/// A flattened [`MediaRef`]: `media` plus the top-level `connectionId` and `itemId`.
pub(crate) mod media_ref {
    use super::*;

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Keys {
        media: Option<MediaRef>,
        connection_id: Option<String>,
        item_id: Option<String>,
    }

    pub fn serialize<S: Serializer>(value: &MediaRef, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(3))?;
        map.serialize_entry("media", value)?;
        map.serialize_entry("connectionId", &value.connection_id)?;
        map.serialize_entry("itemId", &value.item_id)?;
        map.end()
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<MediaRef, D::Error> {
        let keys = Keys::deserialize(deserializer)?;
        let media = keys.media.unwrap_or_default();
        Ok(MediaRef {
            connection_id: keys.connection_id.unwrap_or(media.connection_id),
            item_id: keys.item_id.unwrap_or(media.item_id),
        })
    }
}

/// A person's flattened [`MediaRef`]: `media` plus `connectionId` and `personId`.
pub(crate) mod person_ref {
    use super::*;

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Keys {
        media: Option<MediaRef>,
        connection_id: Option<String>,
        person_id: Option<String>,
    }

    pub fn serialize<S: Serializer>(value: &MediaRef, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(3))?;
        map.serialize_entry("media", value)?;
        map.serialize_entry("connectionId", &value.connection_id)?;
        map.serialize_entry("personId", &value.item_id)?;
        map.end()
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<MediaRef, D::Error> {
        let keys = Keys::deserialize(deserializer)?;
        let media = keys.media.unwrap_or_default();
        Ok(MediaRef {
            connection_id: keys.connection_id.unwrap_or(media.connection_id),
            item_id: keys.person_id.unwrap_or(media.item_id),
        })
    }
}

/// A flattened [`UserMediaState`]: `userState` plus the copies items carry at the top level. The
/// copies win when reading, because older versions updated only those.
pub(crate) mod user_state {
    use super::*;

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Keys {
        user_state: Option<UserMediaState>,
        watched: Option<bool>,
        favorite: Option<bool>,
        in_watchlist: Option<bool>,
        not_interested: Option<bool>,
        user_rating: Option<i32>,
        user_likes: Option<i32>,
        position_ms: Option<i64>,
        unplayed_item_count: Option<i32>,
    }

    pub fn serialize<S: Serializer>(
        value: &UserMediaState,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(9))?;
        map.serialize_entry("userState", value)?;
        map.serialize_entry("watched", &value.watched)?;
        map.serialize_entry("favorite", &value.favorite)?;
        map.serialize_entry("inWatchlist", &value.in_watchlist)?;
        map.serialize_entry("notInterested", &value.not_interested)?;
        map.serialize_entry("userRating", &value.user_rating)?;
        map.serialize_entry("userLikes", &value.user_likes)?;
        map.serialize_entry("positionMs", &value.position_ms)?;
        map.serialize_entry("unplayedItemCount", &value.unplayed_item_count)?;
        map.end()
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<UserMediaState, D::Error> {
        let keys = Keys::deserialize(deserializer)?;
        let state = keys.user_state.unwrap_or_default();
        Ok(UserMediaState {
            watched: keys.watched.unwrap_or(state.watched),
            favorite: keys.favorite.unwrap_or(state.favorite),
            in_watchlist: keys.in_watchlist.unwrap_or(state.in_watchlist),
            not_interested: keys.not_interested.unwrap_or(state.not_interested),
            user_rating: keys.user_rating.unwrap_or(state.user_rating),
            user_likes: keys.user_likes.unwrap_or(state.user_likes),
            position_ms: keys.position_ms.unwrap_or(state.position_ms),
            unplayed_item_count: keys
                .unplayed_item_count
                .unwrap_or(state.unplayed_item_count),
            last_played_at: state.last_played_at,
        })
    }
}

/// Timestamps as ISO 8601 text, with "" or anything unreadable as "absent".
pub(crate) mod optional_instant {
    use super::*;
    use jiff::Timestamp;

    pub fn serialize<S: Serializer>(
        value: &Option<Timestamp>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        value
            .map(|instant| instant.to_string())
            .unwrap_or_default()
            .serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<Timestamp>, D::Error> {
        let text = Option::<String>::deserialize(deserializer)?;
        Ok(text.as_deref().and_then(crate::dates::parse_instant))
    }
}
