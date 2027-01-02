//! Shuffle play.

use bloom_models::MediaItem;

/// A shuffle Bloom keeps itself reads another random page when fewer items than this wait after
/// the next one.
pub const REFILL_BELOW: usize = 2;
pub const PAGE_SIZE: usize = 50;
/// Pages that brought nothing new before a new round starts anyway.
pub const MAX_STALE_READS: u32 = 3;

/// The position a pick reports. It plays from the start but keeps its old resume point: an
/// earlier position would become the new resume point, or clear it. Never below the real one, so
/// a finished pick still counts as watched.
pub fn report_position_ms(position_ms: i64, resume_point_ms: i64) -> i64 {
    position_ms.max(resume_point_ms)
}

/// Whether an item can be a pick: a movie or an episode.
pub fn is_playable(item: &MediaItem) -> bool {
    !item.item_id().is_empty() && (item.is_movie() || item.is_episode())
}

/// What to do with a random page.
#[derive(Clone, Debug, PartialEq)]
pub enum Refill {
    /// Items that have not come up in this round.
    Queue(Vec<MediaItem>),
    /// Everything has come up: start a new round with these.
    NewRound(Vec<MediaItem>),
    /// Nothing new, but the scope has more: read another page.
    ReadAgain,
    /// The page has nothing to play.
    Empty,
}

/// Plans the queue from a random `page` of a scope with `total` items. `handed_out` are the IDs
/// this round has used, playing and waiting ones included. Nothing repeats within a round, and a
/// new one does not open with the playing item unless it is the only one.
pub fn plan_refill(
    page: Vec<MediaItem>,
    handed_out: &[String],
    current_id: &str,
    total: usize,
    stale_reads: u32,
) -> Refill {
    let mut playable: Vec<MediaItem> = Vec::new();
    for item in page {
        let is_repeat = playable
            .iter()
            .any(|known| known.item_id() == item.item_id());
        if is_playable(&item) && !is_repeat {
            playable.push(item);
        }
    }
    if playable.is_empty() {
        return Refill::Empty;
    }
    let was_used = |item: &MediaItem| handed_out.iter().any(|id| id == item.item_id());
    if !playable.iter().all(was_used) {
        playable.retain(|item| !was_used(item));
        return Refill::Queue(playable);
    }
    if total > handed_out.len() && stale_reads + 1 < MAX_STALE_READS {
        return Refill::ReadAgain;
    }
    if playable.iter().any(|item| item.item_id() != current_id) {
        playable.retain(|item| item.item_id() != current_id);
    }
    Refill::NewRound(playable)
}
