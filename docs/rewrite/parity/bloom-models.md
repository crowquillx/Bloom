# Parity: bloom-models

C++ reference: `src/models`, `src/providers/*.h/.cpp` (top level), `src/network/Types.*` and
`src/models/AudioTypes.h`. Rust paths are under `crates/bloom-models/src`. Tests are in
`crates/bloom-models/tests/models`. Dates use `jiff`.

## Models

| Behaviour | Status | Rust |
|---|---|---|
| `MediaRef`, `UserMediaState`, canonical item, ratings, media summary | done | `media.rs` |
| Old item caches load: missing keys, unknown keys, -1 for "absent", `{}` artwork, repeated `media`/`userState` values | done, unverified: fixture follows the C++ mappers, no real cache file was read | `keys.rs`, `media.rs` |
| `ArtworkRef` cache keys, byte for byte | done (keys compared with Qt 6.12 output) | `artwork.rs` |
| Transient artwork URLs, found again after a cache read, cleared on account change, bounded (new) | done | `artwork.rs`: `ArtworkSources`, which the Silo adapter owns and `bloom-services` clears |
| `Person`, `Chapter`, extras, preferred trailer, collections, airings, remote sessions | done | `person.rs`, `playback.rs`, `extras.rs`, `collection.rs`, `airing.rs`, `sessions.rs` |
| File versions, playback variants, markers | done | `versions.rs` |
| Media sources, streams, playback info, trickplay sheets, segments | done | `streams.rs`, `segments.rs` |
| Server track preferences (data) | done | `server_tracks.rs` |
| Playback descriptor, stream request, tracks, reporting | done | `playback.rs` |
| Audio source metadata and fidelity, endpoint capabilities, output plan (data) | done | `audio.rs` |
| The audio codecs mpv decodes, one list for both servers and the audio policy | done | `codecs.rs` |
| Library kinds, sorts, filters, rows, filter options | done | `library.rs` |
| Merging libraries ("All Movies"); titles without a date or runtime go where their server puts them (new) | done | `combined_library.rs` |
| Continue Watching order | done | `continue_watching.rs` |
| Home movie recommendation rows | done | `home_recommendations.rs` |
| Hero backdrops, artwork of a remapped detail | done | `hero_backdrops.rs`, `ArtworkSet::update_from` |
| A-Z letter index | done | `letter_index.rs` |
| Poster badges | done | `poster_badges.rs` |
| Language names on badges | done (table generated from Qt 6.12) | `language.rs` |
| Shuffle scopes and pages | done | `shuffle.rs` |
| Subtitle appearance values, ranges, `app.json` shape | done | `subtitle_appearance.rs` |
| Subtitle search results and order, downloaded subtitle | done | `subtitle_search.rs` |
| Subtitle sync state and timing | done | `subtitle_sync.rs` |
| Media requests and Discover shapes | done | `requests.rs` |
| Request errors, user messages, retry rules, backoff, `Retry-After` | done | `error.rs` |

## Provider interfaces

| Behaviour | Status | Rust |
|---|---|---|
| `ICatalogProvider`: every operation, query field and capability | done | `provider/catalog.rs` |
| `IPlaybackProvider` | done | `provider/playback.rs` |
| `IProviderAdapter`, routes, detail mapping | done | `provider/adapter.rs` |
| `IProviderAuthenticator`, device authorization | done | `provider/authenticator.rs` |
| `IProviderRequestFactory`, `IArtworkProvider`, `ActiveArtworkProvider` | done | `provider/request.rs`, `provider/artwork.rs` |
| `ServerConnection` JSON, URL normalizing, migrated IDs, credential reference | done (IDs compared with C++ output) | `provider/connection.rs` |
| `LanServerAdvert`, usable LAN addresses | done | `provider/lan.rs` |

## Intended differences

- `ProviderCatalogOperation` carries its own query, and list and row answers are typed. The C++ had
  one query of 60 fields for every operation, and rows of loose JSON with a `categoryId` nobody read.
  `watched` and `unwatchedOnly` are one filter of three states.
- `PlaybackReport` has a `PlaybackMethod`. Repeat mode and playback order are gone from it: Bloom only
  ever sent `RepeatNone` and `Default`, which the Jellyfin provider still does.
- `mapNativeState` and the state document are gone, as nothing read them. Mappings that only a
  provider's own reads or tests need are functions of that adapter, not of `ProviderAdapter`.
- No JSON has `*ArtworkUrl`, a person's `artworkUrl`, a chapter's `thumbnailUrl` or an artwork
  `cacheKey`. The URL is `ArtworkRef::source_url` and the key is `ArtworkRef::cache_key`.
- Stream, subtitle and download URLs and request headers are never serialized.
- Dates without an offset count as UTC. The C++ used the machine's zone.
- `127.1` and `0x7f000001` count as loopback in LAN adverts. Qt took them for host names.
- Extra kinds, sort names and other closed names are read without regard to case.
- The C++ parsers' `parentId` and `queryKey` echo is gone from item lists; callers keep their own.

## Tests

| C++ test | Status | Rust |
|---|---|---|
| `CombinedLibraryTest` (11) | done | `libraries.rs` |
| `ContinueWatchingTest` (4), `HomeRecommendationsTest` (11) | done | `home.rs` |
| `HeroBackdropsTest` (4) | done | `artwork.rs` |
| `CanonicalModelsTest`: audio metadata, artwork key, descriptor shape | done | `misc.rs`, `artwork.rs`, `json.rs` |
| `CanonicalModelsTest`: mapper and provider cases | missing here: they test `bloom-jellyfin` and `bloom-silo` | |
| `PosterBadgesTest`: resolving badges (2) | done | `misc.rs` |
| `PosterBadgesTest`: wire layouts, services | missing here: `bloom-silo`, `bloom-services` | |
| `SubtitleAppearanceTest`: values, JSON (2) | done | `subtitles.rs` |
| `SubtitleAppearanceTest`: config, mpv options, provider sync | missing here: `bloom-config`, `bloom-policy`, `bloom-silo` | |
| `SubtitleSearchTest::resultsSortBestFirst` | done | `subtitles.rs` |
| `ProviderCatalogTest`: extra kinds, letter index | done | `misc.rs`, `libraries.rs` |
| `ProviderTransportTest`: `Retry-After`, transient errors | done | `errors.rs` |
| `ServerDiscoveryTest`: LAN addresses | done | `provider.rs` |
| `AudioPolicyTest`: fidelity of source metadata | done | `misc.rs` |
| `ArtworkRefreshTest`: transient sources (2) | done | `artwork.rs` |
| `WorkspaceRoutingTest::pooledMemberArtworkUsesOwnServerAndToken` | partial: choosing the provider is tested; server and token belong to `bloom-services` | `provider.rs` |
| `ConnectionPersistenceTest`: connection JSON and references | done | `provider.rs` |
| `ConnectionPersistenceTest`: config migration | missing here: `bloom-config` | |
| `LibraryItemQueryTest` | missing here: `LibraryItemQuery` belongs to `bloom-services` | |
