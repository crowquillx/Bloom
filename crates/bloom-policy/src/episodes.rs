//! Moving between episodes: neighbours in a listing, and what to watch next in a series.

use std::collections::BTreeMap;

use bloom_models::dates::parse_epoch_ms;
use bloom_models::text::case_fold;
use bloom_models::{MediaItem, MediaType};

/// What lies before or after an episode.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Neighbour<'a> {
    Episode(&'a MediaItem),
    /// The episode opens or closes its season; see [`adjacent_season`].
    InAdjacentSeason,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Direction {
    Previous,
    Next,
}

/// The neighbours of an episode in its season's listing, or `None` when it is not in there.
pub fn adjacent_episodes<'a>(
    season: &'a [MediaItem],
    current_id: &str,
) -> Option<(Neighbour<'a>, Neighbour<'a>)> {
    let episodes: Vec<_> = episodes_of(season).collect();
    let current = episodes.iter().position(|e| e.item_id() == current_id)?;
    let neighbour = |index: Option<usize>| {
        index
            .and_then(|index| episodes.get(index))
            .map_or(Neighbour::InAdjacentSeason, |e| Neighbour::Episode(e))
    };
    Some((
        neighbour(current.checked_sub(1)),
        neighbour(Some(current + 1)),
    ))
}

/// The season before or after one in a series' listing. Empty seasons are skipped, and so are
/// specials unless the current season is the specials.
pub fn adjacent_season<'a>(
    series: &'a [MediaItem],
    current_season_id: &str,
    direction: Direction,
) -> Option<&'a str> {
    let seasons: Vec<_> = series
        .iter()
        .filter(|item| item.is_season() && !item.item_id().is_empty())
        .collect();
    let is_specials = |season: &MediaItem| season.index_number == Some(0);
    let current = seasons
        .iter()
        .rposition(|season| season.item_id() == current_season_id)?;
    let from_specials = is_specials(seasons[current]);
    let fits = |season: &&&MediaItem| {
        season.child_count != Some(0) && (from_specials || !is_specials(season))
    };
    let found = match direction {
        Direction::Previous => seasons[..current].iter().rev().find(fits),
        Direction::Next => seasons[current + 1..].iter().find(fits),
    };
    found.map(|season| season.item_id())
}

/// The episode a season is entered at: its first going forward, its last going back.
pub fn entry_episode(season: &[MediaItem], direction: Direction) -> Option<&MediaItem> {
    let mut episodes = episodes_of(season);
    match direction {
        Direction::Next => episodes.next(),
        Direction::Previous => episodes.next_back(),
    }
}

/// An episode's season, or `None` when it must be looked up by number: a Silo card has no season
/// ID, and its parent is the series.
pub fn season_id(episode: &MediaItem) -> Option<&str> {
    let id = if !episode.season_id.is_empty() {
        &episode.season_id
    } else if episode.parent_id != episode.series_id {
        &episode.parent_id
    } else {
        return None;
    };
    (!id.is_empty()).then_some(id)
}

/// What to watch next, from every episode of a series.
///
/// With `after`, the first unwatched episode after that one. Otherwise the most recently played
/// unfinished episode, then the first unwatched one after the most recently played, then the
/// first regular episode, then the first special. Specials take the place they aired in; those
/// without one come last. Missing (`Virtual`) episodes never count.
pub fn next_episode<'a>(episodes: &'a [MediaItem], after: Option<&str>) -> Option<&'a MediaItem> {
    let timeline = timeline(episodes);
    let after = after.filter(|id| !id.is_empty());
    // A listing may repeat the current episode.
    let is_open =
        |entry: &&Entry| !entry.item.user_state.watched && Some(entry.item.item_id()) != after;
    let following = |index: usize| timeline[index + 1..].iter().find(is_open);
    let latest = |matches: &dyn Fn(&Entry) -> bool| {
        timeline
            .iter()
            .enumerate()
            .filter(|(_, entry)| matches(entry))
            .max_by_key(|(index, entry)| (entry.last_played, *index))
    };

    let found = if let Some(current) =
        after.and_then(|id| timeline.iter().position(|entry| entry.item.item_id() == id))
    {
        following(current)
    } else if let Some((_, unfinished)) =
        latest(&|entry| !entry.item.user_state.watched && entry.item.user_state.position_ms > 0)
    {
        Some(unfinished)
    } else if let Some((last_watched, _)) = latest(&|entry| entry.item.user_state.watched) {
        following(last_watched)
    } else {
        let regular = timeline.iter().find(|entry| !entry.is_special());
        regular.or(timeline.first())
    };
    found.map(|entry| entry.item)
}

