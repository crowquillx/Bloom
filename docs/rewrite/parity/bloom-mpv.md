# Parity: bloom-mpv

C++ reference: `src/player/PlayerProcessManager.*`, `src/player/backend/*`, `MpvRuntimeProbe`,
`MpvVideoItem`, `SeekPreviewHelper`, `LocalSeekPreview`, `SeekPreviewProtocol`, `TrickplayProcessor`,
`src/utils/DisplayManager.*`, `src/audio/*`. Rust paths are under `crates/bloom-mpv`. Decisions about
tracks, HDR, audio and completion live in `bloom-policy`.

"Real mpv" below means mpv and libmpv 0.42.0 from nixpkgs with null outputs. No row was tried on
Windows: that code only type-checks for `x86_64-pc-windows-msvc`. No row was tried with a real
display, GPU, HDR screen or receiver; the desktops were tried in a virtual machine (`docs/linux-hdr.md`).

## External mpv process

| Behaviour | Status | Rust |
|---|---|---|
| Start, stop, `is_running`, commands, playlist append, no blocking of the caller | done, real mpv | `src/process.rs`, `src/process/run.rs` |
| Stream address and HTTP headers sent over the endpoint, not on mpv's command line; mpv's yt-dlp fallback, which would put the address on one, is off (new; C++ passes the address as an argument) | done, real mpv | `src/process/program.rs` |
| `quit`, then terminate, then kill, each after its own deadline | done; without an IPC connection `quit` cannot arrive, so terminating comes first (changed) | `src/process/run.rs` |
| A start during playback waits for the old process to end; a stop forgets it | done | `src/process/run.rs` |
| Private endpoint per user and per instance (0700 directory, random name) | done | `src/process/endpoint.rs` |
| Windows named pipe | done, unverified: no Windows machine | `src/process/{endpoint,stream}.rs` |
| Connection deadline 5 s, at most 50 attempts, reconnect after a drop | done | `src/process/run.rs` |
| At most 256 waiting commands; long commands sent in parts; bounded input lines | done | `src/process/{run,message}.rs` |
| Position, duration, pause, cache pause, cache end, volume, mute, tracks, playlist position, device list | done; duration, position, volume and devices with real mpv, the rest with a fake | `src/event.rs`, `src/process/message.rs` |
| `file-loaded`, `end-file` with reason and redacted detail, script messages | done, real mpv | `src/event.rs`, `src/redact.rs` |
| Property snapshots collected by request id | done, real mpv | `src/process/run.rs` |
| Start and connection latency, exit code and crash | done | `src/process.rs` (`ProcessDiagnostics`, `ProcessEvent`) |
| mpv's own console output | goes to null; failures come from IPC and the exit status | `src/process/run.rs` |
| Idle runtime probe (version, `format` filter options, enhancement layer), 4 s per stage | done, real mpv | `src/probe.rs`, `src/runtime.rs` |
| `BLOOM_PINNED_MPV_DESCRIBE` at build time marks the pinned mpv | done | `src/runtime.rs` |
| Idle audio device list, playback and audio diagnostics | done, real mpv | `src/external.rs`, `src/runtime.rs` |

## Backend choice

| Behaviour | Status | Rust |
|---|---|---|
| Names `external-mpv-ipc`, `linux-libmpv-opengl`, `win-libmpv`; unknown or foreign names mean external | done | `src/factory.rs` |
| `BLOOM_PLAYER_BACKEND`, then the setting, then the platform default | done | `src/factory.rs` |
| `BLOOM_ENABLE_WAYLAND_LIBMPV=1` makes embedded the Linux default | done; it now covers X11 too | `src/factory.rs` |
| X11 sessions default to embedded | changed: embedded is opt-in in every Linux session | `src/factory.rs` |
| Windows always embeds; other names are ignored with a warning | done, unverified: no Windows machine | `src/factory.rs` |
| Missing libmpv | Linux: external player. Windows: a clear error on start | `src/factory.rs`, `src/windows.rs` |
| `BLOOM_LINUX_LIBMPV_ENABLE_TRICKPLAY`, `_ENABLE_STATS_HOTKEYS` | not here: read by the player controller, so `bloom-services` | |

## Embedded libmpv

