//! Paging through several libraries at once, as `LibraryViewModel` did over the cursor whose own
//! cases are in `bloom-models`.

use bloom_models::provider::{ProviderLibraryQueryCapabilities, ResolutionFilter, SeriesStatusFilter};
use bloom_models::{LibraryFilter, LibraryKind, LibrarySort, SortOrder};
use bloom_profiles::{CombinedLibrary, drop_unsupported, supported_query};
use bloom_services::library::ItemQuery;
use serde_json::{Value, json};

use crate::support::{App, app, refs, series};

/// `count` movies whose titles sort by number.
fn movies(prefix: &str, count: usize, year: i32) -> Vec<Value> {
    let movie = |n: usize| {
        let name = format!("{n:04} {prefix}");
        json!({"Id": format!("{prefix}{n}"), "Name": name, "SortName": name, "Type": "Movie", "ProductionYear": year})
    };
    (0..count).map(movie).collect()
}

fn fill(app: &App, libraries: &[(&str, Vec<Value>)]) {
    app.servers.account("token-alice", |alice| {
        alice.items = libraries.iter().map(|(id, items)| ((*id).to_owned(), items.clone())).collect();
    });
}

fn combined(app: &App, kind: LibraryKind, ids: &[&str], query: ItemQuery) -> CombinedLibrary {
    let ids: Vec<String> = ids.iter().map(|id| (*id).to_owned()).collect();
    app.servers.clear();
    CombinedLibrary::new(app.library.active().unwrap(), kind, &ids, query)
}

#[test]
fn pages_through_all_libraries_in_one_order() {
    let app = app();
    fill(&app, &[("a", movies("a", 120, 2000)), ("b", movies("b", 3, 2000))]);
    let mut list = combined(&app, LibraryKind::Movies, &["a", "b"], ItemQuery::default());
    let page = list.next(6).unwrap();
    assert_eq!(refs(&page.items), ["alice/a0", "alice/b0", "alice/a1", "alice/b1", "alice/a2", "alice/b2"]);
    assert_eq!((page.total, page.finished), (123, false));

    let sent = app.servers.to("/Items");
    assert_eq!(sent.len(), 2);
    for request in &sent {
        assert_eq!((request.query("Recursive"), request.query("IncludeItemTypes")), ("true", "Movie"));
        // Library order means nothing across libraries.
        assert_eq!((request.query("SortBy"), request.query("SortOrder")), ("SortName", "Ascending"));
        assert_eq!((request.query("StartIndex"), request.query("Limit")), ("", "50"));
    }

    let page = list.next(100).unwrap();
    assert_eq!((page.items.len(), page.total, page.finished), (100, 123, false));
    let page = list.next(100).unwrap();
    assert_eq!((page.items.len(), page.total, page.finished), (17, 123, true));
    assert_eq!(refs(&page.items).last().unwrap(), "alice/a119");
    assert_eq!(list.next(100).unwrap().items, []);
    // The short library was read once.
    let of = |id: &str| app.servers.to("/Items").iter().filter(|request| request.query("ParentId") == id).count();
    assert_eq!((of("a"), of("b")), (3, 1));
}

#[test]
fn asks_for_what_is_wanted_within_limits() {
    let app = app();
    fill(&app, &[("a", movies("a", 500, 2000))]);
    let mut list = combined(&app, LibraryKind::Movies, &["a"], ItemQuery::default());
    assert_eq!(list.next(300).unwrap().items.len(), 300);
    let limits: Vec<String> =
        app.servers.to("/Items").iter().map(|request| request.query("Limit").to_owned()).collect();
    assert_eq!(limits, ["200", "100"]);
}

#[test]
fn sorts_by_the_chosen_key() {
    let app = app();
    fill(&app, &[("a", movies("a", 1, 1990)), ("b", movies("b", 1, 2020)), ("c", movies("c", 1, 2005))]);
    let query = ItemQuery { sort_by: LibrarySort::Year, sort_order: SortOrder::Descending, ..ItemQuery::default() };
    let mut list = combined(&app, LibraryKind::Movies, &["a", "b", "c"], query);
    assert_eq!(refs(&list.next(10).unwrap().items), ["alice/b0", "alice/c0", "alice/a0"]);
    // A sort without a direction runs up everywhere.
    let query = ItemQuery { sort_by: LibrarySort::Year, ..ItemQuery::default() };
    let mut list = combined(&app, LibraryKind::Movies, &["a", "b", "c"], query);
    assert_eq!(refs(&list.next(10).unwrap().items), ["alice/a0", "alice/c0", "alice/b0"]);
    assert_eq!(app.servers.to("/Items")[0].query("SortOrder"), "Ascending");
    let query = ItemQuery { sort_by: LibrarySort::Random, ..ItemQuery::default() };
    let mut list = combined(&app, LibraryKind::Movies, &["a", "b", "c"], query);
    assert_eq!(list.next(10).unwrap().items.len(), 3);
    assert_eq!(app.servers.to("/Items")[0].query("SortOrder"), "");
}

