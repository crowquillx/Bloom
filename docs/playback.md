# Playback

How Bloom plays something: which mpv it uses, how a title starts and ends, and the rules for tracks,
versions, episodes and interruptions.

| Crate | Part |
| --- | --- |
| `bloom-policy` | Decisions without I/O: tracks, HDR, versions, completion, audio, segments, autoplay |
| `bloom-player` | The state machine that carries them out: `Player` in `crates/bloom-player/src/player.rs`, its thread in `crates/bloom-player/src/controller/` |
| `bloom-mpv` | mpv itself, the display, sound outputs and seek previews |
| `bloom-services`, `bloom-jellyfin`, `bloom-silo` | Playback sessions, streams and reports |
| `bloom` | The player page (`crates/bloom/src/screens/player.rs`) and what follows it (`crates/bloom/src/screens/after.rs`) |

No call of `Player` waits: it is queued for the player's thread, and the page reads the published
`PlayerState`. Only `Player::shutdown`, when Bloom quits, waits a bounded time. A new rule about
*what* should happen belongs in `bloom-policy`, where it is tested without mpv, a server or a
display.

More detail: [audio](audio.md), [Dolby Vision](dolby-vision.md), [HDR and refresh rate on
Linux](linux-hdr.md), [segments](media-segments.md), [seek previews](seek-previews.md), [key and
controller bindings](input-bindings.md), [settings](config.md).

## Backends

`crates/bloom-mpv/src/factory.rs` picks one of three. All implement `PlayerBackend`.

| Name | Where | Picture |
| --- | --- | --- |
| `win-libmpv` | Windows, always | libmpv draws into a child window of Bloom's |
| `external-mpv-ipc` | Linux, by default | mpv's own window, controlled over IPC |
| `linux-libmpv-opengl` | Linux, experimental | libmpv draws in software into Bloom's window |

On Linux the `BLOOM_PLAYER_BACKEND` variable comes first, then `settings.playback.player_backend` in
`app.json`, then the default. `BLOOM_ENABLE_WAYLAND_LIBMPV=1` makes the embedded player the default.
An unknown name means `external-mpv-ipc`. Windows ignores all of this with a warning.

`BLOOM_LIBMPV` names another libmpv to load. Without libmpv, Linux uses external mpv, and Windows
says so when playback starts. Errors on Windows never switch to another backend.

The mpv program is the one a package put beside Bloom, else `mpv` on `PATH`. `settings.mpv.path` in
`app.json` names another one.

### External mpv lifecycle and IPC

`crates/bloom-mpv/src/process.rs` never waits for mpv. A new playback asks the old mpv to quit and
starts once it is gone; Stop forgets a start that waits. Quitting goes from the `quit` command to
terminate (after 750 ms) to kill (after another 750 ms). Without an IPC connection it begins with
terminate.

Each launch has an endpoint of its own. On Linux that is a socket in a directory only the user can
open: `$XDG_RUNTIME_DIR/bloom`, else one in the cache or temporary directory. On Windows it is a
named pipe. Bloom runs once per user: another launch brings the first window forward and ends
(`crates/bloom/src/alone.rs`). Profiles for trying things out (`--test-mode`, `BLOOM_PROFILE_DIR`)
are exempt, and separate endpoints keep their mpv processes apart.

Other users of the computer can read a process's command line, and stream addresses and HTTP headers
carry credentials. Bloom therefore starts external mpv idle (`--idle=once`) and sends both over the
private endpoint once connected (`crates/bloom-mpv/src/process/program.rs`). It also turns mpv's
`ytdl` off there: when a stream fails to open, mpv would run yt-dlp with the address on that command
line.

Limits: connecting is tried every 100 ms, for 5 seconds and at most 50 times. At most 256 commands
wait (the oldest is dropped), and a message may have 1 MiB. mpv's console output is thrown away.
Logs never hold addresses or credentials: `crates/bloom-mpv/src/redact.rs` replaces them in what mpv
reports.

### Embedded on Windows

