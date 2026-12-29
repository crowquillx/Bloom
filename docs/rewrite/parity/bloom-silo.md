# Parity: bloom-silo

C++ reference: `src/providers/silo/*` except `SiloLanDiscovery.*`, and the Silo requests and answers
handled in `LibraryService`, `PlaybackService` and `MediaRequestService`. Rust paths are under
`crates/bloom-silo/src`. The crate builds requests and reads answers; it does no I/O, so retries,
caches and the order of calls belong to `bloom-services`.

No real Silo server was read. `tests/live.rs` does that on request; so far it has only run against
a small mock server.

## Requests and sign-in

| Behaviour | Status | Rust |
|---|---|---|
| Client and device headers, bearer token, profile ID and token, device name as the User-Agent of a sign-in | done | `request.rs` |
| No bearer on sign-in, refresh and device routes; no stale profile on profile routes | done | `request.rs` |
| Credentials stay on the server's own origin; sub-path base URLs | done | `request.rs`, `encoding.rs` |
| Redacted URLs for logs | done | `request.rs` |
| Password sign-in, token refresh with and without rotation, session validation | done | `authenticator.rs` |
| Profile PIN | done | `authenticator.rs` |
| Device sign-in: offered, start, poll, cancel | done | `authenticator.rs` |
| Sign-in problem documents | done (the C++ app never reads them either, only its tests) | `authenticator.rs` |
| Routes, capabilities, detection, server identity and name | done | `adapter.rs` |
| Profiles and sign-in sessions | done | `mapper/sessions.rs` |

## Catalog

| Behaviour | Status | Rust |
|---|---|---|
| Every operation Silo has, the others refused with a reason | done | `catalog/request.rs` |
| Library sorts and filters, `GET /catalog` or the read-only `POST /catalog/query`, cursors and snapshots | done | `catalog/request.rs`, `catalog/rules.rs` |
| Artwork widths, only on routes that declare them | done | `catalog/request.rs` |
| Retry safety per operation | done | `catalog/request.rs` |
| Seasons and episodes, collections, "Part of", people, extras, themes, letter index, shuffle | done | `catalog/request.rs`, `catalog/response.rs` |
| Home rows, library rows, watchlist, history, Watch Tonight, dismissals, not interested, star ratings, taste seeding, airing calendar | done | `catalog/request.rs`, `catalog/response.rs` |
| Answers: paging, totals, snapshots, capability documents, errors | done | `catalog/response.rs` |
| Media requests and Discover | done | `media_requests.rs` |
| Items, viewer state, people, collections, libraries, airings | done | `mapper/` |
| Artwork references and tags, byte for byte | done (21 tags compared with Qt output) | `mapper/artwork.rs` |
| Fetching artwork by reference, new signed URLs, the signed URL of a reference read from a cache | done | `artwork.rs`, `adapter.rs` |
| Poster badge preferences, both versions, and server defaults | done | `mapper/badges.rs` |
| Subtitle appearance document, keeping fields Bloom does not know | done | `subtitle_appearance.rs` |

## Playback

| Behaviour | Status | Rust |
|---|---|---|
| Capability gate, v3 start body, client capabilities | done | `playback/mod.rs`, `playback/capabilities.rs` |
| Decision: original, remux, HLS, transcode; refused plans | done | `playback/decision.rs` |
| Stream and subtitle addresses, authorization only on the server's origin | done | `playback/url.rs` |
| Replans for tracks and seeks, timeline anchor | done | `playback/mod.rs`, `playback/decision.rs` |
| Sequenced reports, stop, lost sessions, oldest session dropped at the limit | done | `playback/mod.rs` |
| Server track preferences, read and write, audio signature | done | `playback/preferences.rs` |
| Subtitle search, download and sync | done | `playback/subtitles.rs` |
| Versions, parts, streams, chapters, trickplay with expiry | done | `mapper/versions.rs` |
| Media segments | done | `mapper/segments.rs` |

## Left to other crates

