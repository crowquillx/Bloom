# Parity: bloom-profiles

C++ reference: `src/profiles/*`, the combined mode of `src/viewmodels/LibraryViewModel.cpp`, and
`docs/profiles.md`. Rust paths are under `crates/bloom-profiles`. The merge rules are in
`bloom_policy::merge`, the cursor in `bloom_models::combined_library`, and sessions, renewal and
credentials in `bloom_services::Auth`.

Methods block and return their result where C++ emitted signals. "No live server" below means that
only the fake servers of the tests have answered.

## Spaces: `Repository` (`src/repository.rs`, `src/space.rs`)

| Behaviour | Status | Rust |
|---|---|---|
| The `bloom_profiles` JSON: keys, order of members, optional keys only when set, times in whole UTC seconds | done | `Space::to_json`, `Space::from_json` |
| The same UUIDv5 space and member IDs as the migration | done | `deterministic_space_id`, `deterministic_member_id`, shared through `bloom_models::space_ids` |
| Migration from version 29 | not here: `bloom-config` | |
| Repair on load and when connections change: unknown and repeated connections, empty and repeated IDs, single mode, priorities, primary source, active space, empty spaces, malformed entries | done; a space without a name becomes "Space", C++ said "Profile" | `repair` in `src/repository.rs` |
| Saved again only when a repair changed something | done | `Repository::reload` |
| Create, rename, delete, reorder; the first space becomes the active one | done | `create`, `upsert`, `rename`, `remove`, `reorder`, `move_by`, `set_active` |
| Members: add, remove, reorder, show or hide, primary, name | done | `add_member`, `remove_member`, `reorder_members`, `move_member_by`, `set_member_enabled`, `set_default_member`, `set_member_label` |
| The mode follows the members: a second one merges, one left is single and shown | done; C++ had this in `WorkspaceController`, and its repository refused a second member of a single space | `add_member`, `remove_member`, `set_mode` |
| Libraries hidden from browsing and from search | done | `set_member_libraries`, `visible_libraries`, `hidden_library_ids`, `search_hidden_library_ids` |
| Generation and request contexts | done | `generation`, `active_context`, `context`, `is_current` |
| Why an edit is refused | new: C++ returned false | `SpaceError` |

An edit of the active space emits `Changed`, `ActiveChanged` and, when library choices differ,
`LibrariesChanged`. An edit that changes nothing stores and emits nothing.

## Switching and routing: `Workspace` (`src/workspace.rs`)

| Behaviour | Status | Rust |
|---|---|---|
| What the picker and the settings draw: labels, live and primary sources, the detail line | done; English only | `WorkspaceState` |
| Switch: the primary source, then the others, then back to the space and session before | done, no live server | `switch` |
| A household profile or PIN: the switch finishes at the login screen | done, no live server | `switch` returns `ChooseProfile` or `EnterPin`; `Switched` follows |
| Edits and repairs that drop the live source move to another one | done, no live server | follows the repository's events |
| Route to the owner of an item; refused outside the space; fails when it needs a sign-in | done, no live server | `route` |
| Add an account to a space or to one of its own; cancel | done, no live server | `begin_add`, `cancel_add` |
| Plain sign-in: keep the space, or the first that shows the account, or a new one | done | follows `AuthEvent` |
| Remove an account; go on in the next source or space | done, no live server | `remove_connection` |
| Sign out | done, no live server | `sign_out` |

Intended differences:

- The session before stays signed in until the next one is. C++ tore it down first and restored it
  after a failure, so a failed switch or route showed a signed-out moment.
- A newer switch, route or added account replaces a running one. The older call returns
  `Superseded`, and a failed newer switch returns to where the first one started.
- `switch` refuses a space without shown sources. C++ selected it and stayed on the old session.
  Only a hand-edited file can hold one.
- After removing an account outside the live session, the session follows the active space when the
  repair changed it. C++ left it on an account that the space did not show.
- Changes of an active space that cannot sign in anywhere are reported once and the old session
  stays, as in C++.

## Merged spaces: `MergedCatalog` (`src/catalog.rs`)

| Behaviour | Status | Rust |
|---|---|---|
| Active only for a merged space with shown sources; every change of sources, names or hidden libraries starts over | done | `is_active`, `CatalogEvent::SourcesReplaced` |
| Sessions of all sources stay loaded, each with its own tokens and renewal | done | `Auth::track` |
| Libraries without the hidden ones, labelled by source | done, no live server | `libraries` |
| Continue Watching and Next Up, with each Jellyfin source's resume list | done, no live server | `next_up` |
| Recently added of one library | done, no live server; a failure is an error, C++ sent an empty list | `latest` |
| Titles, without the libraries left out of search; ranks take turns across movies and series | done, no live server | `search` |
| People, never deduplicated; Silo only with `people_media_scope`, read once and not again for five minutes after a failure | done, no live server | `search_people` |
| Every library of a source for the settings | done, no live server | `source_libraries` |
| Source states with the same texts; people and badge reads do not touch them | done | `sources` |
| One source failing leaves the others; all failing is one error, each reason once | done | `CatalogError::Unavailable` |
| Results of another epoch or an older Next Up or search are dropped | done | `CatalogError::Superseded` |
| Each source's results as they arrive | new: C++ published once all had answered | the `progress` argument |
| Another merge policy at runtime (`setPolicy`) | dropped: nothing used it | |