`crates/bloom-mpv/src/windows.rs` gives mpv a child window (`--wid`) and always uses `vo=gpu-next`.
The child window covers whatever Bloom's own window draws there, so the controls and any other
overlay need a transparent top-level window above it. Showing or hiding them must not resize or move
the video. The child window follows Bloom's once moving or resizing settles. Repeated UI polls
with the same viewport do not reposition the Windows video and controls. The native window hook
still tracks moves of the parent even when its size stays the same.
If the controls window fails to open, Bloom stops playback, returns to the previous page and
shows an error. Starting playback again tries to open a new controls window.

The mpv profile chooses how to render: `auto` leaves it to mpv, `d3d11` or `vulkan` fixes it. 10-bit
output (`d3d11-output-format=rgb10_a2`) works with `d3d11` only. Of the commands Bloom sends, only a
failed load ends playback; any other failure is logged.

mpv's own log is included from `warn` up. `BLOOM_WINDOWS_LIBMPV_MPV_LOG` takes another level
(`info`, `v`, `debug`, `trace`, or `no`).

### Embedded on Linux

`crates/bloom-mpv/src/linux.rs` lets libmpv draw RGBA frames in software, with software decoding.
There is no HDR output and none of `gpu-next`'s scaling or Dolby Vision, so the display stays in
SDR. It is for trying things out; external mpv is the supported path. When it cannot draw, Bloom
goes on with external mpv, once.

- `BLOOM_LINUX_LIBMPV_DEBUG=1` logs more; `BLOOM_LINUX_LIBMPV_MPV_DEBUG=1` with it includes mpv's
  debug messages.
- `BLOOM_LINUX_LIBMPV_ENABLE_TRICKPLAY=1` turns seek previews on, and
  `BLOOM_LINUX_LIBMPV_ENABLE_STATS_HOTKEYS=1` the statistics.

## mpv options

Later options win. The order is (`crates/bloom-player/src/controller/launch.rs`):

1. Bloom's own (`Config::mpv_base_args`): no on-screen controller, the cache, reconnecting, a silent
   output while no device is there, and the user's `mpv.conf`, `input.conf` and `scripts` from
   Bloom's `mpv` directory (`~/.config/Bloom/mpv` on Linux)
2. the mpv profile: the series', else its library's, else the default one
3. HDR hints, the subtitle look, startup buffering, display sync and the screen to use
4. the audio plan
5. the Dolby Vision filter

The built-in profiles are "Low Quality", "Medium Quality" (the default), "High Quality", "ArtCNN",
"ArtCNN-Deband", "nnedi3" and "nnedi3-deband". Bloom copies their shaders and fonts to its `mpv`
directory. A profile cannot set options Bloom needs for itself, such as `vo`, `hwdec`, `wid`,
`input-ipc-server` or anything starting with `vulkan-` or `d3d11-` (`is_bloom_managed` in
`crates/bloom-config/src/mpv_args.rs`). It has its own fields for the decoder, output and renderer.
mpv's profiles `fast` and `high-quality` are allowed.

## Starting a title

A `PlaybackRequest` names the title, not a stream. The player finds the library and season if they
are missing, for at most 8 seconds, then asks the server, picks the version and tracks, prepares the
display and starts mpv. Only the newest request counts. A failed request while something else plays
reports the error and leaves that playing.

The display comes first: HDR, then the refresh rate, then the wait from the settings if the mode
changed. HDR goes first because it can reset the mode. Where the display runs at the video's own
rate, mpv gets `--video-sync=display-resample` and that rate. A display command that fails does not
stop playback.

mpv has 30 seconds to open the file, 300 with "Remote mount" buffering. Rebuffering may take 60
seconds. After that the title fails.

### Versions

"Preferred version" in the settings decides between several files
(`crates/bloom-policy/src/versions.rs`):

- Highest quality (the default): most pixels, then HDR, bitrate and size.
- Smallest: size, then bitrate and pixels.
- Ask every time: a menu before playback. Where nobody can answer, such as for the next episode, it
  means the highest quality.

