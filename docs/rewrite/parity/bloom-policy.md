# Parity: bloom-policy

C++ reference: `src/player/*Policy.*` (the `Bloom::PlayerPolicy` target),
`src/network/NextEpisodeResolver.*`, `src/network/LibrarySearchScope.*`,
`src/profiles/MergedCatalogPolicy.*`, and the decisions named below that sat inside
`PlayerController`. Rust paths are under `crates/bloom-policy/src`. Tests are in
`crates/bloom-policy/tests/policy`.

The crate does no I/O and has no threads, clock or global state. It depends on `bloom-models` and
`serde_json` (for mpv property snapshots) only. Settings come in as this crate's own small types.

## `PlaybackPolicy`

| Behaviour | Status | Rust |
|---|---|---|
| `normalizeLanguageCode`, `languageMatchRank` | done | `language.rs` |
| `bestLanguageStreamIndex`, `resolveTrackSelection` | done | `tracks.rs`: `language_stream`, `resolve_tracks` |
| `serverAudioChoice`, `serverSubtitleChoice` | done | `tracks.rs` |
| `explicitTrackPreference`, `explicitStreamIndex` | done | `tracks.rs`: `TrackPick::new`, `find_stream` |
| Carrying picks into the next season (`PlayerController`) | not here: needs the saved choices | `bloom-player`: `controller/tracks.rs`: `preferences_with_carry` |
| `classifyMediaSourceHdr`, `isHdr`, `shouldToneMapToSdr`, `hdrContentKindName` | done | `hdr.rs`: `HdrKind` |
| `evaluateHdrPlayback` | done | `hdr.rs`: `HdrInput::output` |
| Content frame rate, `--display-fps` override (`PlayerController`) | done | `frame_rate.rs` |
| `mediaSourceParentPath`, `mediaSourceSignature`, `selectMediaSource`, `preferredMediaSource` | done | `versions.rs` |
| `primaryPresentationSources`, `playbackVersionOptions`, `buildVersionSubtitle` | done | `versions.rs` |
| `resolveAdjacentEpisodes`, `adjacentSeasonId`, `boundaryEpisode` | done | `episodes.rs` |
| An episode's season ID, unless its parent is the series (`PlayerController`) | done | `episodes.rs`: `season_id` |
| `playbackContentKind*`, `playbackContentRules` | done | `completion.rs`: `ContentKind` |
| `meetsCompletionThreshold`, `postPlaybackScreen` | done | `completion.rs`: `EndedPlayback` |
| `shouldPrefetchNextEpisode`, `isUsablePrefetchedEpisode` | done | `completion.rs` |
| `nextEpisodeRequestContext` | missing here: a string that matches replies to requests, dropped: a request's own answer carries it | |
| `endFileReason*`, `classifyEndFile` | missing here: `bloom-mpv` (`EndFileReason`) | |
| `mergeSkipRanges`, `skipRangeIndex` | done | `segments.rs`: `merge_ranges`, `range_at` |
| Which range is active, auto-skip once per range, early intro (`PlayerController`) | done | `segments.rs`: `SkipTracker` |
| Still watching: choices, chain, when to ask | done | `still_watching.rs` |
| Sleep timer: choices, survival, firing, next playback | done | `sleep_timer.rs` |
| Shuffle: reported position, playable items, refill plan | done | `shuffle.rs` |
| Seeking inside a server stream or asking for a new one (`PlayerController`) | done | `seek.rs` |
| `parseVersionPreference`, `versionPreferenceName` | missing here: `bloom-config` stores the setting | |

## `DolbyVisionPolicy`

| Behaviour | Status | Rust |
|---|---|---|
| `describeDolbyVisionSource`, `dolbyVisionSourceSummary` | done | `dolby_vision.rs`: `DolbyVisionSource` |
| `appendDolbyVisionFilterArgs`, `dolbyVisionFormatFilter`, `formatFilterSupportName` | done | `dolby_vision.rs` |
| `dolbyVisionStrippingFilterArgs` | done | `dolby_vision.rs` |
| `evaluateFelCapability`, `felCapabilitySummary`, version readers | done | `dolby_vision.rs`: `FelCapability` |
| `describeVideoFilterChain`, `evaluatePlaybackDiagnostics`, `playbackDiagnosticsSummary` | done, unverified: checked with the C++ tests' snapshots, not with a running mpv | `diagnostics.rs` |
| `rendererKindForVo`, `parseMpvVersionOutput`, property lists | missing here: `bloom-mpv` (`runtime.rs`) | |

## `AudioPolicy`

| Behaviour | Status | Rust |
|---|---|---|
| `localDecodeCodecs`, `transportCodec`, `plan`, `mpvArguments` | done | `audio.rs`; the codecs are `bloom_models::codecs` |
| `selectedSource` | done | `audio.rs` |
| `verify` | done, unverified: no real device or receiver was used | `audio.rs` |
| `deviceDriver`, `activeDriver`, `driverSupportsExclusive`, `resolveDevice`, `outputDeviceOptions` | done | `audio.rs` |
| Fallback steps and the plan after them (`PlayerController`) | done, unverified: no real device was used | `audio.rs`: `next_fallback`, `plan_with_fallbacks` |
| `parseDeviceHelp`, `diagnosticProperties` | missing here: `bloom-mpv` (`runtime.rs`) | |

