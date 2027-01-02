# Parity: bloom-player

C++ reference: `src/player/PlayerController.*`, `ShuffleSession.*`, `ThemeSongManager.*`,
`src/ui/ScreensaverController.*`, and what `EmbeddedPlaybackOverlay.qml`, `UpNextScreen.qml` and
`AfterMovieScreen.qml` use of them. Rust paths are under `crates/bloom-player/src`; a name without
a folder is in `controller/`. Pure decisions live in `bloom-policy`, mpv, displays, sound devices
and preview generation in `bloom-mpv`.

"Done" means tested against a fake server, a fake mpv and a manual clock, unless a row says "real
mpv": mpv 0.42.0 from nixpkgs with null outputs. Nothing here ran on Windows, against a live
Jellyfin or Silo server, on a real or HDR display, with an audible device or a receiver, or with
video embedded in Bloom's window.

## Handle

| Behaviour | Status | Rust |
|---|---|---|
| `Player`: cloneable, methods return at once, a thread owns the state machine | done, real mpv | `../player.rs`, `mod.rs` |
| One `PlayerState` for the overlay, one-off `PlayerEvent`s | done, real mpv | `../state.rs`, `mod.rs`: `publish` |
| Position updates change plain fields; lists and artwork are shared, not copied | done; the cost was not measured | `../state.rs` |
| Quit within a limit: last report, mpv, display, volume | done, real mpv; also with a server that never answers | `../player.rs`: `shutdown`, `mod.rs`: `close` |
| Stream addresses and headers stay out of logs, errors and `Debug` | done | `launch.rs`, `../state.rs`: `TrackOption` |

## Starting

| Behaviour | Status | Rust |
|---|---|---|
| `requestPlayback`: resume, restart, start position on the title's timeline, only the latest request counts | done, real mpv | `request.rs` |
| Version: best match, saved affinity, preference, "ask" with answer or cancel | done | `request.rs`: `choose_version` |
| Switching version during playback at the same place | done | `request.rs`: `switch_version` |
| Titles in several parts, missing parts skipped, one timeline | done, real mpv | `title.rs`: `lay_out`, `part_at`; `request.rs`: `play_parts`, `activate_part` |
| Later parts opened shortly before they play where sessions expire (Silo) | done | `request.rs`: `request_deferred_part` |
| Library and season looked up when missing, 8 s limit, then playback starts anyway | done | `request.rs`: `find_library`, `find_season` |
| mpv profile by series, library, default; profile arguments and `--bloom-*` markers | done | `launch.rs` |
| Read-ahead before a remote mount starts (60 s of data) | done | `launch.rs`, `events.rs`: `finish_initial_cache` |
| Limits: loading 30 s (300 s on a remote mount), buffering 60 s | done | `phase.rs`, `events.rs` |
| Dolby Vision fallback and enhancement layer arguments; profile 5 goes out as HDR, unlike in Qt | done, tried with a made-up profile 5 file and a virtual HDR screen | `launch.rs`: `with_dolby_vision_args` |
| Embedded player that cannot draw is replaced by external mpv once | done, unverified: only with a fake | `mpv.rs`, `launch.rs`: `swap_backend` |
| Artwork, title, subtitle line, chapters, versions for the overlay | done | `../state.rs` |

## Display

| Behaviour | Status | Rust |
|---|---|---|
| HDR on, then refresh rate, then the settle delay, then mpv | done, with test commands and a stand-in desktop | `launch.rs`: `apply_display_settings` |
| Restore: HDR off, 300 ms, then the refresh rate; at once when HDR failed. Also after a stop while the display still switches. What did not go back is asked again after 5 s, 30 s and 2 min, and a screen that is off as soon as it is back (new) | done, as above | `terminal.rs`: `restore_display` |
| HDR shown as SDR leaves HDR alone | done | `launch.rs` |
| Linux (new): mpv opens on the switched screen, sends HDR unasked where the desktop needs that; the embedded player leaves HDR off | done | `launch.rs`: `send_hdr_unasked` |
| A failing display command does not stop playback | done | `launch.rs` |
| Restore held back for Up Next, a replacement title and the after-movie screen (5 minutes at most) | done | `terminal.rs` |

## Playing

