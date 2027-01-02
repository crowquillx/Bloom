# Provider compatibility and contract baseline

What Bloom asks Silo and Jellyfin for, against which versions of their contracts, and the server
behaviour it has to work around. The request code is in `crates/bloom-silo` and
`crates/bloom-jellyfin`; when and how often requests are sent is decided in `crates/bloom-services`.

Bloom's native Silo provider uses the stable API v2 and playback protocol 3. Silo 1.0 answers `410
Gone` for the frozen alpha API, and Bloom has no fallback to it. Silo's Jellyfin compatibility
listener is a separate server to Bloom: it gets the Jellyfin requests.

The live runs mentioned on this page tested the servers with Python scripts, or the Qt app that
Bloom used to be. [Manual validation](manual-validation.md) says what was tried with the present
app.

## Pins and artifacts

| Component | Pin |
| --- | --- |
| Native Silo source | `a103c2c885f20ea1b11160c233d04994a0884014` |
| Silo API | `2`, 732 paths |
| Silo OpenAPI SHA-256 | `eb3cb4a524d15602a87abd1e37c877ded646c098fba8a6cdbc35a1e659bbcccf` |
| Silo migration SHA-256 | `626e794c48090e37b7b6b9c086a13af6f2a31068c3cd5c6280a48d4078bd065d` |
| Historical Silo compatibility control | `8044eb84dd0cfa512ce8f2448cfd51cb7899a4c6`, image `ghcr.io/silo-server/silo-server@sha256:944ee9821de1d6a61876c9b7b06daa358118163d1e5f9b3aa9f5437856fd06e9` |
| Jellyfin control | `10.11.10`, image `docker.io/jellyfin/jellyfin@sha256:f66273e014b307e4ac46778845ebc1e9ee24b2e57c1fc17d5ec5ac3015649bfa` |
| Jellyfin API | `12.0.0`, SDK revision `592747ce7add446b9a14ad56aba8a7441a2e2618`, SHA-256 `f073a3e661f1c7249c8dc7df257b31f290c8931950f8563e9df537a46717f700` |

The native source and exact contract bytes are pinned. No new native container digest is asserted.
The 2026-10-18 live run was against the earlier pin `35ef973b`. Between that pin and `a103c2c8`
(through `62b1a6e8`) Silo removed no operation Bloom calls and made no request field newly required.
On those operations it added only optional query parameters (`item_limit` on the Home and library
section reads), optional response fields, and documented error statuses. The live runner has not yet
run against `62b1a6e8` or `a103c2c8`. The historical compatibility image remains a separate
baseline; it is not a v2 image pin.

[`provider-contracts.json`](../tests/contracts/provider-contracts.json) records native operation
references, behavior, capability conditions, and exclusions.
[`silo-v2-openapi-manifest.json`](../tests/contracts/silo-v2-openapi-manifest.json) contains the
operations and transitive schemas Bloom consumes. The generator checks both artifact hashes before
writing the manifest. The offline validator rejects pin drift, absent operations, unsupported
claims, and frozen native API calls.

To reproduce the manifest, use a zsh-compatible shell:

```sh
mkdir -p /tmp/opencode
revision=a103c2c885f20ea1b11160c233d04994a0884014
curl --fail --location "https://raw.githubusercontent.com/Silo-Server/silo-server/$revision/contracts/api/v2/openapi.json" --output /tmp/opencode/openapi.json
curl --fail --location "https://raw.githubusercontent.com/Silo-Server/silo-server/$revision/contracts/api/v2/migration.json" --output /tmp/opencode/migration.json
jq '.paths["/api/v2/playback/start"].post.requestBody' /tmp/opencode/openapi.json
python3 tests/contracts/generate_silo_openapi_manifest.py /tmp/opencode/openapi.json /tmp/opencode/migration.json
```

The full specification is about 6 MB. Query individual endpoints and schemas with `jq`.

## Native discovery and authentication

`GET /api/v2/system/info` identifies a native Silo server: it must answer `api_major: 2`. The
password sign-in first reads `/health` and `/ready`, which only show that something answers, since a
reverse proxy may serve HTML there. `server_version` and `contract_digest` are for diagnosis and
never enable a feature. Features need their capability document, and the resource itself.

Login and renewal use `/api/v2/auth/login` and `/api/v2/auth/refresh`. A saved session, and the
connection during playback recovery, are checked with `GET /api/v2/account/me`, which answers `401`
to a refused token; the public `/health` cannot tell an expired session from a live one. Sign-out
sends `POST /api/v2/auth/logout`. What happens to credentials is in [security](SECURITY.md).

A profile PIN is accepted only with `valid: true` and a `profile_token`; `valid: false` is a wrong
PIN. Every ID is an opaque string.

`crates/bloom-silo/src/request.rs` adds the bearer token, `X-Profile-Id` and `X-Profile-Token`, on
the server's own origin only. Sign-in, renewal, discovery and device-code requests carry no old
token or profile.

Errors are RFC 9457 `application/problem+json`; the end of `type` is the stable error code. Unknown
response fields are ignored, and unknown capability, decision and delivery values count as
unavailable. A request is replayed only when its operation is safe to repeat.

### Sign in with a code

Silo's `getDeviceLoginCapability`, `startDeviceLogin`, `pollDeviceLogin` and `cancelDeviceLogin`
(`native.auth.device`). For an address, Bloom reads the system document, then the device capability
and `listAuthProviders`, with 10 seconds for each attempt. A code is offered when the capability
says `state: available` with protocol version 2. `password_login: false` hides the password form,
but only when a code is offered.

- Start sends `device_name` and `device_platform`, without `client_purpose` or `temporary`: an
  ordinary `device_login`. Bloom shows the user code, its link and a countdown.
- Bloom polls after `max(interval, poll_after)` seconds, kept within 1 to 60. A pending answer may
  move the deadline (`expires_at`, corrected by the clock offset measured at start), up to 31
  minutes after the start. One more poll is sent at the deadline, so an approval just before it is
  not lost.
- Start and poll are `non_retryable` and never replayed by the transport: an approved poll carries
  the tokens exactly once.

| Answer | Bloom |
| --- | --- |
| `approved` with tokens | Signs in as after a password |
| `denied` | Says that the request was declined |
| `expired`, `canceled`, or 404 | Says that the code expired |
| `consumed` without tokens | Fails; the user gets a new code |
| 429 | Polls five seconds slower from then on (RFC 8628 `slow_down`) |
| No response, 408, or 5xx | Asks again after a growing delay; fails after three in a row |

Backing out withdraws a live code with `cancelDeviceLogin` when the capability reports `cancel`.
Bloom never starts `remote_playback` requests and never approves devices.

### Jellyfin Quick Connect

`GetQuickConnectEnabled`, `InitiateQuickConnect`, `GetQuickConnectState` and
`AuthenticateWithQuickConnect`. When the address is not native Silo, Bloom reads `GET
/QuickConnect/Enabled`; only a bare JSON `true` offers it. The password form always stays.

Every request carries the MediaBrowser authorization header with Bloom's `DeviceId` and no `Token`,
as a password sign-in does, so the session belongs to the normal Bloom device.

1. `POST /QuickConnect/Initiate` is never replayed. It answers `Secret`, kept in memory only, and
   the `Code` to show. A 401 means that Quick Connect was turned off.
2. The answer has no lifetime, so Bloom counts down ten minutes, Jellyfin's own limit.
3. Bloom polls `GET /QuickConnect/Connect?secret=…` every five seconds. A 404 or 401 ends the code.
4. After `Authenticated: true`, Bloom exchanges the secret exactly once with `POST
   /Users/AuthenticateWithQuickConnect`, which creates the session.

Jellyfin has no way to withdraw a code. Backing out stops the polling.

### Local-network discovery

Discovery reads only public operations, without any credentials: Silo's `_silo._tcp` record with
`GET /api/v2/system/identity` and `GET /api/v2/theme/branding` (`native.discovery.lan`), and
Jellyfin's UDP 7359 broadcast with `GET /System/Info/Public` (`discovery.lan`). Silo's compatibility
listener does not answer the broadcast. See [server discovery](server-discovery.md).

## Catalog and conditional requests

This section is about native Silo unless it says otherwise; the Jellyfin requests are
[below](#jellyfin-12-api-policy). `crates/bloom-silo/src/catalog/` builds the requests and reads the
answers.

### Paging, filters and sorts

- Lists page with `cursor`, `page.next_cursor` and `page.has_more`. A jump sends `seek` with the
  `window_cursor`. There are no offsets. Silo allows 200 on `GET` and 100 on structured `POST`
  queries; Bloom asks for at most 100 on both.
- A list by library is `library_id`. Seasons and episodes are asked for by their series and season,
  never guessed from the look of an ID. A descending `GET` sort has a minus prefix, and grouped
  filters are one JSON `groups` parameter.
- "Added since" becomes `added_at` `between` the start of that day and `9999-12-31T23:59:59Z`. It
  has to be the same on every page: a cursor is bound to the query's rules, so a relative span would
  invalidate it.
- Silo has no tag rule, no random order (`sort=random` is a `422` although the description lists
  it), no "has subtitles" rule and no series lifecycle filter; its `status` field is the state of
  the metadata match. The provider's query capabilities leave these out, so the library page does
  not offer them.
- `date_viewed` joins the history by the row's own ID, and history rows name episodes. A series
  would never have a date, so series libraries offer no "Last watched" sort on Silo.
- Resolutions are classes: `2160p` and `4320p` for 4K; those with `720p` and `1080p` for HD and up.
- Silo cannot draw random titles. For the Home hero, backdrops and suggestions Bloom counts the
  matching titles, reads a window of 100 at a random `seek` offset and shuffles it.
- No route lists all episodes of a series, so the next unplayed one is found by reading each season.

### Home and library rows

- `GET /api/v2/home/sections` holds the rows the profile arranged, with their cards. Continue
  Watching and Next Up are its `continue_watching` and `next_up` sections, movies and episodes only:
  Continue Listening and Continue Reading share the type. Section IDs differ by profile, so none is
  hard-coded.
- Bloom skips `recently_added` and `new_to_library`, which repeat its own Recently Added rows. Every
  other type is kept, also ones added later, with movie, series and episode cards only. Empty rows
  are dropped.
- Without a `watchlist` section, Bloom adds a row with the first 20 of `GET /api/v2/watchlist`.
- Silo's rows default to 100 cards. `item_limit=20` is sent only when `GET
  /api/v2/home/capabilities` reports `section_item_limit_max`, since older servers reject it; after
  a `400` or `422` the rows are read again without it. Next Up is read without a cap, so that no
  resume card is cut.
- Library shelves are `GET /api/v2/library/{id}/sections` with the same cap. A row has more only
  when Bloom capped it, it came back full, and `total_count` is larger or `has_more` is set; the
  rest is `GET /api/v2/library/{id}/sections/{section_id}/items`, read once and whole.
- Hiding a card is `PUT /api/v2/home/dismissals/{surface}/{item_id}`, undone with `DELETE`. The
  `continue_watching` surface needs the card's own `progress_updated_at`, sent back unchanged
  because the server compares it; `next_up` needs `series_id`. Dismissing an episode drops the whole
  show, and Silo tells the profile's watch providers (Trakt, for example), so Bloom asks first.
- Episode cards have no thumb and no season ID, and their `poster_url` is the season's portrait
  poster. Landscape cards therefore fall back to the backdrop first.

### Collections

- A library's collections are `GET /api/v2/library/{id}/collections`, read whole: `collections` for
  the curated ones, `groups` and `ungrouped` for the order. A card with `creator_profile_id`, or in
  a `user_collections` group, is personal.
- Titles are `GET /api/v2/catalog` with `source=library_collection` or `source=user_collection`.
  Without `sort` the collection's own order stays. `getLibraryCollectionItems` is not used: it takes
  no sort and has only curated collections.
- "Part of" is `GET /api/v2/collections?contains_item={id}`, which knows only the profile's own
  manual collections. A `422` means that the server lacks it, and Bloom stops asking for that
  session. A `404` for one title stops nothing.

See [canonical models](canonical-models.md#collections).

### Letters, people and search

`GET /api/v2/catalog/search/capabilities` is one document for two features: `letter_index` and
`people_media_scope`. It is read once for each connection and profile. A server without the route
has neither; after another failure it is asked again five minutes later.

- Letters are `POST /api/v2/catalog/letters`, a read that may be replayed, with the rules of the
  list and its order. A letter's `position` goes back as `seek`. The index can lag a running scan by
  two minutes.
- People search is `GET /api/v2/catalog/people` with `media_scope=video`. Without the capability
  Bloom shows no people: an unscoped search returns authors, and people from libraries the profile
  cannot open.
- A person's titles are `GET /api/v2/catalog?source=person&person_id={id}&type=video&sort=-year`.

### What the viewer changes

| Feature | Routes | Notes |
| --- | --- | --- |
| Watchlist | `PUT`, `DELETE /api/v2/watchlist/{item_id}` | separate from favorites; may be replayed |
| Not interested | `PUT`, `DELETE /api/v2/not-interested/{item_id}` | movies and series; gated by `GET /api/v2/capabilities/not-interested` for the profile; may be replayed |
| Stars, 1 to 5 | `PUT`, `DELETE /api/v2/ratings/{item_id}` | never replayed: a repeat moves the time of the rating and refreshes recommendations again |

Silo has no capability document for personal ratings: `/capabilities/ratings` is about the external
sources. When a write is answered with `503`, `404`, `405` or `501`, Bloom hides the stars for ten
minutes.

None of the writes Bloom uses for watched state, favorites or the watchlist declares a guard, so
Bloom sends no `If-Match` with them. A future guarded write must keep the `ETag` and settle a `412`
by reading again.

### After a movie

`GET /api/v2/recommendations/because-watched/{item_id}` leaves out what the profile watched or
rated. Jellyfin has no such read; Bloom takes its similar items instead.

### Upcoming episodes

Silo's `GET /api/v2/calendar` serves both the Upcoming page and the next airing on a series page
(`crates/bloom-services/src/library/airings.rs`). `upcoming_event` is not used for series pages: at
the pin Silo fills it only on Home and Discover cards.

- Bloom asks for today and the 30 days after it (Silo accepts at most 31), in the system's IANA time
  zone. Without a zone name, or when Silo rejects it, a whole-hour offset is sent as `Etc/GMT±n`
  (whose sign is inverted: UTC-5 is `Etc/GMT+5`). For other offsets no zone is sent.
- The page offers the presets `following`, `trending` and `everything`. The others Silo knows add
  nothing: `popular` stays sparse without history, and `following` covers favorites and the
  watchlist.
- A calendar is kept for 12 minutes by day and zone, so opening several series costs one read.
- Movie releases are left out. A season premiere without an episode comes as `season_premiere`.

Jellyfin's `GET /Shows/Upcoming` has no end date, no zone and no presets, and its `TotalRecordCount`
counts only the page returned. Bloom reads up to five pages of 200 and keeps the days itself. It
lists only the episodes that a metadata plugin created, such as the TMDb plugin with "Create unaired
(upcoming) episodes from metadata fetched for series" on for that library. Stock servers have none,
so Bloom looks for one airing first and offers Upcoming only when it finds one; it looks again every
four hours, or ten minutes after a failure. `PremiereDate` is a date, not an instant: the server
stores its local midnight in UTC, so Bloom takes the nearest UTC midnight.

### Details and artwork

- Details carry `ratings` in the order and with the text the administrator chose, and Bloom shows
  them so. Without them the `rating_imdb`, `rating_tmdb`, `rating_rt_critic` and
  `rating_rt_audience` fields stand in. MDBList and AniList add only sources the server does not
  show (`crates/bloom-config/src/ratings.rs`).
- Artwork addresses are signed links to one stored size. Bloom asks for `poster_width=1000`,
  `backdrop_width=3840`, `logo_width=1280` and `still_width=1280`, sizes for a 4K screen
  (`ARTWORK_WIDTHS` in `crates/bloom-silo/src/catalog/request.rs`), and only on routes that declare
  them: Silo answers `422` to an undeclared parameter. Without them it sends 300 px posters.
- An image's cache key comes from the path of the address without its signed query, so it changes
  with the image and not with the signature. An expired address is renewed by reading the item again
  and taking the image whose path still matches.
- Episode cards may carry `series_poster_url`, `season_poster_url` and `series_backdrop_url`. The
  series backdrop replaces the card's own when that is missing or only an episode still
  (`backdrop_is_episode_still`), as on Jellyfin.
- More item artwork (`backdrop_urls`, `thumb_url`, `banner_url`, `clearart_url`, `disc_url`) is used
  when `GET /api/v2/images/capabilities` reports `extended_item_artwork`. That document gets one
  attempt of five seconds, and no detail waits for it.
- A series card has no count of unwatched episodes, so Silo posters show a check but no number.
  Badge settings are in [poster badges](poster-badges.md).
- Extras come with the detail (`extras[]`) and play like any item. Remote videos (`item_videos`,
  YouTube) are not played.
- Playback and theme capability documents have an `ETag`; Bloom sends `If-None-Match` and keeps its
  copy on `304`.

### Watch history and Watch Tonight

- **Silo history** is `GET /api/v2/history`: each title once, latest watch first, an episode as its
  series' card. A page can be short or empty while `next_cursor` says there is more. It cannot be
  filtered by library. An `invalid_cursor` answer means starting again from the top.
- **Removing a title** is `POST /api/v2/history/remove`, never replayed. The server also marks the
  title unwatched and drops its resume point, and a series takes its episodes with it, so there is
  no undo.
- **Jellyfin** keeps no log, only each item's last play. Bloom reads the played movies and episodes
  of each library, latest first, and merges them. Nothing can be removed.
- **Watch Tonight** is `GET /api/v2/recommendations/watch-tonight/cards` with `mode=discover` and
  `limit=20`. The `continue` mode, and the route without `/cards`, would repeat Continue Watching.
  An answer with `is_cold` (no taste profile yet) gives no row. It is read for a new Home and after
  playback, not after every change. Jellyfin has no equivalent.

### Taste seeding

A new Silo profile can pick a few titles it likes; see the [style
guide](style-guide.md#taste-seeding).

- A profile is new when it has no favorite: `GET /api/v2/favorites?limit=1` has neither a card nor
  `page.has_more`. That is the rule of Silo's own web client. The taste profile's summary is no use,
  since it is also empty until the engine first ran. Whether the viewer finished or skipped is kept
  in Bloom's settings; the server has no such flag.
- `GET /api/v2/recommendations/taste-seed/items` offers titles, 60 at a time. Pages can be empty
  while more remain, so Bloom reads up to five in a row.
- `POST /api/v2/recommendations/taste-seed` takes 1 to 200 `item_ids` and makes them favorites. It
  is never replayed. Bloom asks for three titles, as Silo's picker does. Demo accounts are refused.
- A profile cannot see whether the server's recommendation engine is off. The offer is empty then.

## Media requests and Discover

Every request route belongs to a profile. Bloom offers Silo's requests when `GET
/api/v2/requests/status` says `requests_enabled`, `allowed` and `state: available`, and no Seerr key
is set: Seerr goes first. The code is `crates/bloom-silo/src/media_requests.rs`; the feature is
described in [media requests](seerr.md).

- `GET /api/v2/requests/search` takes a percent-encoded `q`, with `+` encoded, because the server
  reads it as a space.
- `GET /api/v2/requests/detail/{media_type}/{tmdb_id}` gives the seasons, whether the title can be
  requested and why not, and similar titles.
- `POST /api/v2/requests` is never replayed. It needs the `title`; `seasons` is sent only when the
  user picks some, since without it Silo requests every aired season the library lacks.
- With `discover_rows_supported`, `GET /api/v2/requests/discover` follows the administrator's
  layout: `row_order` lists every row, `items` holds those with titles, and unknown types are
  skipped. Other rows than the six built-in ones page through `GET
  /api/v2/requests/discover/rows/{row_id}`, with keys that match `^[a-z0-9_]{1,40}$`. A row trimmed
  to its limit loses `next_page`, so Bloom goes on at page `shown / 20 + 1` and drops repeats.
- Genres, studios and networks page through `GET /api/v2/requests/discover/browse/{kind}/{slug}`.
  Only genres take `media_type`.
- Poster paths are TMDB paths, loaded from its image servers.
- The user's requests are `GET /api/v2/requests/mine`. One that is `pending` or `approved` can be
  withdrawn with `POST /api/v2/requests/{id}/cancel`, never replayed.
- With `follow_supported`, someone else's request can be followed with `PUT
  /api/v2/requests/follows/{media_type}/{tmdb_id}` and unfollowed with `DELETE`; both may be
  replayed.
- With `watchlist_titles_supported`, titles the library lacks go on the watchlist through
  `/api/v2/watchlist/titles/{media_type}/{tmdb_id}`. These writes are never replayed, because adding
  can request the title.

## Playback, themes, and seek previews

`crates/bloom-silo/src/playback/` builds the requests and reads the decisions. What the player does
with them is in [playback](playback.md).

### Starting and streams

- `/api/v2/playback/capabilities` must allow protocol 3, `playback_plan_v3` and original HTTP
  delivery. Its `installation_id` goes with starts and reports.
- One start keeps its `playback_attempt_id` when it is repeated. The answer's `playback_plan` gives
  the address, tracks, duration and timeline.
- Bloom offers `original_http` and the `hls` class. The planner takes the original file whenever mpv
  can play it, and falls back to `server_remux_hls` or `server_transcode_hls`. The `hls` entry
  claims HDR10, HDR10+ and HLG, because mpv maps tones itself, but no Dolby Vision. `progressive` is
  never offered: its answer has no ranges and closes while paused. Server-side quality choice and
  `plan_invalidated_v1` are not negotiated.
- A stream address contains the account token for the whole movie. A token that ends within four
  hours is renewed before a start, unless that is more than half its lifetime. On another origin
  than the server's the address gets no token.
- A session without stream reads or progress ends after about 45 seconds, so the session of a
  further part starts only when the part before it plays.
- Bloom follows at most 64 sessions. The session of a start that was superseded is stopped at once.

### HLS

- mpv sends `Authorization: Bearer` for playlists on the server's origin, because long playlists
  carry the token once through `EXT-X-DEFINE`, which FFmpeg does not expand. mpv sends its headers
  with every request and cannot limit them to an origin, so this relies on Silo writing **relative**
  segment addresses, which it does at the pin. **Check this again when the pin moves.** While a
  stream has headers, Bloom adds no subtitle file from another origin.
- Positions in Bloom are positions in the source. The plan's `timeline_offset_seconds` is added to
  mpv's clock and subtracted from seeks. The duration comes from the plan: mpv's grows while a remux
  runs.
- A transcode with a known length has a complete playlist and mpv seeks in it. A remux grows from
  its start point, so any seek outside mpv's cache is a `seek_reanchor` replan, which needs
  `seek_reanchor_v1`.
- Growing playlists are opened at their first segment (`live_start_index=0`).
- A replan is `POST /api/v2/playback/{session_id}/replan` with `track_change` or `seek_reanchor`,
  the current plan as `failed_plan_id`, and a stable `replan_request_id`. An HLS stream has only the
  chosen audio, so another track is a replan. One runs at a time; what the viewer wants meanwhile is
  merged into the next. When Silo refuses, the old stream and track go on.

### Tracks and subtitles

- `subtitle_track_index` counts external files, then embedded streams, then downloads. It is never
  the FFmpeg stream index.
- Bloom negotiates `embedded_subtitles_v1` and says which embedded formats mpv renders, so Silo
  extracts nothing from an original file: extraction is slow on network storage. In HLS the chosen
  text track arrives as a WebVTT rendition when the server offers `hls_subtitle_renditions_v1` and
  `hls_remux_subtitle_renditions_v1`; otherwise as a file or burned in. A burned-in subtitle needs a
  replan to go away. Subtitle files are shifted by the timeline offset.
- `/api/v2/watch/{id}` has the versions, tracks, chapters, markers and the profile's own track
  choices. `effective_audio_track_index` is filled even without a stored choice, so Bloom counts it
  only when it names another track or `GET /api/v2/audio-prefs/{series_id}` finds a row.
- A pick is written to `PUT /api/v2/audio-prefs/{series_id}` or `PUT
  /api/v2/subtitle-prefs/{series_id}`, with a signature by which Silo finds the track in other
  episodes. For a movie the ID is the movie's. `library-playback-prefs` is about whole libraries and
  is not written.

**Search** (`native.subtitles.search`): `GET /api/v2/subtitles/providers/status` must say `state:
available`, `enabled` and `allowed`. `POST /api/v2/subtitles/search` is a read and may be replayed;
`POST /api/v2/subtitles/download` is sent once. The stored subtitle is loaded by its
`downloaded_subtitle_id` from the session's subtitle route. Its pick is remembered in Bloom only,
because `subtitle-prefs` needs a track of the file. `listStoredSubtitles` and `deleteStoredSubtitle`
are not used. See [searching for subtitles](playback.md#searching-for-subtitles).

**Sync** (`native.subtitles.sync`): `sync_key` names an external or downloaded text subtitle
(`stored-N`, or `external-` and 64 hex digits). `getSubtitleSyncStatus` allows the feature,
`external` the external keys, and `auto_sync` says that Silo starts a job when the subtitle is first
loaded. The same address then serves the corrected times. Resetting sends `setSubtitleTiming` with
the `If-Match` it just read; a `412` after a lost answer is settled by reading again. See [syncing
subtitles](playback.md#syncing-subtitles-to-the-audio).

### Reports and ends

- Progress has a rising sequence, `position` in seconds and `is_paused`; stop has a stable
  `stop_id`. Paused, Bloom reports once a minute, well inside Silo's 30 minutes.
- `404` to a report means that the session expired, and the player starts a new one where it was.
  `410 playback_session_ended` means that an administrator ended it, and the player does not start
  it again.

### Shuffle

`GET /api/v2/shuffles/capabilities` allows it and lists the `scope_kinds`. `POST /api/v2/shuffles`
is sent once and answers `current` and `next`; the two are equal only for a scope of one. `/advance`
and `/skip` name the item they are about, so they may be replayed. `DELETE` ends the shuffle; Silo
also drops one untouched for 7 days. A `409` means that nothing in the scope can be played.

### Theme songs and seek previews

- A theme song needs `/api/v2/catalog/themes/capabilities` and a grant for its owner and theme. The
  address is short-lived and never built from an ID. Its audio has no ranges, so it is loaded whole:
  at most 16 MiB, in at most 45 seconds.
- Previews need `trickplay_v1` and the version's `trickplay_available`;
  `/api/v2/watch/{id}/trickplay` gives the grid and signed sheet addresses, which are never
  constructed. The test server had no previews, so their delivery by a real server was never seen.

### Subtitle appearance

Silo keeps one subtitle appearance for each profile, with an optional override for each device.
`crates/bloom-services/src/subtitle_appearance_sync.rs` keeps Bloom's own setting
([playback](playback.md#subtitle-appearance)) in step with it. Jellyfin has nothing Bloom could use,
so the setting stays local there.

- When a connection or profile becomes live, Bloom reads `GET
  /api/v2/settings/subtitle-appearance/effective`, the value for this device, and adopts it. An
  empty value means Bloom's defaults.
- A change in Bloom is written 1.5 seconds after the last one, with `PUT
  /api/v2/settings/device/subtitle-appearance`. The server stores any JSON, so a write starts from
  the document read before and changes only the fields below: fields Bloom does not know survive.
  There is no write before a successful read.
- Reset sends `DELETE` on that route and adopts the profile's value again.
- Requests go one at a time. A write or reset the server has not taken is remembered for that
  connection and profile, also over a restart, and goes out before anything is read. The setting on
  this device stays as the user made it, also when the server refuses (`403` for demo accounts).

The shape is that of Silo's web player (`web/src/lib/subtitleAppearance.ts` at the pin):

| Silo field | Bloom field |
| --- | --- |
| `fontSize` `small` / `medium` / `large` / `xlarge` / `xxlarge` | size 75 / 80 / 100 / 125 / 150 %; written back as the nearest size |
| `fontFamily` `serif`, `monospace`, `sans-serif` | serif, monospace, Default; every other Bloom font is written as `sans-serif` |
| `fontColor` | text colour; Bloom's Default keeps the document's colour, else writes `#ffffff` |
| `backgroundStyle` `box` with `backgroundColor`, `backgroundOpacity` | background box with its colour and opacity (opacity snaps into 25–100 %) |
| `backgroundStyle` `outline`, or `textOutline: true` | outline medium; Bloom writes `outline` when the outline is on and there is no box or shadow, and `textOutline` for an outline beside a box or shadow |
| `backgroundStyle` `shadow` | shadow medium |
| `backgroundStyle` `none` | outline and shadow off |
| `textOutlineColor` | outline colour; Bloom's Default keeps the document's colour, else writes `#000000` |
| `position` `bottom` / `lower-third` | raise 0 / 5 %; written back as `lower-third` from 5 % up |