| Behaviour | Status | Rust |
|---|---|---|
| libmpv loaded at run time; packaged copy first; `BLOOM_LIBMPV` names another (new) | done, real libmpv | `src/libmpv/api.rs` |
| Options: user arguments filtered, shaders resolved, video filters replayed in order after start | done, real libmpv | `src/args.rs`, `src/libmpv/options.rs` |
| Enhancement layer dropped from the Dolby Vision filter if mpv rejects it | done, unverified: needs an mpv without it | `src/libmpv/{engine,options}.rs` |
| Commands, observed properties, end reasons, diagnostics, device list while idle | done, real libmpv | `src/libmpv/{engine,devices,node}.rs` |
| Shutdown: the render context goes before the core, the core with its last owner | done, real libmpv; the order is tested with a stand-in library | `src/libmpv/{engine,render}.rs` |
| Broken streams reported as recoverable, curl errors kept, real ends left alone | done, unverified: only the decision and log parsing are tested, no stream was broken under a real libmpv | `src/libmpv/stream_failure.rs` |
| Linux video | done, real libmpv: software render API into RGBA frames in place of OpenGL. Scaling, HDR output and `gpu-next` features are not available in this mode | `src/libmpv/render.rs`, `src/linux.rs` |
| `BLOOM_LINUX_LIBMPV_ALLOW_FBO0`, `_SW_FALLBACK`, `_FORCE_SW`, `QSG_RHI_BACKEND` | no effect: they steered the OpenGL renderer | |
| `BLOOM_LINUX_LIBMPV_DEBUG`, `_MPV_DEBUG`, `BLOOM_WINDOWS_LIBMPV_DEBUG`, `_MPV_LOG` | done | `src/linux.rs`, `src/embed.rs`, `src/windows.rs` |
| Windows child window (`--wid`), render API profiles, viewport in native pixels | done, unverified: no Windows machine. Needs the checks in `AGENTS.md` | `src/windows.rs`, `src/windows/host_window.rs`, `src/embed.rs` |
| Child window follows moves, resizes, minimize and fullscreen, ignoring duplicate viewport reports | done, unverified as above. Uses its own thread and window event hooks in place of Qt's native event filter | `src/windows/host_window.rs` |
| Native pixel rectangles without gaps between neighbours | done | `src/geometry.rs` |

## Seek previews and trickplay

| Behaviour | Status | Rust |
|---|---|---|
| Helper process | done, real libmpv: a hidden mode, `bloom --seek-preview-helper`. `main` must call `seek_preview::run_helper` first; `--self-test` works | `src/seek_preview/helper.rs` |
| Frames from the centre outwards, one every 10 s of video, paced, settled before starting | done, real libmpv | `src/seek_preview/client.rs` |
| Suspend and resume, stream refresh keeps frames, a new source drops them | done; the source change also with real libmpv | `src/seek_preview/client.rs` |
| Stalled helper stopped; retry after a pause; three failures end generation until the stream is refreshed | done; the stall also with real libmpv | `src/seek_preview/client.rs` |
| HTTP headers passed over stdin, injection rejected, unsupported sources refused | done, real libmpv | `src/seek_preview.rs`, `src/seek_preview/client.rs` |
| HDR tone mapping | done, real libmpv | `src/libmpv/still.rs` |
| Private cache per session, abandoned ones removed | done | `src/seek_preview/cache.rs` |
| Frame address for the UI | a file path in place of a `file:` URL | `src/seek_preview/client.rs` |
| Shutdown | waits at most 1 s for the helper; C++ handed it to a detached cleanup | `src/seek_preview/client.rs` |
| Trickplay sheets to one BGRA file | done; the caller supplies the download | `src/trickplay.rs` |
| Starting the item that is already running | replaces it; C++ ignored the call | `src/trickplay.rs` |
| Unsafe item ids hashed for the file name, sheets above 16384 pixels per side rejected (new) | done | `src/trickplay.rs` |

## Display

