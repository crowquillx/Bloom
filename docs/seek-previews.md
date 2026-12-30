# Seek previews

The pictures above the seek bar. Bloom uses the server's (trickplay) if there are any. Otherwise it
makes its own from the video. Settings has a switch for each; both are on, and changes apply from
the next playback.

`crates/bloom-player/src/controller/previews.rs` chooses between the two. The page asks for a
picture with `Player::preview_at` and never waits for it.

## From the server

`crates/bloom-mpv/src/trickplay.rs` turns the server's sheets into one file of raw frames in the
cache directory. Of several sizes the largest up to 320 pixels wide is used. If the server has none,
or its data is broken, Bloom makes its own.

## Made by Bloom

`LocalSeekPreview` in `crates/bloom-mpv/src/seek_preview/client.rs` reads the file that plays a
second time. It opens no playback session and sends no reports. There is one picture for every 10
seconds of video.

On storage that fetches on demand, such as Usenet or debrid mounts, each preview can cause a large
read and disturb playback. So it is as gentle as it can be:

- **On demand.** Only pictures somebody looks at are made.
- **In batches.** Work starts 400 ms after the last new request, so scrubbing reads nothing until it
  pauses. A batch goes from its centre outwards, and what scrolled away is dropped.
- **With pauses.** One picture at a time, with a second in between.
- **After playback.** It runs only once the video has played or been paused for 5 seconds. Loading,
  buffering and errors stop it.
- **Giving up.** After a picture that failed it waits 30 seconds. The third failure ends it for this
  stream.

A picture that is not there yet is empty at first. Those that exist stay when something fails.

### What it can read

Files the server hands out as they are (direct play), with a known length of at most 24 hours. There
are no previews for transcodes, nor for Dolby Vision without an HDR10 or HLG picture in it, such as
profile 5: the software filter cannot convert its colours. Other HDR is tone-mapped. The embedded
Linux player has previews only with `BLOOM_LINUX_LIBMPV_ENABLE_TRICKPLAY=1`.

### The helper process

The pictures come from a second Bloom process, `bloom --seek-preview-helper`
(`crates/bloom-mpv/src/seek_preview/helper.rs`), so neither a crash nor a slow file touches
playback. It has a libmpv of its own without window, sound, subtitles, scripts or the user's mpv
settings, and runs at low priority. It decodes in software with two threads, jumps to keyframes and
reads almost nothing ahead.

- The address and headers go through standard input, so no process list shows them. Logs have only
  the stage that failed. TLS certificates are checked.
- The helper gives up on a frame after 8 seconds, and Bloom on the helper after 10. It ends with
  Bloom, also if Bloom crashes.
- Pictures are JPEG files of at most 320 × 180 and 1 MiB, 128 MiB together. Bloom decodes each one
  before it shows it.

They lie in a private directory of this playback under `seek-previews` in the cache directory, and
go when another file plays or playback ends. What a crash left behind is removed at a later start,
unless another Bloom still uses it.

## Building and testing

The helper needs libmpv; without it Bloom makes no previews. The HDR filter needs FFmpeg with
`zscale` (libzimg). Every package runs `bloom --seek-preview-helper --self-test`, which sends a
made-up frame through that filter.

The portable and Flatpak builds of mpv have no scripting and so no `ytdl` option. The helper accepts
that; the `seek-preview-no-scripting` check in `flake.nix` keeps it so.

`crates/bloom-mpv/tests/player/seek_preview.rs` runs the helper: always a stand-in, and the real one
when `BLOOM_LIBMPV` names a libmpv, as in `nix flake check`. The videos are described in
`tests/fixtures/README.md`. The player's side is tested in `crates/bloom-player`.