| Behaviour | Where |
|---|---|
| Detecting the server kind, `https` then `http` for addresses without a scheme | `bloom-services` |
| Device sign-in polling, slowing down, deadline, withdrawing the code | `bloom-services` |
| Refresh after a 401, one refresh for all callers, sign-out after a refresh | `bloom-services` |
| Choosing a profile and keeping its token | `bloom-services` |
| Reading Home or library rows again without `item_limit` after a 400 or 422, the Home card cap, remembered capability answers | `bloom-services` |
| Retrying the calendar with an offset zone (`rejects_time_zone` decides) | `bloom-services` |
| Stopping "Part of" reads after a 422, theme song grant order, next airing cache | `bloom-services` |
| Finding a season's next unplayed episode | `bloom-services` |
| Silo or Seerr for requests, prepared titles, paging of Discover rows | `bloom-services` |
| Matching artwork to a live or pooled session (`SiloArtworkSessions`), the 30 s limit | `bloom-services` |
| Stopping the session a refused start opened (`SiloPlaybackProvider::started_session_id`) | `bloom-services` |
| Other segment providers, subtitle sync polling | `bloom-services` |
| Finding servers on the local network | `bloom-discovery` |

## Intended differences

- `+`, `%` and `;` in query values are always encoded.
- Which headers a route gets is decided on its encoded path.
- Invalid strings for closed names cannot be written: sorts, sort orders, resolutions, home
  surfaces, browse kinds, request media types. `calendar_filter` is still text and is checked.
- A browse page always sends a sort, `popularity` by default. The app always did.
- `map_media_item` answers `None` for a library or section; `map_libraries` reads those.
- Dates and times without an offset count as UTC. The C++ used the machine's zone.
- A credit's photo is dropped when the credit has no person ID, since no one could own it.
- The `url` crate normalizes dot segments, default ports and `'` in artwork and stream addresses.
  Artwork tags are computed from the text as sent, so cache keys are the same.
- A refused start gives no descriptor. Its session is `started_session_id`; the C++ returned a
  half-filled descriptor.
- Session and scope keys are typed values instead of hashes.
- An operation carries exactly what it needs, so the refusals of fields that do not belong together
  are gone, and so are the routes only a stray field could reach: seasons by number, a section's
  items through `Items`, and the "home" parent.
- Whether a file has seek previews is `MediaSource::trickplay_available`. The C++ provider kept a list
  of such files between two calls.
- The state document (`mapNativeState`) is not read; nothing in the app asked for it. The item detail
  carries the same state.

## Tests

| C++ test | Status | Rust |
|---|---|---|
| `SiloPlaybackProviderTest` (27) | done | `tests/playback.rs` |
| `SiloAuthenticationTest`: wire cases (12) | done | `authentication.rs`, `preferences.rs` |
| `SiloAuthenticationTest`: service, refresh, address and device flow cases (23) | missing here: `bloom-services` | |
| `SiloCatalogServiceTest`: requests, answers, mapping, artwork refresh | done | `catalog.rs`, `mapper.rs`, `artwork.rs` |
| `SiloCatalogServiceTest::personReadsMapCanonicalPeopleAndTitles` | partial: the mapping; the reads belong to `bloom-services` | `library.rs` |
| `SiloCatalogServiceTest`: service, playback session, TheIntroDB and Jellyfin cases | missing here: `bloom-services`, `bloom-jellyfin` | |
| `ProviderCatalogTest`: Silo cases | done | `library.rs`, `mapper.rs` |
| `MediaRequestServiceTest`: Silo routes and answers (15) | done | `media_requests.rs` |
| `MediaRequestServiceTest`: backend choice, service cases | missing here: `bloom-services` | |
| `PosterBadgesTest`: Silo cases (6) | done | `preferences.rs` |
| `SubtitleAppearanceTest`: Silo cases (4) | done | `preferences.rs` |
| `SubtitleAppearanceTest`: sync cases | missing here: `bloom-services` | |
| `SubtitleSearchTest::siloRequestsAndParsing` | done | `playback.rs` |
| `SubtitleSearchTest`, `SubtitleSyncTest`: service cases | missing here: `bloom-services` | |
| `CanonicalModelsTest::jellyfinAndSiloAudioMetadataShareAudioPolicyPlan` | partial: the Silo half; the plan belongs to `bloom-policy` | `mapper.rs` |
| `ArtworkRefreshTest::siloRefreshCompletesAfterAuthenticationServiceDestruction` | partial: a missing session; lifetimes belong to `bloom-services` | `artwork.rs` |
| `ServerDiscoveryTest::providersMapTheirIdentityReads` | partial: the Silo half | `preferences.rs` |
| `SessionServiceTest::siloKeepsAuthenticationSessionRevocation` | missing here: `bloom-services` (the routes are tested) | `preferences.rs` |

`contract.rs` goes further than the C++: the method, path and query parameters of the catalog and
adapter requests it lists are checked against the pinned OpenAPI manifest. Request bodies are
checked there only for the playback start (`playback.rs`).