Not mapped: `textOpacity`, `position: top`, and Bloom's font names, outline and shadow sizes, and
"Apply to styled subtitles".

## Validation and exclusions

`cargo test -p bloom-silo -p bloom-jellyfin -p bloom-services` tests the requests and answers without
a server, and `python3 tests/contracts/validate_contracts.py` checks the contract list against the
pinned contracts. CI runs the first with all other tests, and the second's rules through
`tests/contracts/provider_contracts_test.py`. The live runner needs a disposable account, server and
media. Its report holds no credentials or grant addresses, and a gate it skipped is not a pass.

```zsh
export BLOOM_CONTRACT_USERNAME=tester
read -rs 'BLOOM_CONTRACT_PASSWORD?Fixture password: '
export BLOOM_CONTRACT_PASSWORD
python3 tests/contracts/run_live_contracts.py --deployment silo-a103c2c-native --base-url http://silo --allow-mutations --output /tmp/opencode/silo-v2-report.json
unset BLOOM_CONTRACT_PASSWORD
```

Set `BLOOM_CONTRACT_TRICKPLAY_ITEM_ID` to a title with previews to run that gate.

The runner talks to the server itself and does not run Bloom. `crates/bloom-silo/tests/live.rs` and
`crates/bloom-services/tests/live.rs` do the same with Bloom's own code; they are ignored unless
asked for, and have not run against a real server yet. Silo's HLS streams in particular still need a
check with one: seeks outside the cache, subtitle renditions, another audio track, and playlists
long enough for `EXT-X-DEFINE`.