| Behaviour | Status | Rust |
|---|---|---|
| HDR and refresh commands with rate placeholders, 5 s deadline, bounded output | done | `src/display.rs`, `src/display/{command,rates}.rs` |
| Compatible multiples skip the switch | done | `src/display/rates.rs` |
| Capture, restore, and tracking of what needs a restore | done | `src/display.rs` |
| A newer call replaces the running one | done; calls block a worker and answer `Superseded` in place of `*Finished` signals. A `DisplayClaim` ends with a cancel, also between two calls | `src/display.rs` |
| Shutdown restores HDR, then refresh | done; waits up to 1.5 s for a desktop, and on Windows (new), for nothing with commands on Linux | `src/display.rs`, `src/display/command.rs` |
| A screen that is off when it should be restored stays to be restored; a film on another screen ends that (new) | done, with a stand-in desktop | `src/display.rs` |
| Theme songs and interface sounds open no window on Windows, not even for a cover (new); `--no-name` reaches embedded mpv as `name=no` | done, unverified: no Windows machine | `src/embed.rs`, `src/libmpv/options.rs` |
| HDR before refresh at start | the caller's order, so `bloom-services` | |
| Current refresh rate on Linux | supplied by the UI through `DisplayOptions::current_refresh_rate`; 60 Hz without it | `src/display.rs` |
| Linux without commands (new): KDE, GNOME, Cinnamon, Sway, Hyprland, Mango, Umbriel, Jay, gamescope, X11 and any `wlr-output-management` desktop | done, tried in a virtual machine with a virtual HDR screen, see `docs/linux-hdr.md` | `src/display/desktop.rs`, `src/display/linux/` |
| A switch counts once the desktop reports it; the screen, its mode and its HDR go back, also on quitting and when a switch could not be checked (new) | done, with a stand-in desktop and as above | `src/display.rs` |
| Windows refresh and HDR. Only the displays Bloom switched to HDR go back, and those without HDR are left alone (new; C++ switched every display) | done, unverified: no Windows machine; which displays to switch is tested | `src/display/native.rs`, `src/display/several.rs` |

## Audio output

| Behaviour | Status | Rust |
|---|---|---|
| Probe off the caller's thread, one at a time, deadline, late answers dropped; asking again after a late one probes again | done | `src/audio.rs` |
| Missing device resolves to `auto`, the setting stays | done | `src/audio.rs` |
| Failed device avoided until hotplug; a held endpoint keeps its formats | done | `src/audio.rs` |
| Devices of the active driver only | done | `src/audio.rs` |
| Refresh after sleep, every 5 s | done | `src/audio.rs` |
| WASAPI format probe | done, unverified: no Windows machine | `src/audio/wasapi.rs` |
| Output changes | Windows: endpoint notifications, unverified. Linux: `pactl subscribe`, unverified because `pactl` is missing here; without it, changes while idle go unnoticed | `src/audio/watch.rs` |

## Tests

| C++ | Status | Rust |
|---|---|---|
| `PlayerProcessManagerTest` | done | `tests/player/process.rs`, `src/process/endpoint.rs` |
| `PlayerBackendFactoryTest` | done, except the X11 default (see above) | `src/{factory,args,embed}.rs`, `src/libmpv/*`, `tests/player/external.rs`, `tests/real_libmpv.rs` |
| `LocalSeekPreviewTest` | done; a fake helper always runs, the real one with `BLOOM_LIBMPV` | `tests/player/seek_preview.rs` |
| `DisplayManagerTest` | done | `src/display/tests.rs`, `src/display/rates.rs` |
| `AudioOutputServiceTest` | done | `src/audio/tests.rs` |
| `ResponsiveLayoutPolicyTest`, native rectangles | done | `src/geometry.rs` |
| `ConfigManagerThemeTest`, mpv argument filter | done | `src/args.rs` |
| Trickplay (new, C++ had none) | done | `src/trickplay.rs` |
| Real mpv (new) | done | `tests/real_mpv.rs` |

Tests that need mpv do nothing without these variables:

```sh
BLOOM_TEST_MPV="$(nix build --no-link --print-out-paths nixpkgs#mpv)/bin/mpv" \
  cargo test -p bloom-mpv --test real_mpv
BLOOM_LIBMPV=/path/to/libmpv.so.2 \
  cargo test -p bloom-mpv --lib --test real_libmpv --test player
```

A libmpv from Nix needs Nix's glibc. On another distribution, start the built test binary through
that glibc's `ld-linux-x86-64.so.2 --library-path ...`, and put the same prefix in `BLOOM_TEST_LOADER`
so the helper process starts the same way.