| Behaviour | Status | Rust |
|---|---|---|
| States and what leads from one to the next | done | `phase.rs`: `next_state` |
| Pause, resume, stop, seek, relative seek | done, real mpv | `mod.rs`, `replan.rs`, `terminal.rs` |
| Seek into another part, both ways; resume, recovery and retry in a later part (new) | done, real mpv | `replan.rs`: `ask_for_part` |
| Seeks before mpv opened a file wait for it, and only for that | done, real mpv | `phase.rs`: `Loading`, `replan.rs`: `Then` |
| Pausing while mpv waits for data | done | `events.rs`: `pause_changed`, `starved_changed` |
| Seek in a server stream: inside what is there, or a new stream | done, unverified: no live server | `replan.rs` |
| A seek, or several steps in a row, while a new stream is on its way applies to that one too (new) | done, unverified as above | `replan.rs`, `tests/streams.rs` |
| New stream for a track the current one lacks; refused picks go back to what plays | done, unverified as above | `replan.rs`, `tracks.rs` |
| Chapters: list, current one, next, previous, jump. Next and previous go through the list on screen, as a stream the server makes has none of its own; mpv is asked only without a list | done | `segments.rs` |
| Intro, recap and credits: skip button, automatic skip once per range | done | `segments.rs` |
| Volume 0 to 200, mute, saved 250 ms after the last change | done | `volume.rs` |
| Audio delay, deband, ASS override, statistics and their pages, keys for mpv | done | `mod.rs`, `../player.rs` |
| `BLOOM_LINUX_LIBMPV_ENABLE_STATS_HOTKEYS`, `BLOOM_LINUX_LIBMPV_ENABLE_TRICKPLAY` | done | `mod.rs`: `show_stats`, `previews.rs` |
| mpv messages `bloom-skip-intro`, `-skip-outro`, `-next-item`, `-sleep-timer`, `-subtitle-size` | done | `events.rs`: `script_message` |
| Cached range and buffering percentage | done | `events.rs`, `replan.rs` |
| Embedded video: attach, viewport, Linux frames | passed through to the backend; unverified: no window | `../player.rs` |
| `embeddedVideoShrinkEnabled` | dropped: nothing in the QML could turn it on | |

## Tracks and subtitles

| Behaviour | Status | Rust |
|---|---|---|
| Order: explicit pick, saved season or movie pick, server preference, setting, file default | done | `tracks.rs`: `resolve` |
| Picks saved per season or movie, matched in other files | done | `tracks.rs`: `save_pick` |
| Picks carried into the next season, saved once it plays | done | `tracks.rs`: `save_carried_preferences` |
| Picks written to the server after 1.5 s, for the account that made them | done, unverified: no live server | `tracks.rs`: `write_soon` |
| Stream numbers translated to and from mpv's | done, real mpv for audio | `title.rs`: `Part`, `tracks.rs` |
| Choosing tracks on a detail page | done | `../player.rs`: `resolve_tracks`, `choose_track` |
| External subtitle files, loaded when picked | done, real mpv | `subtitles.rs` |
| Downloaded subtitles: load, select, time limits, saved once shown | done | `subtitles.rs`: `add_downloaded_subtitle` |
| Re-timed subtitle loaded again without a gap | done | `subtitles.rs`: `reload_selected_subtitle` |
| Subtitle delay per season or movie, or per re-timed file | done | `subtitles.rs`: `set_subtitle_delay` |
| Appearance at start and at once when changed; size steps; settings preview | done | `subtitles.rs`, `../player.rs`: `subtitle_preview` |
| Subtitles move above the controls while these are up (new) | done with embedded mpv only; not looked at in a real window | `subtitles.rs`: `lift_subtitles` |
| Searching for, downloading and re-timing subtitles on the server | not here: `bloom-services` and `bloom` | |

## Sound

| Behaviour | Status | Rust |
|---|---|---|
| Output plan placed after the profile's options | done | `audio.rs`: `audio_plan` |
| Steps down: exclusive to shared, passthrough to PCM, chosen device to System Default | done, unverified: no real device | `audio.rs`: `audio_output_event`, `verify_audio` |
| Device disappears and comes back; default device changes | done, unverified as above | `audio.rs`: `audio_devices_changed` |
| Choosing a device without a restart; list before the first playback | done, unverified as above | `audio.rs` |
| Exclusive mode (WASAPI only) | done, unverified: no Windows machine | `audio.rs` |
| Status and notices for the overlay | done | `audio.rs`: `update_audio_status` |
| `audioDiagnostics`, `availableAudioDevices` | not published: no QML reads them. The player uses the data itself | `audio.rs` |

## Seek previews