Intended differences:

- Libraries are returned, not kept: `views()` and `viewsLoading` belong to the Home state.
- Only a `401` renews a token; C++ also renewed after a `403`. Both still end as
  `SignInRequired` when the server keeps refusing.
- When a renewal cannot reach the server, the source shows the transport's message about that
  instead of "... is unavailable."
- An older read stops counting at once, but its requests end by themselves unless their session was
  dropped. C++ canceled them.

## Combined Movies and Series pages (`src/combined.rs`)

| Behaviour | Status | Rust |
|---|---|---|
| Several libraries of one connection in one order, page by page | done, no live server | `CombinedLibrary::next` |
| Library order becomes title; a sort without a direction runs up | done | `CombinedLibrary::new` |
| Pages of 50 to 200, all libraries side by side | done | `CombinedLibrary::next` |
| A failed library shrinks the total; all failing is an error | done; also when an empty library answered last, where C++ showed an empty page | `CombinedLibrary::next` |
| Shows without episodes left out | done | `src/combined.rs` |
| Genres, tags and studios of all libraries | done; sorted without regard to case, not by locale | `filter_options` |
| Sorts and filters that fit the kind of library and can merge; others fall back | done, for single libraries too | `supported_query`, `drop_unsupported` |

## Poster badges (`src/badges.rs`)

| Behaviour | Status | Rust |
|---|---|---|
| The layouts of the active space's Silo sources, or of the live connection without a space; another profile's go at once (new) | done, no live server | `PosterBadges` |
| Read when a session is ready, after changes of the space, and again a minute after the last attempt | done | `refresh` |
| A failed read keeps the layout; without server defaults the shipped ones apply | done | `Library::poster_badge_layout` in `bloom-services` |
| The setting hides badges and keeps the layouts | done | `BadgeState::enabled` |
| The badges of an item | done | `BadgeState::badges_for` |
| Layout mapping, icons, texts and scores | not here: `bloom-silo`, `bloom-models` | |

## Changes in bloom-services

- `Auth::activate` cancels an older sign-in also when the connection is the live one. Without it, a
  switch away could still land after the user had gone back.
- `Library::search_ranked` returns the ranked list that `Library::search` splits by kind.
- `Library::poster_badge_layout` reads both badge documents.

## Not here

| Behaviour | Belongs to |
|---|---|
| Resetting to Home, the toast for unavailable sources, skipping pages of another owner on Back | `bloom` |
| Routing before details, playback and writes (`SourceRouter.qml`), dropping an action whose page is gone | `bloom`, through `Workspace::route` |
| Picker, space settings, library choices, source badges | `bloom` |
| Home, Search and library state | `bloom` |

## Tests

All in `tests/spaces`, against fake servers that answer only to each connection's own token.

| C++ | Status | Rust |
|---|---|---|
| `BloomProfileRepositoryTest` (21) | done, same names, and 3 new | `repository.rs` |
| `WorkspaceRoutingTest`: `routing*`, `failedRoute*`, `routeNeeding*`, `switchNeeding*`, `skippedMember*`, `addedConnection*`, `removing*`, `switchingSpaces*`, `signedOutMember*`, `homeCardWrites*` | done; `signedOutMember*` is `signing_out_keeps_the_account_and_its_space`, `removingSiloMember*` is in `bloom-services` | `workspace.rs` |
| `WorkspaceRoutingTest`: `merged*`, `singleSpace*`, `unavailableMember*`, `profileSwitch*`, `replacedSearch*`, `olderNextUp*` | done; `olderNextUp*` for merged spaces only: `Library::next_up` returns its answer to the caller | `catalog.rs` |
| `WorkspaceRoutingTest`: `posterBadges*`, `failedPosterBadge*` | done | `badges.rs` |
| `WorkspaceRoutingTest`: credentials, renewal, ping, sign-out, Jellyfin Home, artwork | not here: `bloom-services` | |
| `CombinedLibraryTest` (11) | not here: `bloom-models` | |
| `MergedCatalogPolicyTest`, `scopedSearch*` | not here: `bloom-policy`; `sourceLabelsNever*` has no test, as the merged types have no field for a member ID | |
| `PosterBadgesTest` | not here: `bloom-silo`, `bloom-models` | |
| Paging, totals, failures and filters of combined pages (new) | done | `combined.rs` |
| Replaced switches, logins during a switch, start with a merged space, refreshing badges (new) | done | `workspace.rs`, `badges.rs` |

Not verified: real Jellyfin and Silo servers, the real keyring, Windows, and reading back a file in
the C++ app itself (its keys and types are compared with the C++ writer's in
`the_file_has_exactly_the_keys_of_the_old_app`).