Not supported: ebooks, audiobooks, comics, watching together, notifications, history imports,
downloads, administration, progressive remux and Silo's quality choice.

### Jellyfin 12 API policy

Bloom uses only operations and parameters that the pinned OpenAPI document lists and does not mark
as obsolete. The same ones exist in Jellyfin 10.11, so the core requests do not depend on the
server's version. `tests/contracts/jellyfin-12-openapi-manifest.json` is generated from the document
and is what the offline tests read. To reproduce it:

```bash
curl --fail --location \
  https://raw.githubusercontent.com/jellyfin/jellyfin-sdk-typescript/592747ce7add446b9a14ad56aba8a7441a2e2618/openapi.json \
  --output /tmp/jellyfin-12-openapi.json
printf '%s  %s\n' \
  f073a3e661f1c7249c8dc7df257b31f290c8931950f8563e9df537a46717f700 \
  /tmp/jellyfin-12-openapi.json | sha256sum --check
python3 tests/contracts/generate_jellyfin_openapi_manifest.py \
  /tmp/jellyfin-12-openapi.json
```

The generator refuses another digest or API version. The requests are built in
`crates/bloom-jellyfin/src/catalog/requests.rs` and `crates/bloom-jellyfin/src/playback/`. Where the
server does something unexpected:

- **Headers.** `Authorization: MediaBrowser ...` with `Client="Bloom"`, the computer's name as
  `Device` and a stable `DeviceId`. Jellyfin splits the header on commas and URL-decodes the values,
  so the name is cleaned, cut to 64 characters and percent-encoded. mpv's addresses carry `ApiKey`
  instead; older spellings in addresses from the server are removed.
- **Session check.** `GET /Users/{userId}`, whose ID must match the account. It also gives the
  administrator and subtitle rights and the account's language defaults, so a change of those on the
  server shows after the next sign-in or start. Bloom never writes them back: `POST
  /Users/Configuration` replaces everything.
- **Sorts.** "Last watched" is `SeriesDatePlayed` for series, since a series' own `DatePlayed` is
  set only when the whole show was marked played. A chosen sort always sends its `SortOrder`;
  servers differ in their defaults.
- **Resolutions.** SD, HD and 4K are separate buckets since 10.11, so "HD and up" is
  `IsHd=true&Is4K=true`. These filters make the server list a movie's 4K version beside it.
- **Likes.** `POST` and `DELETE /UserItems/{itemId}/Rating`, never replayed. Silo's compatibility
  listener (`8044eb8`) has no such route, so the write fails there.
- **People.** Read by ID, not by name, since names are not unique. `GET /Persons` has no media
  scope, so `personTypes` leaves out artists, composers and authors.
