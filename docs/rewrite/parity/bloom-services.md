# Parity: bloom-services

C++ reference: `AuthenticationService`, `ConnectionSessionPool`, `DeviceSignInSession`,
`LibraryService`, `PlaybackService`, `MediaSegmentProviderService`, `SessionService` and
`SubtitleAppearanceSync` in `src/network`, and `src/providers/ActiveArtworkProvider.*`. Rust paths
are under `crates/bloom-services`. Request formats are in `bloom-silo` and `bloom-jellyfin`.

Methods block and return their result where C++ emitted signals. "Newest request wins" is therefore
the caller's job (`Generation`, `CancelToken`). Nothing here has run against a real server yet.

## Accounts and connections

| Behaviour | Status | Rust |
|---|---|---|
| Detects Silo or Jellyfin at an address; explicit choice of provider | done | `src/auth/sign_in.rs` |
| A bare address tries HTTPS, then HTTP only when HTTPS is unreachable; a typed scheme stays | done | `src/auth/sign_in.rs` |
| Sign-in with a password; "Invalid username or password" | done | `Auth::sign_in` |
| Sign-in options of a typed address: password, Silo code, Quick Connect | done | `src/auth/discovery.rs` |
| Silo device code and Jellyfin Quick Connect: code, page, countdown, slower polling on 429, end after three lost polls, denial, expiry, withdrawal | done | `src/auth/device_sign_in.rs` |
| Silo profiles: list, choice, PIN, switch; the profile token goes with the choice, and is saved in the same step that completes the sign-in | done | `src/auth/profiles.rs` |
| Steps `credentials`, `profile`, `pin`, `authenticated`; the account is announced before the last | done | `SignInStep`, `AuthEvent` |
| `isRestoringSession` | not here: `restore` and `activate` block, `bloom` shows that they run | |
| Restore at startup: only a 401 that cannot be renewed deletes the sign-in. An unreachable server, a 403, an unreadable answer and another account's answer keep it, each with its own message | done; C++ deleted it on all but the first | `Auth::restore`, `src/auth/renewal.rs` |
| Choosing a server type, or backing out of the profiles (`abandon_sign_in`), forgets only a sign-in that was never completed | done; C++ deleted the active one | `Leaving`, `tests/saved_sign_ins.rs` |
| An account comes or goes as one step: state, settings and credentials change together (new) | done | `Inner::turn`, `tests/saved_sign_ins.rs` |
| A renewal that answers after a new sign-in to the same account is dropped (new) | done | `Session::sign_in`, `tests/saved_sign_ins.rs` |
| Backing out ends the sign-in it was about (`Attempt`), also one no thread has begun, and never a newer one (new) | done | `sign_in_as`, `abandon_sign_in`, `tests/saved_sign_ins.rs`, `tests/quick_connect.rs` |
| A Jellyfin login from before connections moves to the keyring | done | `src/auth/vault.rs` |
| Renewal: one per connection however many requests wait, 15 s deadline, kept through an outage, saved even when the connection was dropped meanwhile | done | `src/auth/renewal.rs` |
| A session dropped during its renewal and loaded again joins that renewal, so that no refresh token is spent twice (new) | done | `SavedSignIn` in `src/auth/session.rs`, `tests/connections.rs` |
| Session expiry: announced once; during playback only after its end (`check_pending_expiry`) | done | `src/auth/mod.rs` |
| Several connections at once (`ConnectionSessionPool`): each has its own session and transport, the active one is a pointer | done | `Auth::{track, session, loaded_session}` |
| Switching the active connection never deletes credentials | done; the new one is checked first and the old one stays active on failure, where C++ switched and fell back | `Auth::activate` |
| Sign-out: local at once, server told in the background (5 s), Silo renews an expired token for it, expired sessions skip it | done | `Auth::sign_out` |
| Removing a connection's credentials ends its server session | done | `Auth::remove_credentials` |
| Credential writes on one background thread, in order, waited for on quit | done; the app must call `flush_credentials(limit)` | `src/auth/vault.rs` |
| A change the keyring refused is tried once more with the next change and with each flush, which answers false while one is left | done; C++ only logged it | `src/auth/vault.rs`, `tests/saved_sign_ins.rs` |
| Recovery ping on the session route; a Silo session renews before it counts as expired | done | `Auth::ping`, `src/auth/renewal.rs` |
| Administrator right, subtitle right, the account's track defaults | done | `AccountFacts` |
| Silo sign-in sessions: load, revoke, keep the known list on failure | done | `Auth::{load_auth_sessions, revoke_auth_session}` |
| Authenticated requests for other crates, bound to one account and profile | done | `ConnectionRequests`, `src/requests.rs` |
| Tokens, codes and request bodies out of logs, errors and `Debug` | done | `src/auth/session.rs`, `src/auth/device_sign_in.rs` |
| Device name and distribution sent to the server | done, unverified: Windows name not checked | `src/device.rs` |