The next episode uses the counterpart of the last version: the only one in the same folder, else the
same name, the same video format, or the preference. Switching in the player keeps the position.
Titles in several parts offer no switch there.

### Titles in several parts

Parts play as one title with one timeline: seeking, resuming, recovery and the completion threshold
all use it. The server is told about the part that plays. mpv gets the later parts once it opened
the first; under load it could otherwise begin with the wrong one. Seeking to another part asks the
server for a fresh stream. When the length of an earlier part is unknown, seeking stays within the
playing part.

On servers whose unused sessions expire (Silo), the next part's session is opened only 20 seconds
before the end.

## Position and reports

`crates/bloom-player/src/controller/reports.rs` sends start, progress every 10 seconds (every minute
while paused), pause, resume and one stop, in order and one at a time.

Until playback reached the position it starts at, reports carry that position. Stopping while a
title loads therefore keeps its resume point.

"Mark as watched" (90 % by default) decides whether an ended title leads to the next screen. Bloom
does not mark anything as watched on the server because of it; the server decides from the reports.

A whole file seeks anywhere. A stream the server makes, such as a transcode, holds only what was
produced from its start on, so a seek outside mpv's cache asks the server for a stream from there.
One such request runs at a time and what the viewer wants meanwhile is merged into the next.

## Audio and subtitle tracks

The first of these that fits the file wins, separately for audio and subtitles (`resolve_tracks` in
`crates/bloom-policy/src/tracks.rs`):

1. what the request itself asks for
2. what the viewer picked in Bloom for this season or movie
3. the server's preferences, unless "Use my server's language preferences" is off
4. the languages from Bloom's settings
5. the server's default stream, the file's default, then the first audio track; for subtitles a
   forced one, then none

**A track picked in Bloom always beats the server.** A pick on one episode holds for its season. It
is saved with what the track is (language, title, codec, channels, forced), because the next file
may number its tracks differently. Language and role must match: a commentary is no replacement for
the main sound, nor a signs-only track for full subtitles. A new season takes over the picks of the
one before while it has none.

A language in the settings matches whole tags, so `eng` does not find `en-US`. The server's
preferences accept another region of the same language.

- Silo names the audio track it resolved and remembers picks. A pick in Bloom is sent back 1.5
  seconds after the last change, under the account it was made with, for an episode's series or for
  the movie.
- Jellyfin has language preferences and a subtitle mode for the account. Bloom reads them and does
  not write them.

Picks and the subtitle delay are in `track_preferences.json`, separately for each server connection.
Nothing is written for a track Bloom chose itself. A damaged file, or one of an unknown version, is
kept as a backup and Bloom starts a new one.

If a pick needs a new stream and the server refuses it, the old track plays on and the pick is
undone.

### Subtitle files

Files beside the video and downloads are loaded with mpv's `sub-add` once they are selected. When
the stream has credentials in its headers, a subtitle from another server is not opened: mpv would
send them there.

The delay is per season or movie and goes in steps of 1 ms.

## Subtitle appearance

Settings has the look of text subtitles; the size is in the player's panel, too. A change applies at
once. A field left at Default sets nothing, so the mpv profile stays in charge of it. The rest maps
to mpv in `crates/bloom-policy/src/subtitle_style.rs`:

| Field | mpv |
| --- | --- |
| Size (75–200 %) | `sub-scale` |
| Font | `sub-font` |
| Text colour | `sub-color` |
| Outline: off, thin, medium, thick | `sub-border-size` 0, 1.2, 2.4, 3.6; `sub-border-color` |
| Shadow: off, soft, medium, strong | `sub-shadow-offset` 0, 0.75, 1.5, 2.5; `sub-shadow-color` |
| Background box | `sub-border-style=opaque-box`, its colour in `sub-border-color`; no outline or shadow then |
| Raise | `sub-pos` |
| Apply to styled subtitles | `sub-ass-override=force` |

While the controls cover the lower part of an embedded picture, `sub-pos` is raised far enough to
clear them, never lowered, and put back when they go. With the settings panel open on a TV subtitles
stay where they will be, as that is where their look is chosen.