- **Subtitle search.** `GET /Items/{itemId}/RemoteSearch/Subtitles/{language}` with a three-letter
  code, for accounts with the subtitle right. The download answers before the subtitle exists: Bloom
  reads PlaybackInfo up to six times, two seconds apart, until a new external stream in that
  language shows.
- **Extras.** `GET /Items/{itemId}/LocalTrailers` and `GET /Items/{itemId}/SpecialFeatures`. Samples
  and theme media are left out. Remote trailers are never used.
- **Letters.** Bloom reads the sort names of the whole list, in one attempt of 60 seconds, for lists
  of up to 5,000 titles. `NameLessThan` cannot be used: 10.11 compares only the first character of
  the shown name, so "The Matrix", sorted under M, counts as T. An answer shorter than its total
  gives no index.
- **Collections** are box sets. From API 12 on, `GET /Items` with `ParentId` and
  `IncludeItemTypes=BoxSet` lists those of a library, and `GET /Items/{itemId}/Collections` those of
  a title; older servers ignore `ParentId` there and lack the second route. For them Bloom scans the
  library with `CollapseBoxSetItems=true` and keeps the result for 15 minutes. Jellyfin collapses
  only when it groups titles into collections (`EnableGroupingMoviesIntoCollections`, off by
  default). When the scan finds none, or the library has more than 8,000 titles, Bloom shows the
  collections of the whole server. `ChildCount` can count more than movies and series, so a card
  says "items".