## Other policy

| Behaviour | Status | Rust |
|---|---|---|
| `SubtitleAppearancePolicy`: arguments, live properties, changes, preview | done | `subtitle_style.rs` |
| Raising subtitles above the controls (new) | done | `subtitle_style.rs`: `lifted` |
| `NextEpisodeResolver::resolveBestNextEpisode` | done, without `preferredEpisode` (see below) | `episodes.rs`: `next_episode` |
| `LibrarySearchScope` | done | `search_scope.rs` |
| `MergedCatalogPolicy`: views, search, Next Up | partial: people cannot be merged, `Person` in `bloom-models` has no `source_label` | `merge.rs` |

## Left to other crates

| What | Where |
|---|---|
| Matching a frame rate to display modes, display commands | `bloom-mpv` |
| Setting names and values, track pick storage, profile and HDR arguments | `bloom-config` |
| Continue Watching order, combined libraries, letter index, audio fidelity, shuffle scopes | `bloom-models` |
| Merging server and external segments by type, reading from several sources | `bloom-services` |
| Playback and shuffle state, timers, turning settings into this crate's types | `bloom` |
| `ResponsiveLayoutPolicy` | `bloom` |
| `UpdateNetworkPolicy` | `bloom-updates` |

## Intended differences

- `NextEpisodeResolver`'s `preferredEpisode` argument is gone. Only its two tests passed one.
- Dates without an offset count as UTC, as in `bloom-models`. The C++ used the machine's zone.
- A stream without an index (-1) is passed over when ranking. The C++ could settle on it and then
  report that nothing matched.
- `match-content` and `force-hdr-experimental` were decided alike, so the input only says whether
  the output mode tone-maps.
- `verify` returns only what it found out. The C++ map also repeated the plan and the properties,
  and had a fixed sentence on object metadata; the caller has or can add those.
- Unknown evidence is `None` instead of a second `...Observable` flag.

## Changed on purpose

- The next episode's version: a folder decides only when a single version lies in it. Else the name,
  the signature and the preference choose among them. C++ took the first one listed, also when the
  server hides its paths.

## C++ behaviour kept on purpose

- Dolby Vision profiles are also guessed from file names: ` p720` reads as profile 7.
- The language in the settings matches whole tags: `eng` does not find `en-US`. Server preferences do
  match across regions.
- Any `ma` in a DTS profile name counts as DTS-HD.
- An episode without a season number sorts before season 1 and is no special.
- After a given episode, only later ones count; nothing before it is offered.
- An intro entered while auto-skip is off or playback is paused is not skipped on resuming.

## Tests

96 tests pass. Slots are the C++ test functions.

| C++ test | Status | Rust |
|---|---|---|
| `PlaybackPolicyTest`: languages, tracks | done | `tracks.rs` |
| `PlaybackPolicyTest`: HDR | done | `hdr.rs` |
| `PlaybackPolicyTest`: versions, multipart, version options | done; names of the preference are in `bloom-config` | `versions.rs` |
| `PlaybackPolicyTest`: extras, completion, screens, prefetch | done; `nextEpisodeRequestContext` checks left out | `playback.rs` |
| `PlaybackPolicyTest`: skip ranges | done | `segments.rs` |
| `PlaybackPolicyTest`: still watching, sleep timer | done | `session.rs` |
| `PlaybackPolicyTest`: shuffle | done | `shuffle.rs`, `playback.rs` |
| `PlaybackPolicyTest`: adjacent episodes and seasons | done | `episodes.rs` |
| `PlaybackPolicyTest`: Dolby Vision, FEL | done | `dolby_vision.rs` |
| `PlaybackPolicyTest`: diagnostics (3) | done | `diagnostics.rs` |
| `PlaybackPolicyTest::parsesMpvVersionOutput` | partial: version readers here, parsing in `bloom-mpv` | `dolby_vision.rs` |
| `PlaybackPolicyTest::classifiesEndFileReasons` | missing here: `bloom-mpv` | |
| `AudioPolicyTest` (15 of 17) | done | `audio.rs` |
| `AudioPolicyTest::additionalDecodeFormatsKeepAccurateFidelity` | missing here: `bloom-models` | |
| `AudioPolicyTest::parseDeviceHelpReadsMpvListing` | missing here: `bloom-mpv` | |
| `SubtitleAppearancePolicyTest` (7) | done | `subtitle_style.rs` |
| `MergedCatalogPolicyTest` (6) | done; that no member ID leaks holds by type, as no result has one | `merge.rs` |
| `NextEpisodeResolverTest` (11 of 13) | done; the two `preferredEpisode` tests are dropped | `episodes.rs` |
| `WorkspaceRoutingTest::scopedSearchInterleavesLibrariesByRank` | done | `merge.rs` |
| `ConfigManagerThemeTest::dolbyVisionArgsComposeWithHdrOutputModes` | partial: the filter is tested here, the profile arguments in `bloom-config`, the two together nowhere | `dolby_vision.rs` |
| No C++ test: auto-skip, seeking, frame rate, carried picks, season ID, audio fallback steps | new | `segments.rs`, `playback.rs`, `hdr.rs`, `tracks.rs`, `episodes.rs`, `audio.rs` |
