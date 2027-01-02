# Parity: bloom-jellyfin

C++ reference: `src/providers/jellyfin/*` except `JellyfinLanDiscovery.*`, and the Jellyfin requests
built in `LibraryService`, `PlaybackService`, `MediaSegmentProviderService` and `SessionService`.
Rust paths are under `crates/bloom-jellyfin/src`. The crate builds requests and reads answers; it
does no I/O, so retries, caches and the order of calls belong to `bloom-services`.

Parity was measured against the C++ provider itself, built with Qt 6.12: 178,635 random calls
(requests, answers, items, streams, descriptors, reports, sign-in, headers) gave the same result
apart from the differences below. `tests/golden` keeps 546 of those calls with the C++ answers. The
program that recorded them is not in the repository.

No real Jellyfin server was read. `tests/live.rs` does that on request.

## Requests and sign-in

| Behaviour | Status | Rust |
|---|---|---|
| `MediaBrowser` authorization header, bounded and escaped device name, base URL joining | done | `request.rs` |
| Redacted URLs for logs | done | `request.rs` |
| Query strings byte for byte as Qt writes them | done | `query.rs` |
| Password sign-in, session validation, administrator and subtitle rights | done | `auth.rs` |
| Account playback defaults | done | `auth.rs` |
| Quick Connect: offered, start, poll, exchange | done | `auth.rs` |
| Health, server identity and sign-out routes | done | `adapter.rs` |
| Artwork by reference, without a token in the address | done | `artwork.rs` |

## Catalog

| Behaviour | Status | Rust |
|---|---|---|
| All 39 operations Jellyfin has, the others refused with a reason | done | `catalog/requests.rs` |
| Library sorts and filters, facets, cache validators | done | `catalog/requests.rs` |
| Collections in every scope, "Part of", shuffle pages, letter index and count, watch history, airings | done | `catalog/requests.rs`, `catalog/parse.rs` |
| Retry safety per operation | done | `catalog/requests.rs` |
| Answers: paging, totals, validators, errors | done | `catalog/parse.rs` |
| Items, people, chapters, extras, collections, airings, libraries | done | `mapper/items.rs`, `mapper/people.rs` |
| Remote sessions, server identity, library from ancestors | done | `mapper/server.rs`, `mapper/items.rs` |

## Playback

| Behaviour | Status | Rust |
|---|---|---|
| Playback info request and device profile | done | `playback/mod.rs`, `playback/profile.rs` |
| Media sources and streams, credentials removed from subtitle addresses | done | `mapper/streams.rs` |
| Descriptor: direct play, direct stream or transcode, track pinning, sidecar subtitles | done | `playback/descriptor.rs`, `playback/urls.rs` |
| Trickplay sheets and tile addresses | done | `mapper/segments.rs`, `playback/urls.rs` |
| Server and Intro Skipper segments | done | `mapper/segments.rs` |
| Start, progress, pause, resume and stop reports | done | `playback/mod.rs` |
| Online subtitle search and download | done | `playback/mod.rs` |
| Additional parts, segment lookups, trickplay read, mark played, session list, device removal | done | `requests.rs` |

## Left to other crates

| Behaviour | Where |
|---|---|
| Scanning collapsed titles for box sets on servers before API 12 (the version comes from `requests::server_major_version`) | `bloom-services` |
| Quick Connect polling, 401 as "turned off" | `bloom-services` |
| 403 on device removal as an administrator message | `bloom-services` |
| Falling back to other segment providers, merging segments | `bloom-services` |
| Reading playback info again after a subtitle download | `bloom-services` |
| Setting `PlaybackProviderContext::profile_id` to the account ID, which the playback info request needs | `bloom-services` |
| Theme songs: `create_descriptor` with an empty `MediaSource` | `bloom-services` |
| Seerr | `bloom-services` |
| Finding servers on the local network | `bloom-discovery` |

## Intended differences

- Title search sends its term unchanged. The C++ mangled punctuation: with a
  limit of 50, "Star Wars: Episode" went out as `Star%20Wars50A%20Episode`, because `QString::arg`
  took the `%3` of `%3A` for a placeholder.
- An item without an ID is dropped. The C++ kept it, with nothing to open.
- Negative index, season and episode numbers count as absent.
- Every ID is percent-encoded. The C++ put some into the address as they came; real IDs are
  hexadecimal and look the same.
- `'` in an address becomes `%27`, as the `url` crate writes it.
- The JSON sign-in body has no line breaks.
- The text after "Invalid Jellyfin ... response:" is `serde_json`'s, not Qt's.
- Session and subtitle times keep all their digits. Qt cut them to milliseconds.
- `create_descriptor` answers `None` where the C++ returned an invalid descriptor.
- A `//host/path` address from the server resolves under the server's base path. The C++ lost the
  base path.
- `Capabilities` in a list and `Filters` in filter options are not read; Jellyfin sends neither.
- A stream address on another origin no longer gets the token (the C++ sent it along).
- The playback info body with only `UserId` is gone; nothing could reach it.
- Several genres, tags or studios go out joined by `|`, and several years by `,`, as Jellyfin's
  `ItemsController` splits them. The C++ had these the wrong way round, so a decade or two genres
  found nothing. Ten recorded calls were corrected to match.
- `+` in the library search box and in genre, tag and studio filters is encoded. Sent raw, the server
  reads it as a space.

- Nothing repeats and nothing is shuffled by the server, so a report cannot say so. The recorded calls
  that did are compared without those two fields.
- Two recorded calls ask for something the typed operations cannot express: an unknown filter facet,
  and hero items of several libraries. The C++ refused both.

## Tests

| C++ test | Status | Rust |
|---|---|---|
| `CanonicalModelsTest`, the other `jellyfin*` (15) | done | `tests/jellyfin/mapper.rs`, `playback.rs`, `src/wire.rs` |
| `CanonicalModelsTest::jellyfinAndSiloAudioMetadataShareAudioPolicyPlan` | partial: the Jellyfin half; the plan belongs to `bloom-policy`, Silo to `bloom-silo` | `mapper.rs` |
| `ProviderCatalogTest`, `jellyfin*` (17) | done | `catalog.rs`, `mapper.rs`, `contract.rs` |
| `ProviderTransportTest`, `jellyfin*` (6) | done | `sign_in.rs` |
| `JellyfinQuickConnectTest`: contracts and redaction (2) | done | `sign_in.rs` |
| `JellyfinQuickConnectTest`: the sign-in session | missing here: `bloom-services` | |
| `SubtitleSearchTest`: Jellyfin requests, subtitle rights | done | `playback.rs`, `sign_in.rs` |
| `SessionServiceTest`, `MediaSegmentProviderServiceTest`, `ServerDiscoveryTest` | missing here: `bloom-services`, `bloom-discovery` | |

`contract.rs` goes further than the C++: every request this crate can build is checked against the
pinned OpenAPI document, with its parameters, fields, sorts and types.