- **Markers** come from `/MediaSegments/{id}`, not from the old Intro Skipper routes.
- **Other devices** are signed out with `DELETE /Devices?id=...`, which only administrators may do.
- **Sign-out** is `POST /Sessions/Logout`. It also ends the server's session of another account on
  the same Bloom device, which opens again with its next request.
- **Subtitle files** use the `DeliveryUrl` from PlaybackInfo with the current `ApiKey`, else
  `/Videos/{itemId}/{mediaSourceId}/Subtitles/{index}/Stream.{format}`.
- **Shuffle** is `GET /Items` with `SortBy=Random`, 50 at a time. Bloom avoids repeats itself.

#### Jellyfin Home

`Library::home_rows` and `Library::next_up` in `crates/bloom-services/src/library/` read these.

- **Continue Watching and Next Up.** Bloom reads `GET /UserItems/Resume` and `GET /Shows/NextUp`, 20
  each, and combines them: each item once, those in progress first. The first is needed for movies,
  which Next Up never lists. `EnableResumable=true` is sent because Silo's compatibility listener
  defaults to false. `EnableRewatching` and `NextUpDateCutoff` follow the Next Up settings.
- **Favorites** stands in for a watchlist, which Jellyfin lacks: 20 favorite movies and series, last
  played first. `SortOrder=Descending,Ascending` gives the names their own order, since Jellyfin
  uses the first one for every sort key.
