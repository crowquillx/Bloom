# Parity: bloom-requests

C++ reference: `src/network/MediaRequestService.*` and `src/network/SeerrService.*`; the data that
`DiscoverScreen.qml` and `MediaRequestDialog.qml` read. Rust paths are under `crates/bloom-requests`.
Silo's wire format is in `bloom-silo`. This crate reaches the active server only through
`ActiveConnection`, which **`bloom-services` still has to implement**: until then Silo requests work
in tests only.

Methods block and return their result where C++ emitted signals.

## Choosing the backend

| Behaviour | Status | Rust |
|---|---|---|
| A Seerr with address and key wins; else Silo when it is enabled, allowed and available. Home asks again while there is none (new) | done | `MediaRequests::availability` |
| Backend name: Seerr, the server's name, or Silo | done | `Availability::name` |
| Capability read again after a change of connection, account or profile, and on request; one at a time; a failed read keeps the last answer | done | `src/service.rs` |
| A change of viewer or backend ends Silo's open work; a late answer is dropped | done; reported as `RequestError::Abandoned` | `src/service.rs` |
| Seerr's work survives a change of viewer | done | `src/service.rs` |
| Search without a backend or a term finds nothing, without an error | done | `MediaRequests::search` |

## Requests

| Behaviour | Status | Rust |
|---|---|---|
| Search and similar titles; Silo's without titles the library has | done | `src/service.rs` |
| Discover: Seerr's five rows in parallel and in fixed order, empty and failed ones left out | done; when all fail, the first error is reported instead of "no discovery rows" | `Seerr::discover_row`, `MediaRequests::discover` |
| Discover: Silo's layout when supported, else its rows and three brand rows | done | `MediaRequests::discover` |
| Further pages of a row | done | `MediaRequests::discover_row` |
| Browse categories: Silo's genres, studios and networks, Seerr's genres merged by name | done | `MediaRequests::browse_categories` |
| Browse by popularity, votes (at least 200 on Seerr) and date (up to today on Seerr) | done | `MediaRequests::browse` |
| Request list: Silo's own page of up to 50, Seerr's newest 20 with a title read for each | done; a 4K request on Seerr shows the state of its 4K copy, C++ showed the other one's | `MediaRequests::my_requests` |
| Seerr options: servers, profiles, folders and their defaults, season count | done; an ordinary request prefers a default server that is not 4K, C++ took the first default | `Seerr::prepare` |
| Silo options: open and covered seasons, follow, watchlist, own request to withdraw, reasons | done | `SiloOptions` |
| Create: all or chosen seasons, server, profile, folder | done; no chosen season is an error on both backends. C++ asked Seerr for all of them, though its dialog prevented that | `MediaRequests::create` |
| Silo needs a prepared title (16 are kept), and again after each request | done | `src/service.rs` |
| Withdraw, follow, watchlist | done | `src/service.rs` |
| Changes are never sent twice and not cut off once sent | done here; Silo's side also depends on `ActiveConnection` honouring `retry_safety` | `src/service.rs`, `src/seerr/mod.rs` |
| Status labels, reasons and messages | done, English only. C++ passed them through `tr()` | `src/options.rs`, `src/error.rs` |
| Seerr status 6 shows as deleted | done as in C++. Current Seerr calls 6 blocklisted and 7 deleted; both show as deleted | `src/seerr/map.rs` |
| Settings `seerr.base_url`, `seerr.api_key` | done; applied at once | `src/service.rs` |

## New in Rust

The brief asked for these; the Qt app has none of them. They follow Seerr's sources and API
description (its `develop` branch) and were never run against a real Seerr.

| Behaviour | Status | Rust |
|---|---|---|
| 4K requests, tags, options of another server | done, unverified: no Seerr server | `MediaRequests::prepare_4k`, `SeerrChoice`, `Seerr::server_options` |
| Permissions of the key's user, and quotas | done, unverified: no Seerr server. An API key acts as Seerr's owner, so limits of other users never show | `Seerr::account`, `Seerr::quotas` |
| Address and key checked before anything is sent; a test of both | done, unverified: no Seerr server | `validate_address`, `validate_api_key`, `Seerr::account` |
| Refusals told apart: key, permission, quota, blocklist, repeat, no seasons | done, unverified: no Seerr server. Quota and blocklist are recognised by Seerr's English text | `src/seerr/mod.rs` |
| Quotas and permissions on Silo | missing: Silo reports only whether a title can be requested, and why not | |

## Not here

| Behaviour | Belongs to |
|---|---|
| Paging, repeated titles and focus of rows (`DiscoveryListModel.qml`), dialog selection and focus | `bloom` |
| Similar titles after playback (`UpNextRecommendationsViewModel`) | `bloom` |
| Reaching the active server: credentials, profile, retries, refusing a stale viewer | `bloom-services` |

## Tests

| C++ | Status | Rust |
|---|---|---|
| `MediaRequestServiceTest`, routing, all 14 | done, with the real `SiloCatalogProvider` over scripted answers | `tests/routing.rs` |
| `MediaRequestServiceTest`, Silo's wire format | not here: `crates/bloom-silo/tests/media_requests.rs` | |
| `MediaRequestServiceTest::jellyfinHasNoMediaRequests`, `libraryServiceAcceptsEveryRequestOperation` | not here: `bloom-jellyfin`, `bloom-services` | |
| `DiscoveryListModelTest`, `UpNextRecommendationsViewModelTest` | not here: `bloom` | |
| `SeerrService` had no tests; all of its calls, mappings and refusals (new) | done | `src/seerr/tests.rs`, `src/seerr/*.rs` |
