# Parity: screens

What each QML screen does and where it is in `crates/bloom/src`. Every screen exists in a TV and a
desktop layout. How a feature was tried:

- **T**: UI tests drive the real views with keys, pad or mouse (`tests.rs`, `tests_title.rs`).
  `tests_live.rs` does so over the real services with made-up servers, whose answers it holds back or fails.
- **S**: ran against a stand-in Jellyfin (or Seerr) server on this machine, with real mpv where it plays.
- **R**: ran read-only against a real Silo server.
- **-**: only builds, or was only looked at with the invented library.

Nothing here was tried on Windows, with a real controller, on a TV, or against a real Jellyfin.

| Old screen | Feature | Where | Tried |
|---|---|---|---|
| `Main` | Navigation, Back, focus return, full screen, key map, M between page and bar | `app.rs`, `nav.rs`, `input.rs` | T S R |
| | Only Home stays behind a page of the bar, so Back leads there however many were visited | `Bloom::visit_section` in `app.rs` | T |
| | One running Bloom for each user; another launch brings its window forward, also from Flatpak, after a crash and while the first one quits. New: the old app allowed several | `alone.rs` | T for the lock; the launches by hand on a virtual X11 display. Not on Wayland, in a real Flatpak or on Windows |
| | Power menu, quit question, restart, restart and shut down the computer | `screens/session.rs` | T; the power commands were not run |
| | Sign-out question, expired session, space-switch notices | `live/account.rs` | S |
| | Another account closes every page, menu and question, and stops playback | `live/pages.rs`, `Visit` in `app.rs` | T |
| | Update notice: install, open the page, later, skip | `live/updates.rs`, `screens/session.rs` | -; nothing was installed |
| `NavigationBar` | Libraries by kind, menu per library and source, reordering, account and space, update button | `ui/chrome.rs`, `screens/libraries.rs` | T S R |
| `HomeScreen` | Hero rotation, Continue Watching, Next Up, newest per library, server rows, favorites, recommendations | `screens/home.rs`, `live/pages.rs` | T S R |
| | Card menu, removal from Continue Watching with undo, "Personalize Home" | `screens/mod.rs`, `screens/home.rs` | T S |
| | Changes to one title go out in order, also across a switch to another account and back; one that failed shows what the server has | `live/writes.rs` | T |
| | Merged spaces: one Home from several servers, source labels, which ones are missing | `live/pages.rs` | S |
| `LibraryScreen` | Grid, every sort, direction, letters, filters with count and clear, search inside, shuffle | `screens/grid.rs` | T S R |
| | Shelves and Collections views, remembered per library | `screens/grid.rs` | T R |
| | A shelf whose rest could not be read says so, with "Try again" | `screens/grid.rs` | T |
| | Shown from the last visit's cache on disk while the server is asked | `live/stored.rs` | T S |
| `CollectionScreen`, `CollectionsShelf` | Header, orders, shuffle, "Part of" | `screens/collection.rs`, `screens/title.rs` | T R |
| `MovieDetailsView` | Play, resume, start over, trailer, watched, lists, rating, not interested, versions, tracks, chapters, extras, people, similar, cycling backdrops | `screens/title.rs`, `screens/actions.rs`, `screens/tracks.rs` | T S; read only on R |
| `SeriesDetailsView`, `SeriesSeasonEpisodeView` | Seasons and episodes on one page, episode page, shuffles, season marks, player profile | `screens/title/episodes.rs` | T S; read only on R |
| | Seasons that could not be read say why, with "Try again" | `screens/title/episodes.rs` | T |
| `PersonScreen` | Life, biography, movies, shows | `screens/person.rs` | T R |
| `SearchScreen` | Movies, shows, people, titles to request, suggestions, on-screen keyboard | `screens/search.rs` | T S R |
| `UpcomingScreen` | Agenda, presets, refresh notice | `screens/upcoming.rs` | T R |
| `DiscoverScreen`, `BrowseScreen` | Requests, rows, brands, categories, paging | `screens/discover.rs` | T, S with a stand-in Seerr; rows on R |
| | Categories without any titles, titles that come after the page was left, a backend that goes away | `screens/discover.rs`, `live/requests.rs` | T |
| `MediaRequestDialog` | Server, profile, folder, seasons, follow, watchlist, withdraw | `screens/request.rs` | T, S with a stand-in Seerr; no request was sent to a real server |
| `UpNextScreen`, `AfterMovieScreen` | Countdown, still watching, shuffle, caught up, rating, because you watched | `screens/after.rs` | T S |
| `ScreensaverOverlay` | Library backdrops, bouncing logo, black | `screens/saver.rs`, drawn through `ui/stretch.rs` | T; the live start by idling was not waited for |
| `UserRatingControl`, `UserRatingDialog` | Stars or thumbs; the same again clears it | `ui/rating.rs` | T S |
| `MediaSourceSelectionDialog` | Version choice before playback | `screens/player.rs` | T |
| `SpacePickerDialog`, spaces in Settings | Switch, add, merge, reorder, rename, hide libraries, sign out | `screens/spaces.rs`, `screens/account.rs` | T S |
| `LoginScreen` | Found servers, address, password, code, Quick Connect, Silo profiles and PIN, saved spaces | `screens/onboarding.rs` | T S, password on R; codes, Quick Connect and PIN only in tests |
| | A start the server refused says why, with "Try again"; Back leaves a sign-in under way | `live/account.rs` | T |
| `TasteSeedScreen` | Pick titles, favorites locked, skip for later | `screens/account.rs` | T |
| `HistoryScreen` | By day, more pages, removal | `screens/account.rs` | T S; read only on R |
| `ActiveSessionsScreen` | Devices, sign out one or the others | `screens/account.rs` | T S |
| `SettingsScreen` | Every section; subtitle preview, mpv profiles, bindings, controllers, logs | `screens/settings.rs` | T S |
| | Settings that cannot be saved: told once, and a notice on the page while it lasts | `screens/settings.rs` | T |
| | Controls window fails to open, returns to the previous page and restores controller navigation | `live/controls.rs` | T, simulated failure in the headless UI |
| | Pointer motion over static areas of Home and playback skips rebuilding the page | `app.rs`, `screens/player.rs` | T, counted view calls in the headless runtime |
| `EmbeddedPlaybackOverlay` | Timeline, previews, chapters, tracks, delays, subtitle search and timing, volume, sleep timer, skip offers, statistics | `screens/player.rs`, `live/engine.rs` | T S, embedded on Linux and through mpv's own window |
| `PosterBadgeOverlay` | The Silo profile's badges | `ui/card.rs` | T R |

