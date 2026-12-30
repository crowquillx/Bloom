# Configuration

`bloom-config` owns the settings, saved servers, mpv profiles, key bindings, log and credential
store. `Config` (`crates/bloom-config/src/config/mod.rs`) is the only way to the settings file. The
exact key, default and range of every setting, with its getter, is in
[the parity list](rewrite/parity/bloom-config.md#settings).

## Files

`Paths` (`crates/bloom-config/src/paths.rs`) knows where everything is.

| What | Linux | Windows |
| --- | --- | --- |
| Settings | `~/.config/Bloom/` | `%APPDATA%\Bloom\` |
| Logs | `~/.local/share/Bloom/logs/` | `%LOCALAPPDATA%\Bloom\logs\` |
| Library cache | `~/.cache/Bloom/` | `%LOCALAPPDATA%\cache\Bloom\` |
| Images and other caches | `~/.cache/Bloom/Bloom/` | `%LOCALAPPDATA%\Bloom\Bloom\cache\` |

The XDG variables move the Linux directories. The settings directory holds:

- `app.json`: settings, saved servers, spaces, key bindings and mpv profiles.
- `track_preferences.json`: the audio and subtitle tracks chosen for each season and movie.
- `Bloom.ini`: the order of libraries, and reduced motion.
- `mpv/`: `mpv.conf`, `input.conf`, `scripts/`, and the shaders and fonts Bloom brings along.
- `bloom.lock`: keeps a second copy of Bloom from starting for the same user.

Server tokens are not in these files; see [security](SECURITY.md). The API keys for MDBList and
Seerr are: `app.json` is made readable for its owner only.

## How settings are saved

- `app.json` has format version 30. A missing key reads as its default, so a new setting needs no
  migration and no new version. Unknown keys are kept. Files from older versions are brought up to
  30 when they are read (`config/migrate.rs`).
- Values out of range or of the wrong type are corrected when they are read and when they are set.
- Most changes are written at once. Values that move while a key is held (volumes, audio delay,
  interface size, subtitle appearance and a few more) are written 350 ms after the last change.
- A write goes to a temporary file that then replaces the old one, also behind a symbolic link.
- A write that fails is tried again with the next change and when Bloom quits. Settings shows "Your
  settings can't be saved" for as long as it lasts.
- A file that is damaged, or whose version Bloom does not know, is moved aside as
  `app.json.<reason>-<time>`, with `corrupt`, `badschema` or `migratefail` as the reason, and Bloom
  starts with defaults. A file that can be neither read nor moved is never written over.
  `track_preferences.json` is treated the same way.

`Config::changes` reports each change as a `Setting`; `Config::persistence` reports saves and
failures. Clones share one state.

## Adding a setting

1. Add a line to the macro that fits (`flags!`, `numbers!`, `choices!`, `strings!`) in
   `crates/bloom-config/src/config/settings.rs`, and a `Setting` variant. The macro makes the getter
   and setter. A setting with a rule of its own gets a method there instead.
2. Add it to `default_document` in `config/schema.rs` only if a new file must differ from the
   default for a missing key, as the theme does.
3. Give it a row in `crates/bloom/src/screens/settings.rs`.
4. Test its default, range and storage in `crates/bloom-config/src/config/tests/`.
5. Add it to the [parity list](rewrite/parity/bloom-config.md#settings), and to the page of the area
   it belongs to.

Use `Save::Later` for a number that a held key can change quickly. Do not use a setting to hold a
credential for a media server.

## Settings with rules of their own

- **Theme**: a new file starts with `Bloom`, `dusk`, `lavender`. A file without these keys reads as
  `Jellyfin` in blue, so nobody's look changes by itself. The themes are in
  `crates/bloom/src/theme.rs`.
- **Full screen at startup**: `ui.launch_in_fullscreen` counts only when the user chose it
  (`launch_in_fullscreen_user_set`).
- **Audio device**: kept for each platform under `playback.audio_output_devices`, so one settings
  file can serve both. The single value of older versions is read until a new choice is saved. A
  device that is missing plays as `auto` without being overwritten; see
  [audio](audio.md).
- **Subtitle appearance** (`config/subtitles.rs`): Bloom keeps apart what the user edited and what
  came from a server. An edit or a reset that a server has not taken yet is remembered for that
  server and profile across restarts; see
  [the provider contract](provider-compatibility.md#subtitle-appearance).
- **First start**: `ui.onboarding_completed` reads as true when it is missing but a server is saved.
- **`device_id`**: made on first use from the host name and a random id. Servers list Bloom under it,
  so do not copy it to another machine.

### Only in the file

These have no control in Settings:

| Key | Meaning |
| --- | --- |
| `cache.image_cache_size_mb` | Disk space for images, 500 by default, at least 50 |
| `logging.qt_rules` | Rules for single log categories, below |
| `media_segments.provider_order` | Which outside service is asked first: `theintrodb`, `introdb` |
| `playback.player_backend` | `external-mpv-ipc`, `linux-libmpv-opengl` or `win-libmpv`; see [playback](playback.md) |
| `ui.hero_banner.library_ids` | Libraries the Home hero draws from; empty means all |

`cache.rounded_image_mode` and `cache.rounded_preprocess_enabled` are still read and kept, but
nothing uses them.

`mpv.path` in the same file names the mpv program. Without it, or when it is just `mpv`, Bloom takes
the mpv beside its own program and then the one on `PATH`.

## Servers and spaces

Saved servers are under `connections`, with `active_connection` (`config/connections.rs`). A server
entry names its credential but never holds it. Choices that belong to one server (mpv profiles for
its libraries and series, startup buffering, shelves) are under
`connection_state.scopes.<id>`. Signing out or removing a server keeps its scope, so signing in again
brings the choices back. What was chosen before any server was active goes to the first one that is.

Spaces are under `bloom_profiles`; see [profiles](profiles.md).

## mpv profiles

Settings > Player profiles edits named sets of mpv options. Bloom has seven of its own; the default
is `Medium Quality`. A series can have its own profile, then its library, then the default applies
(`mpv_profile_for` in `config/mpv.rs`).

A profile holds hardware decoding, deinterlacing, interpolation, the video output (`gpu-next` by
default), the Windows graphics API and 10-bit output, how HDR metadata is sent, and extra arguments.
`crates/bloom-config/src/mpv_args.rs` turns it into mpv's arguments.

Bloom drops options that it must control itself, wherever they come from: configuration files and
scripts, the on-screen controller, windows and full screen, the IPC server, `idle`, and the video
output, hardware decoding and graphics API that have a control of their own. HDR and audio settings
are applied after the profile.

**Importing an `mpv.conf`** takes the options up to the first `[section]` and makes a profile of them.
Bloom offers the files it finds: its own `mpv/mpv.conf`, then mpv's usual places. Any other file can
be chosen too.

The files in Bloom's `mpv/` directory are used as they are: `mpv.conf` and `input.conf` by mpv
itself, and every `.lua`, `.js`, `.so` and `.dll` in `scripts/`, in name order. A script that is a
link to somewhere outside that directory is skipped.

## Logging

The log is `bloom.log` in the log directory: at most five older files of 5 MB each, removed after a
week. Credentials in addresses are blotted out in every line.

Settings > About & account > "Log detail" chooses Normal (`info`), Verbose (`debug`) or Quiet
(`quiet`). Bloom always keeps warnings and errors at every level. `--verbose` prints to the console
as well and uses the debug level for that run, whatever the setting says.

`logging.qt_rules` turns single categories on or off, one rule in each line, the last match wins:

```
bloom.playback.ipc.debug=true
bloom.imagecache.*=false
```

A rule is `category.level=true|false` with `debug`, `info`, `warning` or `critical` as the level, or
no level for all of them; `*` stands for anything. A rule wins over the level, so it can also hide
warnings. The categories are in `category` (`crates/bloom-config/src/logging/mod.rs`). At the
normal level the caches, the library and `bloom.playback.trace` write only warnings and errors.

## Command line and environment

| Option | Effect |
| --- | --- |
| `-h`, `--help` | Lists the options |
| `--version` | Prints the version |
| `-v`, `--verbose` | Full log, also on the console |
| `--test-mode` | Starts with made-up titles, without a server |
| `--snap`, `--scene`, `--strip` | Draws a page to a picture; see `AGENTS.md` |

| Variable | Effect |
| --- | --- |
| `BLOOM_PLAYER_BACKEND` | Chooses the player; wins over `playback.player_backend` |
| `BLOOM_LIBMPV` | The libmpv to load |
| `BLOOM_SCREENSAVER_DEBUG`, `BLOOM_SCREENSAVER_DEBUG_TIMEOUT_MS` | A short time to the screensaver, for trying it |
| `BLOOM_PROFILE_DIR` | Debug builds only: settings, caches and credentials in this directory, no keyring |
| `BLOOM_SIGN_IN` | Debug builds only, with the one above: three files with a server's address, a username and a password, joined like `PATH` |
