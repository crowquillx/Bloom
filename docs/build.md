# Building and Packaging Bloom

Bloom is a Rust workspace (`Cargo.toml`, `crates/`). Nix flakes are its
supported development, build, test, and release interface on Linux. The flake
lock pins the toolchain and system libraries, and `Cargo.lock` pins the crates.

The Qt program this one replaces still builds as `nix build .#bloom-qt`, with
its tests in `.#bloom-qt-tests`, its QML lint in `.#bloom-qt-qml-lint` and its
CMake environment in `nix develop .#qt`. CI and `nix flake check` leave them
out. They go away with the C++ source.

## Requirements

- Nix 2.18 or newer with flakes enabled.
- Linux x86_64.
- Podman (the local default) or Docker when producing Ubuntu-compatible
  portable artifacts.
- Flatpak only when producing the Flatpak bundle.

The development shell provides the optional packaging tools:

```bash
nix develop
```

## Build and run

```bash
nix build
nix run
```

The package installs one executable, `bloom`, with its desktop file, icon,
AppStream metadata and licences. `packaging/linux/install.sh` puts those files
in place for the Nix package, the portable artifacts, the Flatpak and the Arch
package alike.

### What Bloom loads at run time

The binary links only glibc and `libgcc_s`. It opens everything else with
`dlopen`, so no linker or packaging tool can see these dependencies:

| Library | For |
|---|---|
| `libmpv.so.2` | embedded playback and seek previews |
| `libvulkan.so.1` | rendering; Bloom draws nothing without a Vulkan driver, though Mesa's software one (lavapipe) is enough |
| `libwayland-client.so.0`, `libxkbcommon.so.0` | Wayland windows and keyboards |
| `libX11.so.6`, `libX11-xcb.so.1`, `libxcb.so.1`, `libXcursor.so.1`, `libXi.so.6`, `libxkbcommon-x11.so.0` | X11 windows and keyboards |
| `libfontconfig.so.1` | system fonts |

It also starts `mpv`, and `pactl` if there is one. Gamepads are read from
`/dev/input` without a library, and the keyring is reached over D-Bus, so SDL
and libsecret are no longer needed.

Bloom looks for libmpv in `../lib/bloom/libmpv.so.2` next to its own directory,
then by name. The Nix package links the pinned libmpv there, puts the pinned
`mpv` on `PATH`, and adds the other libraries to the program's `RUNPATH`. A
`RUNPATH`, unlike `LD_LIBRARY_PATH`, does not reach the programs Bloom starts.
A library Rune begins to load must be added to `nix/package.nix`,
`packaging/portable/build.sh` and `PKGBUILD`; the `release-smoke` check opens
real windows to catch a missing one.

### Build metadata

These environment variables are compiled in. Empty or unset ones use the
default, and Cargo rebuilds the crate that reads one when it changes.