## Library

Paths are under `src/library`. Every method is on a `Library` handle: `LibraryService::active()` or `of(connection)`. After a
change of account or profile it answers `SessionChanged`, where C++ dropped the answer or said
"unconfirmed"; a write that answers so may have reached the server.

| Behaviour | Status | Rust |
|---|---|---|
| Libraries, without unsupported kinds; library of an item | done | `items.rs`, `details.rs` |
| Items: search, filters, sorts, paging with cursors and snapshots, validators, late first page dropped | done | `items.rs`, `query.rs` |
| Filter options; what the provider can filter and sort | done | `items.rs` |
| Seasons and episodes with validators | done | `items.rs` |
| Next Up with cutoff and rewatching, and Jellyfin's resume list | done | `items.rs` |
| Latest, backdrops, screensaver, random, hero items and series overviews | done | `items.rs` |
| Details, detail artwork, chapters, similar, "because you watched", extras, person and titles | done | `details.rs` |
| Next unplayed episode of a series | done; without the `preferredEpisode` argument | `details.rs`, `bloom-policy` |
| Theme songs, with a fresh grant on Silo | done | `details.rs` |
| Search over all or chosen libraries, by rank; people | done | `search.rs` |
| Letter index: from Silo, or built from up to 5000 titles on Jellyfin | done | `search.rs` |
| Collections of a library, their titles, "part of"; Jellyfin before 12 scans, kept 15 min | done | `collections.rs` |
| Home rows, watchlist row, Watch Tonight, row cap; rows shown as they arrive | done | `home.rs` |
| Jellyfin favourites and recommendation rows, kept per library when a read fails, hidden similar rows on 10.11 | done | `home.rs` |
| Library rows and their titles | done | `home.rs` |
| Upcoming airings and next airing; one shared calendar, Jellyfin probed every 4 h | done; both wait for the probe, and a failed next airing is an error instead of "none" | `airings.rs` |
| Watched, favourite, watchlist, not interested, ratings (stars or like) | done | `titles.rs` |
| Continue Watching card actions, undo, reset of the position | done | `titles.rs` |
| Watch history and its removal | done | `titles.rs` |
| Taste seeding | done | `titles.rs` |
| Shuffle on the server or here | done; the queue itself (`ShuffleSession`) is not here | `shuffle.rs` |
| Capabilities the server advertises, read once per profile, again after a pause on failure | done | `capabilities.rs` |
| Subtitle appearance document, poster badge layout | done | `appearance.rs` |
| Image addresses (`image://cached/...`) and plain stream address | done | `artwork_urls.rs` |
| `getStreamUrlWithTracks` | dropped: nothing called it | |
| `libraryId` and `snapshot` in item answers | dropped: nothing read them | |
| `sendMediaRequestOperation`, `supportsMediaRequests` | replaced by `ConnectionRequests` | `src/requests.rs` |
| `errorOccurred`, `networkError` | replaced by `ServiceError`: network, HTTP and provider fields apart | `src/error.rs` |

## Playback

| Behaviour | Status | Rust |
|---|---|---|
| Playback info with versions, tracks, stored track choice or the account's defaults | done | `src/playback/info.rs` |
| Further parts; mark as played once | done | `src/playback/info.rs` |
| Start: capabilities with `ETag`, token renewed when it may end within 4 h, same attempt ID on a repeat | done | `src/playback/start.rs` |
| A refused, replaced or canceled start ends the session it opened | done | `src/playback/start.rs` |
| Replan of a running stream (seek, tracks, transcoding) | done | `Playback::replan` |
| `descriptor.audioOutputPlan` | missing here: the player fills it from `bloom-policy` | |
| Start, progress, pause, resume, stop reports in order; a newer progress replaces a waiting one; never under another account | done | `src/playback/reports.rs` |
| Keepalive | done: progress reports are the keepalive in both providers; their timer belongs to `bloom-player` | `src/playback/reports.rs` |
| Lost session, or ended by an administrator | done | `PlaybackEvent::SessionLost` |
| Stop reports on quit within a bound, past a hanging progress | done; the app must call `finish_reports(limit)` | `PlaybackService` |
| Track choices saved on the server for later episodes | done | `src/playback/track_preferences.rs` |
| Seek previews from the server | done | `src/playback/trickplay.rs` |
| Subtitle search and download, rights, waiting for the new stream | done | `src/playback/subtitle_search.rs` |
| Subtitle sync: status, start, state, reset | done; polling belongs to the caller | `src/playback/subtitle_sync.rs` |
| Media segments: server first, then TheIntroDB and IntroDB in the chosen order for missing kinds | done, unverified: the two public services were not asked | `src/playback/segments.rs`, `src/segments.rs` |

## Devices, subtitle appearance, artwork

