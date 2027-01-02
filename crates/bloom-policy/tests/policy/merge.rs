//! Merged spaces and searches of some libraries.

use bloom_models::{LibraryView, MediaItem, MediaRef, MediaType};
use bloom_policy::merge::{SourceResult, merge_by_rank, merge_by_recency, merge_in_order};
use bloom_policy::search_scope::{merge_library_results, searchable_library_ids};

use crate::item;

fn source<T>(connection_id: &str, priority: i32, items: Vec<T>) -> SourceResult<T> {
    SourceResult {
        connection_id: connection_id.into(),
        label: format!("Label {connection_id}"),
        priority,
        items: Some(items),
    }
}

/// Each item is its ID and when it was last played.
fn titles(connection: &str, priority: i32, items: &[(&str, &str)]) -> SourceResult<MediaItem> {
    let items = items.iter().map(|(id, played)| {
        let mut item = item(id, MediaType::Movie);
        item.media.connection_id = connection.into();
        item.user_state.last_played_at = (*played).into();
        item
    });
    source(connection, priority, items.collect())
}

fn views(connection: &str, priority: i32, ids: &[&str]) -> SourceResult<LibraryView> {
    let views = ids.iter().map(|id| LibraryView {
        media: MediaRef::new(connection, *id),
        ..LibraryView::default()
    });
    source(connection, priority, views.collect())
}

fn refs(items: &[MediaItem]) -> Vec<String> {
    let refs = items.iter().map(|item| &item.media);
    refs.map(|media| format!("{}/{}", media.connection_id, media.item_id))
        .collect()
}

#[test]
fn views_follow_the_order_of_the_space() {
    let merged = merge_in_order(vec![
        views("b", 1, &["movies", "shows"]),
        views("a", 0, &["z-last", "a-first"]),
    ]);
    let shown: Vec<_> = merged
        .iter()
        .map(|view| {
            (
                &*view.media.connection_id,
                view.library_id(),
                &*view.source_label,
            )
        })
        .collect();
    assert_eq!(
        shown,
        [
            ("a", "z-last", "Label a"),
            ("a", "a-first", "Label a"),
            ("b", "movies", "Label b"),
            ("b", "shows", "Label b"),
        ]
    );
}

#[test]
fn a_failed_source_does_not_hide_the_others() {
    let mut down = titles("down", 0, &[]);
    down.items = None;
    let merged = merge_by_rank(vec![down, titles("up", 1, &[("one", "")])]);
    assert_eq!(refs(&merged), ["up/one"]);
}

#[test]
fn search_interleaves_by_rank_without_deduplication() {
    let merged = merge_by_rank(vec![
        titles("b", 1, &[("dune", ""), ("arrival", "")]),
        titles("a", 0, &[("dune", ""), ("heat", ""), ("up", "")]),
    ]);
    assert_eq!(
        refs(&merged),
        ["a/dune", "b/dune", "a/heat", "b/arrival", "a/up"]
    );
}

#[test]
fn next_up_sorts_by_recency_then_priority() {
    let merged = merge_by_recency(vec![
        titles(
            "b",
            1,
            &[
                // Jellyfin sends seven fractional digits.
                ("newest", "2026-10-20T21:00:00.1234567Z"),
                ("tie", "2026-10-19T08:00:00Z"),
                ("never", ""),
            ],
        ),
        titles(
            "a",
            0,
            &[
                ("older", "2026-10-01T08:00:00Z"),
                ("tie", "2026-10-19T08:00:00Z"),
                ("never", ""),
            ],
        ),
    ]);
    assert_eq!(
        refs(&merged),
        [
            "b/newest", "a/tie", "b/tie", "a/older", "a/never", "b/never"
        ]
    );
}

#[test]
fn users_of_one_server_stay_distinct() {
    // Two accounts on one server send the same library IDs.
    let merged = merge_in_order(vec![
        views("alice", 0, &["lib-1"]),
        views("bob", 1, &["lib-1"]),
    ]);
    let labels: Vec<_> = merged.iter().map(|view| &*view.source_label).collect();
    assert_eq!(labels, ["Label alice", "Label bob"]);
    assert_ne!(merged[0].media, merged[1].media);
}

#[test]
fn scoped_search_interleaves_libraries_by_rank() {
    let views = views("a", 0, &["a", "b", "c", "a", ""]).items.unwrap();
    assert_eq!(searchable_library_ids(&views, &["b".into()]), ["a", "c"]);

    let results = |ids: &[&str]| ids.iter().map(|id| item(id, MediaType::Movie)).collect();
    let per_library = || vec![results(&["a1", "a2", "a3"]), results(&["c1", "a2"])];
    let ids = |limit| {
        let merged = merge_library_results(per_library(), limit).into_iter();
        merged.map(|item| item.media.item_id).collect::<Vec<_>>()
    };
    assert_eq!(ids(Some(4)), ["a1", "c1", "a2", "a3"]);
    assert_eq!(ids(None), ["a1", "c1", "a2", "a3"]);
    assert_eq!(ids(Some(3)), ["a1", "c1", "a2"]);
}