## New

- Desktop layout: sidebar, right-click menus, hover actions, tooltips, shelf paddles, keyboard shortcuts.
- First-run setup: layout, look, server type, address, sign-in, playback basics. `ui.onboarding_completed`.
- On-screen keyboard wherever a TV asks for text.
- `ui.layout_mode`: `tenFoot` or `desktop`, also in Settings.

- The artwork behind a page changes a quarter of a second after the focus rests, so running through
  a page stays smooth.

## Different on purpose

| Old | Now |
|---|---|
| Series page and season page | One page with season tabs; an episode has a page of its own |
| Rows per theme in Settings | Sections in a rail; on a TV one section at a time |
| Press and hold on a card opens its menu | The Menu key or button; right-click on a desk |
| Drawn with OpenGL | Drawn with Vulkan (Direct3D 12 on Windows); without a driver for it nothing shows |
| Back in the TV's navigation bar left the page | It returns to the page's content; the next Back leaves |
| `ui.hero_banner.library_ids` only in `app.json` | Settings › Home has a switch for each library while the source is Library or A mix |
| Page Up and Page Down did nothing | On a TV they move the focus by a screen, on a desk they scroll |
| Detail pages cached on disk | Kept in memory while Bloom runs; the page opens with what its card knew and fills in |
| Rounded images prepared in advance (`cache.rounded_*`) | The renderer rounds them; the settings are kept and ignored |
| `--test-fixture`, `--test-resolution` | `--test-mode`, and Rune's `--scene`, `--size`, `--snap` |
| `media_segments.provider_order` had no control | The same: read from `app.json` |

## Known gaps

- Buttons with only an icon show no name on a TV outside a title's hero: Home's watchlist button, the
  sort direction of a library and the player's buttons. They have accessible names.
- Jellyfin's history has a card for every episode; episodes of one series are not put together.
- A failed check for updates is repeated only after 12 hours.