| Behaviour | Status | Rust |
|---|---|---|
| List, sign out one or all other devices; Silo sign-ins or Jellyfin playback sessions, with their labels | done; after `ThisDevice` on Jellyfin the caller signs out | `src/devices.rs` |
| "A session operation is already in progress.", loading flag | not here: `bloom` | |
| `setDeviceName` | dropped: nothing called it | |
| Subtitle appearance sync: adopts the server's, writes changes after 1.5 s, retries after a restart, reset removes the override | done; the app must call `flush_pending_write()` on quit, which does not wait for the answer | `src/subtitle_appearance_sync.rs` |
| Images fetched with their own connection's credentials; expired Silo addresses renewed; signed addresses forgotten when a session ends | done | `src/artwork.rs`, `Auth::leave` |

## Settings used

| Setting | Status |
|---|---|
| Connections, active connection, device ID, old Jellyfin login | done |
| Next Up cutoff and rewatching; favourites row, recommendations, Watch Tonight on Home | done |
| External segment services and their order; server track preferences | done |
| Subtitle appearance and its waiting write or removal | done |

## Tests

| C++ | Status | Rust |
|---|---|---|
| `SiloAuthenticationTest`: service, refresh, address and device flow cases | done, but for the next row | `tests/sign_in.rs` |
| `SiloAuthenticationTest::nullTransportFailsAuthenticationWithoutCrashing` | dropped: there is always a transport | |
| `SiloAuthenticationTest`: wire cases | not here: `bloom-silo` | |
| `JellyfinQuickConnectTest`: sign-in session | done | `tests/quick_connect.rs` |
| `WorkspaceRoutingTest`: credentials of each connection, switching, renewals, startup, ping, sign-out | done | `tests/connections.rs` |
| `WorkspaceRoutingTest`: `jellyfinNextUp*`, `jellyfinHome*` | done | `tests/library_home.rs` |
| `WorkspaceRoutingTest`: `unsupportedLibraries*`, a search without hidden libraries | done for one connection | `tests/library_browse.rs` |
| `WorkspaceRoutingTest`: spaces, routing and merged reads (`merged*`, `addedConnection*`, `skippedMember*`, `posterBadges*`, ...) | not here: `bloom-profiles` | |
| `SiloCatalogServiceTest`: titles, writes, collections, extras, people, stale answers | done | `tests/library_titles.rs` |
| `SiloCatalogServiceTest`: Home and library rows, Watch Tonight | done | `tests/library_home.rs` |
| `SiloCatalogServiceTest`: capabilities, ratings, airings, letters, history, taste seeding, shuffle | done | `tests/library_browse.rs` |
| `SiloCatalogServiceTest`: `playbackStart*`, `playbackSurvives*`, `externalSegmentsUse*`, `markerSegments*` | done | `tests/playback.rs` |
| `SiloCatalogServiceTest`: `theIntroDbV4Requests`, `externalSegmentsContinueAfterV4Errors` | done | `src/segments/tests.rs` |
| `SiloCatalogServiceTest`: artwork refresh; `WorkspaceRoutingTest::pooledMemberArtwork*`; `ArtworkRefreshTest::jellyfinRefresh*` | done | `tests/artwork.rs` |
| `SiloCatalogServiceTest`: request and mapping cases | not here: `bloom-silo`, `bloom-jellyfin` | |
| `ArtworkRefreshTest::siloRefreshCompletesAfterAuthenticationServiceDestruction` | dropped: Qt object lifetime | |
| `MediaSegmentProviderServiceTest` (11) | done | `src/segments/tests.rs` |
| `SubtitleSearchTest`: `siloStatus*`, `siloSearchAndDownload*`, `jellyfinDownload*`, `jellyfinSubtitleManagement*`, `cancelledRequests*` | done | `tests/subtitles.rs` |
| `SubtitleSyncTest`: `serviceSends*`, `serviceDrops*` | done | `tests/subtitles.rs` |
| `SubtitleSearchTest`, `SubtitleSyncTest`: view model and player cases | not here: `bloom`, `bloom-player` | |
| `SessionServiceTest` (6) | done | `tests/devices.rs` |
| `SubtitleAppearanceTest`: `sync*` (12) | done | `tests/subtitle_appearance.rs` |
| `SubtitleAppearanceTest`: settings and format cases | not here: `bloom-config`, `bloom-models`, `bloom-silo` | |
| `LibraryItemQueryTest` | done, but for `providerSnapshotCarriesAcrossPages`: those fields are gone | `src/library/query.rs`, `tests/library_titles.rs` |
| `NextEpisodeResolverTest`, search scopes | not here: `bloom-policy` | |
| Playback reports, quitting, trickplay, lanes, old login, secrets in `Debug` (new) | done | `tests/playback.rs`, `tests/connections.rs`, `src/lanes.rs`, `src/auth/session.rs` |
| A real server from sign-in to sign-out (new, `#[ignore]`) | written, unverified: never run, needs a server and an account | `tests/live.rs` |