| Behaviour | Status | Rust |
|---|---|---|
| The server's sheets first, read when somebody looks | done, unverified: no live server | `previews.rs`: `load_trickplay` |
| Bloom's own frames when there are none | done, unverified: only with a fake helper here | `previews.rs`: `use_local_previews` |
| Suspended while playback buffers; new stream keeps frames | done | `previews.rs` |
| `trickplayPreviewUrlAt` | `Player::preview_at` returns the frame; `preview_revision` says when to ask again | `../player.rs` |

## Server reports and recovery

| Behaviour | Status | Rust |
|---|---|---|
| Start, progress every 10 s and every 60 s while paused, pause, resume, one stop | done, real mpv and a fake server | `reports.rs` |
| Stopping or failing before the start position was reached keeps the resume point | done | `reports.rs`: `place` |
| Reports in order; a slow server gets the latest position | done | `reports.rs`: `send_reports` |
| Lost session starts again, ended session stops playback | done, unverified: no live server | `reports.rs`: `session_lost` |
| Interrupted stream: ask the server every 5 s, go on at the same place | done, unverified as above | `recovery.rs` |
| A stream that keeps failing: 5 s between restarts, the error with Retry after 5 | done | `recovery.rs` |
| Retry and leaving an error | done | `recovery.rs`: `retry`, `clear_error` |

## After a title

| Behaviour | Status | Rust |
|---|---|---|
| Completion threshold decides between Up Next, after-movie screen and nothing | done, real mpv for a movie | `terminal.rs`, `next.rs` |
| Next episode prefetched at 70 %, looked up at the end otherwise | done | `next.rs` |
| Up Next opens before the player surface goes | done | `next.rs`: `open_up_next` |
| Countdown and its choices | done; the UI ticks it once a second while the screen shows | `../up_next.rs` |
| Previous and next episode, across seasons | done | `next.rs`: `find_neighbours` |
| Still watching: asks after the set number of episodes; input resets the count | done | `sleep.rs`: `asks_still_watching` |
| Sleep timer: durations, end of item, countdown with pause, cancel by input | done | `sleep.rs` |
| Input in the UI counts as a sign of life | the UI calls `note_input`; `PointerPresence` ignores jitter | `../pointer.rs` |
| Shuffle on the server or here, skip, Up Next, resume points kept | done, unverified: no live server | `../shuffle.rs`, `shuffling.rs` |
| Recommendations on Up Next and the after-movie screen | not here: `bloom` | |

## Theme songs and screensaver

| Behaviour | Status | Rust |
|---|---|---|
| Theme song of a series, fade out, repeat, volume, silence during a video, following the output device while it plays (new) | done, unverified: never heard | `../theme_song.rs` |
| Single-use addresses (Silo) downloaded whole, with size and time limits | done here; the limits themselves are the API's to keep | `../theme_song.rs`, `../api.rs` |
| Screensaver: timeout, input, window, login, playback, settings | done | `../screensaver.rs` |
| `BLOOM_SCREENSAVER_DEBUG`, `BLOOM_SCREENSAVER_DEBUG_TIMEOUT_MS` | done | `../screensaver.rs` |
| Screensaver pictures and focus memory | not here: UI | |

## Settings read

All take effect here: playback volume and mute, completion threshold, autoplay, automatic skip of
intro and outro, recovery, version preference, default audio and subtitle track, server track
preferences, audio delay, output, exclusive mode and passthrough, HDR and its output mode, refresh
rate matching and its delay, Dolby Vision fallback, mpv profiles and arguments, startup buffering
per library, subtitle appearance, server and local previews, still-watching count, default sleep
timer, theme song volume and repeat, screensaver switch, mode and timeout. The autoplay countdown's
length goes from the UI to `UpNextCountdown`.

## Intended differences

- The C++ never applied the shuffle's resume floor, because of a wrong condition. `docs/playback.md`
  asks for it, so it works here.
- The old autoplay path that waited for playback info could not be reached any more and is gone.
  So are `playTestVideo`, the `playUrl` variants, `setTrickplayPreviewPositionSeconds` and
  `trickplayPreviewUrl`, which no QML calls.
- A next episode that arrives after the connection changed, or is the one that just played, ends the
  wait and puts the display back.
- `retry` also works for a request that never started.
- A failed request while something else plays reports an error and leaves that playing.
- Recovery before the first position goes on from the requested start, and so do stop and progress
  reports, which said 0 in the C++ and erased the server's resume point.