fn episodes_of(items: &[MediaItem]) -> impl DoubleEndedIterator<Item = &MediaItem> {
    items
        .iter()
        .filter(|item| item.is_episode() && !item.item_id().is_empty())
}

struct Entry<'a> {
    item: &'a MediaItem,
    sort_name: String,
    premiere: Option<i64>,
    last_played: Option<i64>,
}

impl<'a> Entry<'a> {
    fn new(item: &'a MediaItem) -> Self {
        let name = if item.sort_name.is_empty() {
            &item.name
        } else {
            &item.sort_name
        };
        Self {
            item,
            sort_name: case_fold(name),
            premiere: parse_epoch_ms(&item.premiere_date),
            last_played: parse_epoch_ms(&item.user_state.last_played_at),
        }
    }

    /// An episode that says where it airs is a special whatever its season number.
    fn is_special(&self) -> bool {
        self.season() == 0
            || placement(self.item.airs_before_season_number).is_some()
            || placement(self.item.airs_after_season_number).is_some()
            || placement(self.item.airs_before_episode_number).is_some()
    }

    /// -1 when unknown, which sorts before season 1.
    fn season(&self) -> i32 {
        self.item.parent_index_number.unwrap_or(-1)
    }

    fn number(&self) -> i32 {
        self.item.index_number.unwrap_or(-1)
    }
}

fn placement(number: Option<i32>) -> Option<i32> {
    number.filter(|number| *number > 0)
}

#[derive(Default)]
struct Season<'a> {
    before: Vec<Entry<'a>>,
    /// Specials that air before an episode of this number.
    before_episode: BTreeMap<i32, Vec<Entry<'a>>>,
    regular: Vec<Entry<'a>>,
    after: Vec<Entry<'a>>,
}

/// Every episode in watching order.
fn timeline(episodes: &[MediaItem]) -> Vec<Entry<'_>> {
    let mut seasons: BTreeMap<i32, Season> = BTreeMap::new();
    let mut unplaced = Vec::new();
    for item in episodes {
        let is_episode = item.media_type.is_empty() || item.media_type == MediaType::Episode;
        if !is_episode || item.location_type == "Virtual" || item.item_id().is_empty() {
            continue;
        }
        let entry = Entry::new(item);
        if !entry.is_special() {
            seasons
                .entry(entry.season())
                .or_default()
                .regular
                .push(entry);
        } else if let Some(season) = placement(item.airs_before_season_number) {
            let season = seasons.entry(season).or_default();
            match placement(item.airs_before_episode_number) {
                Some(number) => season.before_episode.entry(number).or_default().push(entry),
                None => season.before.push(entry),
            }
        } else if let Some(season) = placement(item.airs_after_season_number) {
            seasons.entry(season).or_default().after.push(entry);
        } else {
            unplaced.push(entry);
        }
    }

    let mut ordered = Vec::with_capacity(episodes.len());
    for mut season in seasons.into_values() {
        ordered.extend(sorted_specials(season.before));
        season.regular.sort_by(|a, b| {
            (a.season(), a.number(), &a.sort_name, a.item.item_id()).cmp(&(
                b.season(),
                b.number(),
                &b.sort_name,
                b.item.item_id(),
            ))
        });
        for episode in season.regular {
            let specials = season.before_episode.remove(&episode.number());
            ordered.extend(sorted_specials(specials.unwrap_or_default()));
            ordered.push(episode);
        }
        // Specials placed before an episode the listing does not have.
        for specials in season.before_episode.into_values() {
            ordered.extend(sorted_specials(specials));
        }
        ordered.extend(sorted_specials(season.after));
    }
    ordered.extend(sorted_specials(unplaced));
    ordered
}

/// By premiere date, with undated ones last.
fn sorted_specials(mut specials: Vec<Entry<'_>>) -> Vec<Entry<'_>> {
    specials.sort_by(|a, b| {
        let key = |entry: &Entry| (entry.premiere.is_none(), entry.premiere);
        key(a)
            .cmp(&key(b))
            .then_with(|| a.sort_name.cmp(&b.sort_name))
            .then_with(|| a.number().cmp(&b.number()))
            .then_with(|| a.item.item_id().cmp(b.item.item_id()))
    });
    specials
}
