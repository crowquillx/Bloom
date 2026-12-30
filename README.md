<div align="center">
  <img src="crates/bloom/assets/images/logo_trans.svg" width="100" height="100" />
  <h1>Bloom</h1>
</div>

> **⚠️ WARNING: This is pre-alpha software under active development. It is NOT production ready. Expect bugs, breaking changes, and missing features. Use at your own risk.**

**This project is highly opinionated and may not suit everyone's needs, it is made specifically to solve the problems I had with other clients and doesn't really take into consideration what other people may want. For that reason, it's not something I plan on advertising anytime soon, if at all. But, if you happened to stumble across it and find it useful, feel free to let me know if you have any feedback or suggestions.**

A media client for Jellyfin and Silo servers, with one interface for the TV and one for the desktop, written in Rust with [Rune](https://github.com/anomalyco/rune) and mpv/libmpv.

## What it does

Bloom connects to a Jellyfin or Silo server and lets you browse and play its media: from the couch with a remote or controller, or at a desk with mouse and keyboard. The first launch asks which of the two you want, and which server to use; both can be changed later in Settings. Native Silo support uses Silo's own API and does not need its Jellyfin compatibility listener. It uses mpv for video playback with `vo=gpu-next` for HDR support.

**Current state:**
- Trickplay
- Skip intro/outro (including TheIntroDB and IntroDB support)
- Sub and Audio selection UI with track selection memory
- Playback progress reporting to the connected server
- TV layout for keyboard, remote and controller
- Desktop layout with a sidebar, context menus and shortcuts
- First-run setup
- Configurable gamepad navigation (implemented; real-controller validation pending)
- Search across connected provider libraries
- On-screen playback controls
- MDBList ratings
- Seerr integration
- Auto HDR and Refresh Rate switching

**Not yet working or incomplete:**
- Playlists
- Many edge cases

## Requirements

- Linux: `mpv` (in `PATH` or set in Settings), a Vulkan driver, and a keyring that offers the Secret
  Service (GNOME Keyring or KWallet) to stay signed in
- Windows: nothing else; the packages bring libmpv
- To build it: a recent stable Rust, or Nix, which brings the pinned one

## Installation

### Windows

[Scoop](https://scoop.sh) is the recommended way to install Bloom on Windows.
Add the Bloom bucket once, then install one of the two channels:

```powershell
scoop bucket add bloom https://github.com/crowquillx/scoop-bloom

# Stable: tagged releases (recommended)
scoop install bloom/bloom

# Dev: rolling builds from the latest main commit
scoop install bloom/bloom-dev
```

| Channel | Scoop app | Built from | Updates |
|---------|-----------|------------|---------|
| Stable | `bloom` | `vX.Y.Z` release tags | When a new version is released |
| Dev | `bloom-dev` | The latest `main` commit (the `dev-latest` prerelease) | After every push to `main`; newest fixes and features, least tested |

Update with `scoop update bloom` or `scoop update bloom-dev`
(`scoop update *` updates everything). Install only one channel at a time,
because both provide the same `bloom` command and Start menu shortcut. To switch
channels, uninstall one and install the other:

```powershell
scoop uninstall bloom
scoop install bloom/bloom-dev
```

Settings live in `%APPDATA%\Bloom`, outside the Scoop app directory, so they
survive updates, channel switches, and reinstalls. Bloom does not replace a
Scoop install itself: when it finds an update, it shows the `scoop update`
command to run.

Other options, from the [Releases](https://github.com/crowquillx/Bloom/releases) page:

- `Bloom-Setup-X.Y.Z.exe` installer: Bloom's built-in updater can download and
  install new versions for you (Settings → About & Account).
- `Bloom-Windows.zip` portable build: unzip and run; Bloom notifies you of
  updates but does not install them.

Every Windows package includes the `libmpv` runtime DLLs.

## Building

### Using Nix (supported)

```bash
nix build
nix run
nix flake check
```

Portable Linux release artifacts:

```bash
nix run .#package-linux -- --output dist
nix run .#package-flatpak -- --output dist
```

See [docs/build.md](docs/build.md) for development shells, packaging,
dependency policy, compatibility targets, and Windows instructions.

### Windows local build note (`libmpv`)
`scripts/build.ps1` looks for a libmpv SDK in `MPV_ROOT`, `MPV_DIR` and `LIBMPV_ROOT`, then in a few
usual places; `-AutoFetchMpvSdk` downloads the pinned one. The SDK needs the runtime DLL
(`libmpv-2.dll` or `mpv-2.dll`) and the header `include/mpv/client.h`, by which the script recognizes
it. Bloom loads the DLL at run time, so no import library is needed.

Windows CI and `scripts/build.ps1` pin `mpv-dev-x86_64-20261210-git-afd386480c.7z`
from [shinchiro/mpv-winbuild-cmake](https://github.com/shinchiro/mpv-winbuild-cmake/releases/tag/20261210).
Nix, portable Linux, and Flatpak use the matching post-merge mpv source stack.
See [Dolby Vision and FEL](docs/dolby-vision.md) for exact dependency pins,
capability checks, and backend limits.

## Playback backends

Windows always plays with embedded libmpv. Linux starts `mpv` as its own process and controls it over
IPC (`external-mpv-ipc`). Embedded playback on Linux (`linux-libmpv-opengl`) is experimental and must
be asked for; where it cannot run, Bloom uses external mpv:

```bash
BLOOM_PLAYER_BACKEND=linux-libmpv-opengl nix run
```

See [playback](docs/playback.md).

## Configuration

Config file location:
- Linux: `~/.config/Bloom/app.json`
- Windows: `%APPDATA%\Bloom\app.json`

## Controls

- Arrow keys: Navigate
- Enter: Select/Play
- Escape/Backspace: Go back
- Ctrl+Q: Quit
- F11: Toggle full screen

All keys and gamepad buttons are in [input bindings](docs/input-bindings.md).

## Project Structure

See [AGENTS.md](AGENTS.md) for architecture details.

## License

See [LICENSE](LICENSE).
Third-party license and attribution details are in [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).

## Acknowledgments
Built with [Rune](https://github.com/anomalyco/rune), [mpv](https://mpv.io/), for [Jellyfin](https://jellyfin.org/) and Silo servers.
Playback architecture and embedded mpv design were inspired by [Plezy](https://github.com/edde746/plezy).