Restyling styled subtitles is off by default, because it also changes signs and typesetting. The
ArtCNN and nnedi3 profiles set `sub-ass-override=no`; mpv then moves and scales no image subtitles
either.

On Silo the profile's appearance on this device is used until the viewer changes it in Bloom; from
then on Bloom's is sent to the server (`crates/bloom-services/src/subtitle_appearance_sync.rs`).

## Searching for subtitles

"Find subtitles online" in the player's panel searches through the server. It shows where the server
and the account allow it. The list starts in the language picked last, else the preferred subtitle
language, else the audio's, else English. The work is in `crates/bloom/src/live/subtitles.rs` and
`crates/bloom-services/src/playback/subtitle_search.rs`.

- A download is sent once and never repeated, because it changes something on the server.
- Silo answers with the stored subtitle. Jellyfin saves a file beside the video, so Bloom reads the
  item up to six times, two seconds apart, until it lists a new subtitle in that language. If it
  never does, the message says that it will be listed the next time.
- The download is selected, unless the viewer picked another subtitle meanwhile. It is saved as the
  season's pick only once mpv shows it. After 15 seconds, or 45 when a new stream is needed, it
  counts as failed and the old subtitle stays.
- When the stream changes during a download, it has to be chosen again.

## Syncing subtitles to the audio

Silo can match an external or downloaded text subtitle to the sound. "Match to the sound" in the
panel appears when the server offers it for the selected subtitle. Jellyfin has no such thing. The
steps are in `crates/bloom/src/live/retiming.rs`.

- Bloom asks for the job's progress every 3 seconds, for 5 minutes. The job itself goes on at the
  server; starting it again finds it.
- When the server syncs new subtitles by itself, Bloom looks once more 4 seconds after loading one.
- New timing means loading the same address again. The old copy stays on screen until the new one is
  there. If that takes over 10 seconds, the new timing applies the next time the subtitle loads.
- A matched subtitle plays with a delay of its own, first 0: the season's delay made up for the same
  error and would count twice. "Original timing" brings both back.

## The player page

On a TV the controls stay away until a button is pressed. Left and Right seek 10 seconds at once,
Confirm pauses. Up or Down bring the controls up; they go after 3.5 seconds, or 1.8 for the seek bar
alone, and stay while paused. A TV shows the chapters as a row of pictures, a desk as a list behind a
button. The previous chapter is the start of this one, unless that was less than 3 seconds ago. Back closes one thing at a time (search, panel, Skip offer, controls)
and then leaves. On a desk the controls come with the mouse. The page is specified in
[DESIGN.md](rewrite/DESIGN.md).

With external mpv the picture is in mpv's own window and this page is its remote control, so its
controls never hide. While mpv's window covers Bloom, a controller does only what needs no visible
button (`works_unseen`), such as pause, seek, volume, skip and cycling tracks. mpv's own keys can
send Bloom `script-message` commands, such as `bloom-skip-intro` or `bloom-next-item`; [input
bindings](input-bindings.md) lists them. What the viewer has to know then shows on mpv's on-screen
display.

The volume goes to 200 %; above 100 % mpv amplifies.

## Up Next

While an episode plays, Previous and Next go to its neighbours, across seasons. The next unwatched
episode is looked up at 70 %, so that Up Next opens at once.

Up Next opens when an episode ended or was left past the "Mark as watched" point, never after an
error. The countdown (10 seconds, 5 to 30 in the settings) runs with "Autoplay next episode" on;
looking at other episodes ends it. Without a next episode the page says that the viewer is caught
up, and suggests other titles.

After 3 episodes in a row that started without any input, Up Next asks "Still watching?" and starts
nothing. The settings offer 2 to 5, or never. A resting pointer is no input: it has to move by 8
pixels.

The display keeps its HDR mode and rate during Up Next, so it does not switch twice between
episodes.

### Sleep timer