- **Recommendations** are `GET /Movies/Recommendations` for each movie library shown on Home, kept
  for 45 minutes because the server picks its seeds at random. `ParentId` limits only the seeds, so
  the titles are checked again with `GET /Items`, by `Ids`, and those outside the shown libraries
  are dropped.
- **Similar rows on 10.11.** 10.11.0 to 10.11.11 build "Because you watched" and "More like" without
  the movie they are about, so every such row has the same arbitrary titles. jellyfin/jellyfin
  `97c20e6ac` fixed it for 12.0. `similar_rows_work` in
  `crates/bloom-models/src/home_recommendations.rs` keeps them only for 10.10 and older and 12.0 and
  newer; rows about people always stay.
- **Removing from Continue Watching** is `POST /UserItems/{itemId}/UserData` with
  `{"PlaybackPositionTicks":0}`, never replayed and without undo. It leaves the watched state alone.
  Jellyfin cannot hide a Next Up card.

Silo's compatibility listener (`8044eb8`) calls itself "Jellyfin Server" and version 12.1.0, so
Bloom cannot tell it apart. It honours only the first sort key and reads `DatePlayed` as the date
added; it ignores `ParentId` for recommendations and puts its own row title where the movie's name
belongs, so those titles read oddly; and it has no `UserData` route, so removing a card fails there.

### Jellyfin evidence

The checked-in live Jellyfin fixture remains the stable 10.11.10 control. On 2026-08-11 the pinned
official Jellyfin 12 image reported server version `12.0.0`; unauthenticated probes of `/UserViews`,
`/Items`, `/Items/Filters2`, `/Items/Latest`, `/MediaSegments/{id}`, `/Sessions`, and POST
PlaybackInfo all reached registered routes and returned `401`, not `404`. The Jellyfin 12 target was
also validated structurally against the pinned OpenAPI. A run with an account and media against 12.0
is still to be done.

## Local audio decode and encoded output

Both providers are told the same list of audio codecs that mpv decodes: Jellyfin in
`DirectPlayProfiles.AudioCodec`, Silo in `original_http.audio_decode_codecs`. What the audio output
accepts as passthrough never shortens it. Jellyfin's `SampleRate`, `BitDepth` and
`AudioSpatialFormat`, and Silo's `sample_rate`, `bit_depth`, `profile` and `title`, describe the
tracks. See [audio output](audio.md).