#[test]
fn a_failed_library_only_shrinks_the_list() {
    let app = app();
    fill(&app, &[("a", movies("a", 120, 2000)), ("b", movies("b", 2, 2000))]);
    app.servers.account("token-alice", |alice| {
        alice.broken.insert("a".into(), 50);
    });
    let mut list = combined(&app, LibraryKind::Movies, &["a", "b"], ItemQuery::default());
    assert_eq!(list.next(10).unwrap().total, 122);
    // Its second page fails: what arrived is all there is.
    let page = list.next(200).unwrap();
    assert_eq!((page.items.len(), page.total, page.finished), (42, 52, true));

    app.servers.account("token-alice", |alice| {
        alice.broken.insert("a".into(), 0);
    });
    let mut list = combined(&app, LibraryKind::Movies, &["a", "b"], ItemQuery::default());
    let page = list.next(10).unwrap();
    assert_eq!((refs(&page.items), page.total), (vec!["alice/b0".into(), "alice/b1".into()], 2));
    app.servers.account("token-alice", |alice| {
        alice.broken.insert("b".into(), 0);
    });
    let mut list = combined(&app, LibraryKind::Movies, &["a", "b"], ItemQuery::default());
    assert_eq!(list.next(10).unwrap_err().http_status(), Some(500));
}

#[test]
fn shows_without_episodes_are_left_out() {
    let app = app();
    let with = |id: &str, count: Option<i32>| {
        let mut show = series(id, id);
        if let Some(count) = count {
            show["ChildCount"] = count.into();
        }
        show
    };
    fill(&app, &[("a", vec![with("a", Some(0)), with("b", Some(2)), with("c", None)])]);
    let mut list = combined(&app, LibraryKind::Series, &["a"], ItemQuery::default());
    let page = list.next(10).unwrap();
    assert_eq!((refs(&page.items), page.total, page.finished), (vec!["alice/b".into(), "alice/c".into()], 2, true));
    assert_eq!(app.servers.to("/Items")[0].query("IncludeItemTypes"), "Series");
}

#[test]
fn an_ended_session_ends_the_list() {
    let app = app();
    fill(&app, &[("a", movies("a", 10, 2000))]);
    let mut list = combined(&app, LibraryKind::Movies, &["a"], ItemQuery::default());
    app.auth.suspend();
    assert_eq!(list.next(5).unwrap_err(), bloom_services::ServiceError::SessionChanged);
}

#[test]
fn no_libraries_make_an_empty_list() {
    let app = app();
    let page = combined(&app, LibraryKind::Movies, &[], ItemQuery::default()).next(10).unwrap();
    assert_eq!((page.items.len(), page.total, page.finished), (0, 0, true));
}

#[test]
fn offers_only_sorts_and_filters_that_fit() {
    let provider = ProviderLibraryQueryCapabilities {
        series_excluded_sorts: vec![LibrarySort::DatePlayed],
        ..ProviderLibraryQueryCapabilities::default()
    };
    assert!(provider.sorts.contains(&LibrarySort::RecentlyUpdated));
    let sorts = |kind, combined, sort| supported_query(&provider, kind, combined).sorts.contains(&sort);
    assert!(sorts(LibraryKind::Series, false, LibrarySort::RecentlyUpdated));
    // No item says when a series last gained an episode, so nothing can merge by it.
    assert!(!sorts(LibraryKind::Series, true, LibrarySort::RecentlyUpdated));
    assert!(!sorts(LibraryKind::Movies, false, LibrarySort::RecentlyUpdated));
    assert!(!sorts(LibraryKind::Series, false, LibrarySort::DatePlayed));
    assert!(sorts(LibraryKind::Movies, true, LibrarySort::DatePlayed));
    let filters = |kind, filter| supported_query(&provider, kind, true).filters.contains(&filter);
    assert!(filters(LibraryKind::Series, LibraryFilter::SeriesStatus));
    assert!(!filters(LibraryKind::Series, LibraryFilter::Resolution));
    assert!(!filters(LibraryKind::Movies, LibraryFilter::SeriesStatus));
    assert!(filters(LibraryKind::Movies, LibraryFilter::Resolution));
}

#[test]
fn choices_that_do_not_fit_are_dropped() {
    let query = ItemQuery {
        genres: vec!["Drama".into()],
        series_status: SeriesStatusFilter::ALL.first().copied(),
        resolution: ResolutionFilter::ALL.first().copied(),
        sort_by: LibrarySort::RecentlyUpdated,
        sort_order: SortOrder::Descending,
        ..ItemQuery::default()
    };
    let movies = supported_query(&ProviderLibraryQueryCapabilities::default(), LibraryKind::Movies, false);
    let kept = drop_unsupported(query.clone(), &movies);
    assert_eq!((kept.sort_by, kept.sort_order), (LibrarySort::LibraryOrder, SortOrder::Unspecified));
    assert_eq!((kept.series_status, kept.resolution, &kept.genres), (None, query.resolution, &query.genres));

    let nothing = ProviderLibraryQueryCapabilities { sorts: vec![], filters: vec![], series_excluded_sorts: vec![] };
    assert_eq!(drop_unsupported(query, &nothing), ItemQuery::default());
}

#[test]
fn filter_options_are_those_of_all_libraries() {
    let app = app();
    app.servers.hook(|request| {
        let name = match (request.path.as_str(), request.query("ParentId")) {
            ("/Genres", "a") => "drama",
            ("/Genres", "b") => "Comedy",
            ("/Genres", "c") => return Some(bloom_http::testing::Reply::json(500, "")),
            _ => return None,
        };
        let items = json!({"Items": [{"Name": name}, {"Name": "Western"}], "TotalRecordCount": 2});
        Some(bloom_http::testing::Reply::json(200, items.to_string()))
    });
    let list = combined(&app, LibraryKind::Movies, &["a", "b", "c"], ItemQuery::default());
    assert_eq!(list.filter_options().genres, ["Comedy", "drama", "Western"]);
}