- Recovery stops after 5 restarts that did not play for 30 s. The C++ restarted a broken file for
  ever, without a pause.
- Seeks and track picks go out at once while mpv rebuffers; the C++ kept a seek for the next time.
  An intro at 0 that is learnt of during the first buffering is skipped.
- A pause while mpv waits for data shows and is reported as one.
- Seeking crosses the parts of a title, and segments are published on the title's timeline.
- Later parts are added to mpv's playlist once the first one is open, not when mpv runs: under load
  mpv began with the second part.
- A later part the server cannot open is asked for again every 3 s.
- Changing the connection drops a request that is still open.
- Artwork is an `ArtworkRef`, not an address. Preview frames are values, not `image:` addresses.

## C++ behaviour kept on purpose

- `shuffle_active` is already true while a shuffle starts.
- `--vo` among a profile's extra arguments is ignored; the profile's own field decides.
- Turning HDR on also remembers the refresh rate, so that is set again afterwards.
- Unsent track preference writes are dropped on quitting; the local pick is already saved.

## Tests

Names are C++ test functions in `PlayerControllerAutoplayContextTest`, unless a file is given. All
Rust tests are under `controller/tests/`, unless a path is given.

| C++ | Status | Rust |
|---|---|---|
| Up Next, next episode, after-movie, stop and replacement, terminal states | done | `endings.rs`, `playing.rs` |
| Display preparation, parking and release | done | `display.rs` |
| Requests, versions, parts, library lookup, remote mount, extras, end-file errors, fallback | done | `starting.rs`, `endings.rs` |
| Track picks, carry, writes, defaults, languages, track numbers | done | `tracks.rs` |
| `serverStreamReplansKeepTheSourceTimeline`, `inPlaceReloadKeepsHeadersPlaylistAndOrigins` | done | `streams.rs` |
| Subtitle files, delay and appearance | done | `subtitles.rs`, `playing.rs`, `tracks.rs` |
| Audio plan, devices, fallbacks | done; the plan, the output mpv opened and every fallback are logged | `sound.rs` |
| Before the first picture, rebuffering, parts, failing streams (new) | done | `interruptions.rs` |
| Skipping, switches, previews, heartbeat, session loss, recovery, retry, neighbours | done | `playing.rs` |
| Still watching and sleep timer | done | `sleeping.rs` |
| `pointerJitterIsNotInput` | done | `../../pointer.rs` |
| Shuffle | done | `shuffled.rs` |
| `autoplayPlaybackInfo*`, `autoplayToneMap*`, `staleAutoplay*`, `autoplayDescriptorWait*` | dropped with the unreachable path; saved picks and defaults for the next episode are tested in `tracks.rs` | |
| `autoplayRetainsDescriptorForLocalPreviews`, `staleNativeAudioSwitch*` | dropped as written: they drive the same path. Local previews and late replan answers are tested | `playing.rs`, `tracks.rs` |
| `nextEpisodeIgnoresMismatchedSeries` | dropped: each lookup gets its own answer, so another series' cannot arrive | |
| `playbackServiceReportsMissingProvider`, `playbackInfoDirectStreamUrlIsPreferred` | not here: `bloom-services` | |
| `stillWatchingSettingsNormalize`, `configTrackLanguageSelectionCanonicalizesAliases` | not here: `bloom-config` | |
| `playbackShortcutKeysCountAsInput` | done in `bloom`: every key and button counts | `bloom`: `app.rs`, `live/controls.rs` |
| `embeddedVideoShrinkToggle*` | dropped with the toggle | |
| `ShuffleSessionTest` | done; `startIsRefusedWithoutSupport` in `shuffled.rs` | `../../shuffle/tests.rs` |
| `SubtitleSearchTest`, `SubtitleSyncTest`: player parts | done; the rest belongs to `bloom-services` and `bloom` | `subtitles.rs` |
| `UpNextRecommendationsViewModelTest`, `ScreensaverFocusMemoryTest` | not here: `bloom` | |
| Theme songs, screensaver timing, countdown, quitting (new, C++ had none) | done | `../../{theme_song/tests,screensaver,up_next}.rs`, `endings.rs` |
| Whole player with a real mpv (new) | done | `../../../tests/real_mpv.rs` |

201 tests pass, and 3 with a real mpv. Without this variable those 3 say so and do nothing:

```sh
BLOOM_TEST_MPV="$(nix build --no-link --print-out-paths nixpkgs#mpv)/bin/mpv" \
  cargo test -p bloom-player --test real_mpv
```