15, 30, 45, 60 or 90 minutes, or the end of the episode or movie. Minutes count only while the video
plays, and the timer goes on with the next episode. When it runs out, playback pauses for 30 seconds
and asks; any input ends the timer. Otherwise playback stops, and nothing follows it. The settings
can give every new playback a timer.

### After-movie screen

A movie that ended past the "Mark as watched" point leads to a page with its rating, where the
server takes one, and similar titles. The display goes back to normal when the page is left, when
the screensaver starts, or after 5 minutes.

## Shuffle

A series, season, library or collection can be shuffled. Silo keeps the shuffle on the server; for
Jellyfin Bloom queues random pages of 50 titles, and nothing repeats until all have played
(`crates/bloom-player/src/shuffle.rs`).

Each pick plays from its beginning. The server keeps its resume point: reports carry that until
playback has passed it. Each episode uses its own season's tracks. After a pick Up Next shows the
next one, and "Shuffle again" draws another. Next in the player skips to it. Starting anything else,
stopping early or an error that is left ends the shuffle.

## Extras

Trailers and other extras (`ContentKind::Extra` in `crates/bloom-policy/src/completion.rs`) start at
the beginning, save no tracks or delay, and nothing follows them. Reports name only the extra, so
the movie or series it belongs to is not touched.

## Interruptions

- **Short ones** are up to mpv: it reads ahead ("Video buffer", 500 MB by default, up to 2048), and
  FFmpeg reconnects with growing pauses. On Windows Bloom turns off mpv's own HTTP client
  (`--curl-enabled=no`), as that gives up on a dropped transfer at once. A profile can turn it on
  again.
- **A stream that ends early** looks like the end of the file. The embedded players compare it with
  recent stream errors (`crates/bloom-mpv/src/libmpv/stream_failure.rs`). An end within 2 seconds of
  the known length always counts as the end.
- **A lost server** is asked every 5 seconds until it answers, with no limit; then the title goes on
  where it was, on a fresh stream. "Recover interrupted playback" turns this off.
- **A stream that keeps breaking** is started again at once, then after 5 seconds, at most 5 times
  in a row. Then the error stays, with "Try again". 30 seconds of playback begin the count anew.
- **An ended sign-in** is reported and not retried.

Pausing and waiting for data are kept apart. Pausing during rebuffering shows as paused, and
resuming waits for data again if it has to. Seeks and track changes go to mpv at once, except before
it opened the file.

**Startup buffering.** "Remote mount" is for storage that fetches on demand. It starts paused and
begins to play with 60 seconds in the cache. It can be set for a single library.

## When playback ends

mpv says why a file ended. An error is never the end of the title: it marks nothing and opens no Up
Next.

The state changes only once mpv is gone, so the next title never meets the last one's window. The
display goes back afterwards: HDR off, 300 ms, then the refresh rate. If that fails it is tried
again after 5 seconds, 30 seconds and 2 minutes. A screen that is switched off gets it when it is
back on. Quitting Bloom reports the stop and puts the display back, in bounded time. After a crash
nothing restores the display: doing so at the next start could undo what the user set since.

## Sounds and theme songs

Interface sounds and the theme on a series page have mpv players of their own without a picture
(`UiSounds`, `MpvThemeAudio`). Each new sound goes to the chosen [output
device](audio.md#output-device-selection), and a theme that plays moves along when another is
chosen. A video silences the theme. Interface sounds stop for good, until Bloom starts again, when
mpv does not start or has broken off three times.

## Troubleshooting

- Log categories start with `bloom.playback`. "Starting mpv with profile" names the profile and HDR
  decision, and "Playback diagnostics" what mpv really uses, 1.5 and 8 seconds after the file
  opened.
- `mpv.conf` and `input.conf` belong in Bloom's `mpv` directory, not in mpv's own. Settings can make
  a profile from an existing `mpv.conf`.
- Wrong tracks: a saved pick beats every setting. Look for the season or movie in
  `track_preferences.json`.
- To see whether the embedded player is at fault on Linux, start with
  `BLOOM_PLAYER_BACKEND=external-mpv-ipc`.