| Variable | Default | Set by |
|---|---|---|
| `BLOOM_BUILD_CHANNEL` | `stable` | every package; `dev` for builds of `main` |
| `BLOOM_BUILD_ID` | the version | every package; `YYYYMMDDhhmmss-<sha>` for builds of `main` |
| `BLOOM_PINNED_MPV_DESCRIBE` | none | every package that ships the pinned mpv, from `packaging/dependencies.json` |
| `BLOOM_UPDATE_MANIFEST_BASE_URL` | the `update-manifests` branch | nobody; for tests of the updater |
| `BLOOM_UPDATE_AUTHENTICODE_PUBLISHER` | none, which accepts unsigned installers | nobody until releases are signed ([updates](updates.md#authenticode)) |

## Fast incremental development builds

For local edit/build cycles, use the build wrapper:

```bash
./scripts/dev-build.sh
./scripts/dev-build.sh --run
```

The script enters `nix develop` automatically and runs Cargo with
`build-dev/` as its target directory, so later runs rebuild only what changed.
Useful options include:

```bash
./scripts/dev-build.sh --tests
./scripts/dev-build.sh --build-type RelWithDebInfo
./scripts/dev-build.sh --clean
./scripts/dev-build.sh --jobs 4
```

`--tests` also builds the tests of every crate. Run them, or some of them, with
Cargo in the same environment:

```bash
CARGO_TARGET_DIR=build-dev nix develop --command cargo test --workspace
CARGO_TARGET_DIR=build-dev nix develop --command cargo test -p bloom-policy
```

`build-dev/` is ignored by Git. `.cargo/config.toml` links with clang and mold,
which the shell provides; package builds use the plain system linker. Binaries
built in the shell need its glibc, so do not share a target directory with a
Cargo from outside it.

Use `nix build` and `nix flake check` for clean reproducibility and final
verification.

## Local checks

```bash
nix flake check --print-build-logs \
  --option max-jobs 1 --option cores 2
```

| Check | What it does |
|---|---|
| `bloom` | the release package |
| `tests` | the tests of every crate, including those that play files with the pinned mpv and libmpv; the provider contract, FEL script and update manifest tests in `tests/` |
| `clippy` | clippy over every target; warnings are errors |
| `release-smoke` | `--version`, `--help`, the seek preview self-test, and a real window on a headless X11 and a headless Wayland server |
| `seek-preview-no-scripting` | seek previews with an mpv built without scripting, as the portable and Flatpak builds have it |
| `mpv-fel-capability`, `dependency-pins` | the packaged mpv stack and the pins behind it ([Dolby Vision](dolby-vision.md)) |
| `automation-lint` | ShellCheck for every shell script, actionlint for every workflow |
| `metadata`, `release-manifest` | desktop file, AppStream metadata, `packaging/dependencies.json` |

The CI `nix` job builds the same derivations, so pull requests and dependency
updates exercise them. Live provider/server, display, GPU, and playback
contracts that require hosts or runtime hardware remain manual validation;
unavailable environments are recorded as unavailable rather than treated as
automated passes.

A few tests skip themselves without a real mpv. Outside the Nix check, name one
in `BLOOM_TEST_MPV` (the executable) and `BLOOM_LIBMPV` (the library).

When the `rune` revision in `Cargo.toml` changes, Nix reports a hash mismatch
once. Put the hash it prints into `nix/cargo.nix`. Crates from crates.io need no
such step.

## Deep analysis

The normal pull-request workflow stays focused on the reproducible release
build, tests, clippy, and Windows packaging. Instrumented runs happen every
Sunday and on demand through the `Deep analysis` workflow:

```bash
./scripts/run-sanitizers.sh address
./scripts/run-sanitizers.sh thread
./scripts/run-coverage.sh
```

Both scripts need `rustup` and run outside Nix: nixpkgs' rustc comes without the
sanitizer runtimes, and its LLVM cannot read the coverage profiles its programs
write. They install the toolchain pinned in `packaging/dependencies.json`. The
address job covers the crates that own
processes, foreign code, files and untrusted input. Tests that leak on purpose
are listed in `scripts/sanitizer-leaks.txt`. The thread job covers
`bloom-rt` and `bloom-mpv` with an instrumented standard library.

Coverage runs the tests of every crate with `cargo llvm-cov` and writes Cobertura XML, HTML, a JSON summary, and text to
`build-analysis/coverage-report/`. Scheduled runs publish the totals in the
GitHub Actions run summary and keep the full report for 90 days. Coverage is a
trend signal, not a merge gate.

## CI

The CI `nix` job wraps each `nix build` invocation in a retry loop with
exponential backoff. `cache.nixos.org` nar downloads occasionally drop
mid-transfer on GitHub-hosted runners (broken pipe or `HTTP 416` on a resumed
range), which cascades through the dependencies of mpv and fails
otherwise-unrelated derivations. The retry recovers from
these transient substituter failures without code changes; a genuinely missing
path still fails after three attempts. A retry happens only when one of Nix's
own `error:` lines (not prefixed builder output) reports a download
or connection failure. Compile, lint, and test failures stop after the first
attempt instead of rebuilding the same failing derivation three times.

Each Nix derivation honors Nix's standard `cores` setting. The command above
uses two compile jobs and serializes derivations, preventing concurrent flake
checks from saturating interactive workstations. CI uses four compile jobs to
match the hosted runner; controlled builders can choose another value with
`--option cores`.

The `nix` job is a matrix of three groups, each on its own runner: `app` (the
`bloom` package plus the smoke, seek-preview, and FEL checks that use it),
`tests`, and `lint` (clippy, automation lint, metadata, release manifest, and
dependency pins). Each group compiles the workspace with other settings, so
running them side by side takes about as long as the slowest one.

The portable Linux, Flatpak, and Windows packaging jobs start as soon as build
metadata is resolved and run in parallel with the `nix` validation job. The
`release` job depends only on `nix` and the Windows build, plus the Windows
test suite for stable tags (see [Windows](#windows)). It publishes the
GitHub release, the signed update manifest, and the Scoop update as soon as
both pass. A failing check still blocks publishing. The `release-linux` and
`release-flatpak` jobs then attach their artifacts to that release and merge
their hashes into `SHA256SUMS.txt` (see `scripts/publish-release-assets.sh`).
A failed Linux or Flatpak build marks the run as failed but does not withdraw
or block the release. Rerun the failed jobs to attach the missing assets. Each
attach job skips the upload if a newer `main` push has already moved
`dev-latest` to another commit.

A newer push cancels the superseded run only for pull requests. Runs for `main`
and tags are never cancelled, so a second push cannot stop the `release` job
after it has deleted the previous `dev-latest` release or pushed a manifest.
Every job in `ci.yml` and `update-dependencies.yml` has a `timeout-minutes`
bound, set well above its longest observed run so a cold cache still fits.

### Packaging caches

Packaging jobs reuse GitHub Actions caches so unchanged work is not rebuilt:

| Job | Cache | Key | Saved |
|---|---|---|---|
| Windows | sccache directory | per run, restores the newest | `main` pushes only |
| Flatpak | `.flatpak-builder/{cache,downloads,git}` stages | manifest + `dependencies.json` | once per key |
| Portable Linux | finished `/opt/bloom-mpv` prefix archive | `build-mpv.sh` + `dependencies.json` | once per key |
| Portable Linux | Cargo's downloads and target directory | `Cargo.lock` + `Cargo.toml` + `dependencies.json` | once per key, `main` pushes only |

Compiler caches are saved only from `main` so pull requests and tags reuse
them without filling the repository's cache quota. The Cargo cache holds
compiled dependencies; Bloom's own crates build again in every run. A restored
portable mpv prefix still passes the FEL capability check before it is used,
and flatpak-builder validates its own stage checksums, so a stale cache only
causes a rebuild.

Locally, `BLOOM_PORTABLE_CACHE_DIR=<dir> nix run .#package-linux` mounts
`<dir>` at `/cache` in the packaging container to get the same reuse.
`package-flatpak` writes the channel-patched manifest to the stable, ignored
`packaging/flatpak/.build-manifest.yml`: flatpak-builder names its stage-cache
refs after the manifest file, so a randomized name would never hit the cache.

## Portable Linux artifacts

```bash
nix run .#package-linux -- --output dist
```

Nix launches a digest-pinned Ubuntu 24.04 container and produces:

- `Bloom-<version>-linux-x86_64.AppImage`
- `bloom_<version>_amd64.deb`
- `Bloom-<version>-linux-x86_64.tar.gz`
- `SHA256SUMS-linux-x86_64.txt`

These artifacts target Ubuntu 24.04 and newer (glibc 2.39).

The tarball and AppImage contain the deployed tree: `bin/` (Bloom and the
pinned `mpv`), `lib/` and `share/`. The Debian package installs that tree under
`/opt/bloom`, so its bundled FFmpeg, libmpv, Wayland/Vulkan clients, and `mpv` never
replace or shadow distribution packages such as `mpv`. `/usr` receives only the
`/usr/bin/bloom` symlink and the desktop entry, icon, and AppStream metainfo
(`packaging/portable/build-deb.sh` fails if anything else lands there). The
kernel and the loader's `$ORIGIN` resolve the symlink, so Bloom still finds its
libraries and `mpv`. Packaging installs the `.deb` in the build container and
starts Bloom, `mpv`, and the seek preview helper without `LD_LIBRARY_PATH`, then
opens a window on a virtual display and checks that the libraries in use are the
packaged ones (`packaging/portable/check-window.sh`). X11, xcb, fontconfig, the
OpenGL and Vulkan drivers and glibc come from the host. The packaging
container is a compatibility boundary, not an alternate development
environment. Versions, URLs, hashes, and the container digest live in
`packaging/dependencies.json`.

Portable builds compile the pinned post-FEL mpv, libplacebo, and FFmpeg stack.
They enable FFmpeg's libzimg support for HDR seek preview conversion. Seek
previews come from a second Bloom process (`bloom --seek-preview-helper`).
Packaging runs its `--self-test` against the deployed libraries, and so does
Flatpak and Windows packaging. See [seek previews](seek-previews.md) for cache
and process ownership.
They bundle the required Wayland client libraries and Vulkan loader while
retaining host GPU drivers.
Packaging checks the deployed executable and
libraries, and fails if the FEL capabilities are absent. See
[Dolby Vision dependencies](dolby-vision.md#dependency-audit-and-pins).

Set `BLOOM_CONTAINER_ENGINE=docker` to use Docker instead of Podman. CI uses
Docker because rootless Podman re-exec is restricted on GitHub-hosted runners.
The packaging wrapper converts the manifest's `docker://` transport reference
to Docker's native image-reference format when Docker is selected.

## Flatpak

```bash
nix run .#package-flatpak -- --output dist
```

The command installs the exact KDE SDK/runtime commits recorded in the
dependency manifest, builds a temporary local repository, and emits a
single-file Flatpak bundle. The canonical manifest in `packaging/flatpak/`
builds the pinned mpv, FFmpeg, libplacebo, and libass dependencies under `/app`,
then Bloom with the pinned Rust toolchain. Flatpak builds have no network, so
the script first vendors the crates from `Cargo.lock`. It checks FEL support
before creating the bundle. Bloom itself no longer needs Qt; the KDE runtime
stays because the mpv stack is known to build against it.

The Flatpak supports network access, Secret Service, Wayland/X11, audio, GPU
rendering, and gamepad devices. Gamepads use `--device=input`, which needs
Flatpak 1.15.6 or newer on the host; older hosts ignore the permission and Bloom
sees no controllers. Host shutdown/restart and arbitrary display command
settings are intentionally unavailable in the sandbox. The bundle records the
Flathub repository as its runtime source, so `flatpak install` can fetch the
KDE runtime on hosts without a Flathub remote.

Flatpak Builder requires unprivileged user and network namespaces. Ubuntu
24.04 GitHub-hosted runners restrict these through AppArmor by default, so the
Flatpak job disables `kernel.apparmor_restrict_unprivileged_userns` on its
ephemeral runner and verifies a minimal Bubblewrap sandbox before building.

## Windows

Windows is a native MSVC build:

```powershell
.\scripts\build.ps1 -Clean -BuildTests -RequireFelCapableMpv
.\scripts\run-windows-tests.ps1
.\scripts\package-windows.ps1 -InstallDir install-windows -OutputDir Bloom-Windows
```

`build.ps1` builds only the program unless `-BuildTests` is given. The Windows
CI job builds and packages the application. For stable `vX.Y.Z` tags, a
separate `windows-tests` job builds the tests in its own `build-windows-tests/`
tree and runs `run-windows-tests.ps1`. The `release` job waits for it and does
not publish a stable release if it fails. Pull requests and `main` pushes skip
the job and never wait for it. To run it on any branch, start the `CI and
Release` workflow manually with **windows_tests** enabled. Run the Windows test
suite locally with the commands above when touching Windows-specific code. Both
jobs share the setup in `.github/actions/windows-build`: the Rust toolchain
pinned in `packaging/dependencies.json`, sccache, and the mpv SDK archive.

The current SDK is `20261017-git-dde0671072`. The build verifies its archive
SHA-256, ignores stale cached extractions, and checks the DLL's compiled FEL
support. Packaging checks the staged runtime again and writes
`mpv-provenance.json`. Exact mpv/FFmpeg/libplacebo revisions and SDK retention
limits are in [Dolby Vision dependencies](dolby-vision.md#dependency-audit-and-pins).

Windows CI installs NSIS through `.github/actions/setup-nsis`. The action first
tries Chocolatey, then falls back to the checksum-pinned official NSIS archive
and exposes the selected `makensis.exe` path through `BLOOM_NSIS_EXE`. CI builds
the installer with `makensis /DVERSION=<version> installer.nsi`. Without
`/DVERSION`, `installer.nsi` reads the `VERSION` file. See
[WINDOWS-BUILD.md](WINDOWS-BUILD.md) for what the installer does on install,
upgrade, and uninstall.

## Arch Linux

The root `PKGBUILD` is a `bloom-jellyfin-git` package that builds the current
`main` branch with the distribution's Rust and uses its mpv. Its `pkgver()`
combines `VERSION` with the commit count and short hash, so a version bump needs
no `PKGBUILD` edit. It provides and conflicts with the old `bloom-jellyfin`
package, so installing it offers to remove that package:

```bash
makepkg -si
```

## Dependency policy

Bloom tracks current `nixos-unstable` and the latest portable/Windows
dependencies that pass builds, tests, packaging validation, and runtime smoke
tests. A scheduled workflow opens weekly flake update pull requests. Dependabot
handles GitHub Actions and the crates from crates.io. Rune is a Git dependency
whose revision and `[patch.crates-io]` entries change together by hand.

`rust.version` in `packaging/dependencies.json` is the toolchain of the portable,
Flatpak and Windows builds. The Nix builds use the rustc of nixpkgs. When you
change the version, take `linux_sha256` from
`https://static.rust-lang.org/dist/rust-<version>-x86_64-unknown-linux-gnu.tar.xz.sha256`
and update the Flatpak manifest; the `dependency-pins` check compares them.

Temporary version holds must be documented in the dependency manifest or the
pull request that introduces them. The public `crowquillx-bloom` Cachix cache
only substitutes store paths whose hashes match the locked derivations; it
does not alter reproducibility. The CI and dependency-update workflows
configure it through `cachix-action`. Pull requests, and scheduled or manual
update runs outside `main`, only read from it.
The flake has no `nixConfig`, so local builds use it only after
`cachix use crowquillx-bloom`.

## Release artifacts

Pull requests run validation and produce workflow artifacts, but do not publish
GitHub releases. `VERSION` and the workspace version in `Cargo.toml` must agree,
which the Nix build checks. The bump scripts set both, update `Cargo.lock`, and
generate release notes. Successful pushes to `main` replace the rolling
`dev-latest` prerelease named `Development Build`. Its tag follows the current
`main` commit, its assets use stable development filenames such as
`Bloom-Setup-dev.exe` and `bloom_dev_amd64.deb`, and the previous prerelease is
deleted before the new one is published. Linux and Flatpak assets therefore
appear a few minutes after the Windows assets. Development binaries embed a
timestamp plus short commit SHA as their build ID and never become GitHub's
latest stable release.

Stable releases are created only from matching `vX.Y.Z` tags. Use
`./scripts/bump-version.sh X.Y.Z --tag` or
`.\scripts\bump-version.ps1 X.Y.Z -Tag`, review the generated release commit
and annotated tag, then push both with `git push origin main vX.Y.Z`. CI rejects
a version tag that does not match `VERSION`, runs the Windows test suite before
publishing, publishes the committed `RELEASE_NOTES.md`, and retains versioned
artifact filenames.

Both release channels attach SHA-256 manifests and GitHub build-provenance
attestations to AppImage, Flatpak, Debian, tarball, and Windows artifacts. Once
published, CI dispatches the Windows ZIP URL, SHA-256, and version to
`crowquillx/scoop-bloom`: main builds update `bloom-dev.json`, while version
tags update `bloom.json`. This requires the `SCOOP_REPO_TOKEN` repository
secret.

## Roadmap

- Linux aarch64 artifacts.
- RPM packaging.
- Flathub submission and portal-based host power/display integration.
- Windows ARM64 and macOS.
- Live Silo/Jellyfin server, display, GPU, and Windows runtime validation remains
  manual because those hosts and runtime environments are not available in CI.
