# Parity: packaging and CI

C++ reference: `HEAD` before the rewrite (`CMakeLists.txt`, `nix/`, `packaging/`,
`scripts/`, `.github/`). States: **done** works the same, **changed** does the
same job another way, **missing** has no replacement yet. "Ran" means it was run
on Linux on 27 December 2026; everything else says what was not.

## Nix

| Feature | State | Now | Verified |
|---|---|---|---|
| `nix build`, `nix run`: the program with the pinned mpv | done | `nix/package.nix`, `nix/cargo.nix` | ran |
| Pinned mpv on `PATH`, same libmpv loaded | changed: libmpv is opened at run time, through `lib/bloom/libmpv.so.2` | `nix/package.nix` | ran, `mpv-fel-capability` |
| Desktop file, icon, metainfo, licences | done; `StartupWMClass` is now the app id, which Rune gives its windows | `packaging/linux/install.sh` | ran, `metadata` |
| Licence texts of what is linked in | done; `scripts/collect-crate-licenses.py` writes them, run it after changing Cargo.lock. 22 crates publish no text of their own and are listed with their licence name | `packaging/CRATE-LICENSES.txt` | shipped by the install script, the Windows package and the Nix source |
| `checks.tests` | changed: `cargo test` for every crate, plus the contract, FEL script and update manifest tests | `nix/tests.nix` | ran, on the tree of 14:32: 1387 tests pass, none fail |
| `checks.qml-lint` | changed: `checks.clippy`, warnings are errors | `nix/tests.nix` | ran: passes |
| `checks.release-smoke` | changed: also opens a window on headless X11 and Wayland | `nix/release-smoke.nix` | ran |
| `checks.seek-preview-no-scripting`, `mpv-fel-capability` | done | `flake.nix` | ran |
| `checks.dependency-pins`, `automation-lint`, `metadata`, `release-manifest` | done; Rust is pinned too | `flake.nix` | ran |
| Development shell | changed: Cargo, clippy, rust-analyzer, mold | `flake.nix` | ran |
| Analysis shell | dropped: the sanitizers and coverage use the pinned toolchain from rustup, since the tools do not fit nixpkgs' rustc | `scripts/run-*.sh` | |
| The Qt package | done, as `bloom-qt`, `bloom-qt-tests`, `bloom-qt-qml-lint` and `nix develop .#qt`; not in `checks` | `nix/qt-*.nix`, `nix/qml-lint.nix` | ran: package, tests and lint build and pass |
| Apps `package-linux`, `package-flatpak`, `verify-artifacts` | done | `flake.nix` | evaluated only; they need containers |

## Linux packages

| Feature | State | Now | Verified |
|---|---|---|---|
| AppImage, tarball and deb from an Ubuntu 24.04 container | changed: pinned Rust instead of aqtinstall and linuxdeploy's Qt plugin; the libraries Bloom opens are named | `packaging/portable/build.sh` | ran the whole script in an Ubuntu 24.04 tree under proot, not in the container |
| deb: relocated under `/opt/bloom`, dependency check | done; needs a Vulkan driver now | `packaging/portable/build-deb.sh` | ran: installed with apt and started |
| Install test in the container | changed: also opens a window with the packaged libraries | `packaging/portable/check-window.sh` | ran, with the path it looks for adapted: proot shows other paths in `/proc` |
| The bundled `mpv` is the one Bloom starts | done | `mpv_executable` in `crates/bloom-config` | its unit test; no film was played from a package |
| Rootless Podman or Docker around it | done | `scripts/package-linux-portable.sh` | not run: no containers here |
| Flatpak bundle | changed: pinned Rust module, vendored crates, no Qt modules; keeps the KDE runtime | `packaging/flatpak/`, `scripts/package-flatpak.sh` | in part: the vendoring and the offline build of the module, its install step and the manifest's syntax. The bundle was not built: no user namespaces here |
| Arch `PKGBUILD` | changed: `cargo build`, system mpv | `PKGBUILD` | in part: `package()` with a finished binary. `makepkg` was not run |

## Windows

| Feature | State | Now | Verified |
|---|---|---|---|
| `scripts/build.ps1`: SDK download, checksum, FEL check, build | changed: Cargo, static C runtime; no Qt or Ninja | `scripts/build.ps1` | in part, in PowerShell on Linux: SDK checksum and FEL check for real, the MSVC build with a stand-in for Cargo |
| Portable zip | changed: `bloom.exe`, `libmpv-2.dll`, licences | `scripts/package-windows.ps1` | ran, with a program cross-built for the GNU target and started by Wine |
| Installer, same name, upgrades over the Qt version | done | `installer.nsi` | ran under Wine: silent upgrade over a Qt install, start, uninstall |
| `scripts/run-windows-tests.ps1` | changed: `-Filter` replaces `-Regex` | `scripts/run-windows-tests.ps1` | in part: the script with a stand-in for Cargo. All 52 test programs compile for Windows and ran under Wine: 1234 tests pass, some fail, see below |
| Icon and version information in `Bloom.exe` | done | `crates/bloom/build.rs` | not run: it only works when building on Windows |
| No console window; `--version` still prints to the console it came from | done | `crates/bloom/src/main.rs` | read; the program run under Wine was built before this |

## CI and releases

None of the workflows ran on GitHub. actionlint accepts them, and the scripts
they call were run here where the tables above say so.

| Feature | State | Now |
|---|---|---|
| Nix checks in three groups, retry on download errors, Cachix push and pin | done | `ci.yml` `nix` |
| Portable, Flatpak and Windows jobs, same artifact names | changed: Cargo caches instead of ccache | `ci.yml` |
| Windows tests on stable releases | done | `ci.yml` `windows-tests` |
| Release assets, names, checksums, attestations, signed update manifest, Scoop | done, untouched | `ci.yml` `release*` |
| Build channel and id | done, as environment variables | `action.yml`, packaging scripts |
| Git commit in the build | dropped: the Qt program compiled it in and never read it | |
| Update manifest address, Authenticode publisher | done: unset, as before | `crates/bloom-updates` |
| Deep analysis: clang-tidy | dropped: the compiler and clippy cover it | |
| Deep analysis: address, undefined and thread sanitizers | changed: address and thread; Rust has no undefined behaviour sanitizer | `scripts/run-sanitizers.sh` |
| Deep analysis: coverage | changed: `cargo llvm-cov` | `scripts/run-coverage.sh` |
| Weekly flake update with checks | done | `update-dependencies.yml` |
| Dependabot | changed: Cargo added; Rune and its patched crates left out | `dependabot.yml` |

## Scripts

| Feature | State | Verified |
|---|---|---|
| `dev-build.sh`: `--run`, `--tests`, `--build-type`, `--clean`, `--jobs`, `--build-dir`, `--configure-only` | changed: Cargo in `build-dev/` | ran: build, `--tests`, `--build-dir`, `--jobs`; the program starts outside the shell |
| `run-sanitizers.sh`, `run-coverage.sh` | changed | ran: no findings but four tests that leak on purpose, 86% of lines covered |
| `bump-version.sh`, `bump-version.ps1` | done; also `Cargo.toml` and `Cargo.lock` | ran |
| `check-mpv-fel-capability.py` | done; checks the Rust pin too | ran |
| `generate-update-manifest.py`, `generate-release-notes.*`, `publish-release-assets.sh`, `verify-release-artifacts.sh` | untouched | |

## Windows tests

The `windows-tests` job blocks a stable release. Its first run (2026-12-28, run
52205003121) passed everything, the UI tests of `bloom` among them, except five
tests. With these changes everything passed on Windows (run 52211640667), with
mpv v0.42.0-269-gafd386480:

- `bloom-http` `cancellation_interrupts_a_blocked_read_at_once`: a fault in the
  app. On Windows a shutdown does not wake a thread that already waits for data,
  so a cancelled request went on until the server spoke. `CancelIoEx` ends it.
- `bloom-updates`: the test kept its file open for writing, which Windows does
  not let the signature check read. `signatures_are_told_apart` now also checks
  a signed program and a changed copy of it. Under Wine, whose programs are not
  signed, only the unsigned half runs.
- `bloom-player` `another_default_device_opens_the_output_again`: its device
  names had no driver, as they always have in mpv.
- `bloom-mpv` seek previews `a_stream_refresh_keeps_images` and
  `real_decoder_failure`: paths that only exist on Unix.

The tests against a running mpv (`real_mpv.rs`, `real_libmpv.rs`) are for Linux,
so nothing drives the Windows child window yet.

## To remove with the C++ source

- `CMakeLists.txt`, `cmake/`, `src/`, `config/`, `third_party/monocypher/`
- `tests/*.cpp`, `tests/*.h`, `tests/CMakeLists.txt`, `tests/captures/`,
  `tests/diffs/`, `tests/golden/`, `tests/support/`,
  `tests/contracts/canonical_boundary_test.py` (it reads C++ and QML)
- `nix/qt-package.nix`, `nix/qt-source.nix`, `nix/qt-tests.nix`,
  `nix/qml-lint.nix`, and in `flake.nix` the `bloom-qt*` packages, the `qt`
  shell and the `.qt` and `.gtest` lines of `release-manifest`
- `scripts/run-clang-tidy.sh`; `qt` and `gtest` in `packaging/dependencies.json`

First:

- Point `implementationEvidence` in `tests/contracts/provider-contracts.json` at
  the Rust files. The contract test fails on a missing file, so
  `nix/source.nix` hands it `src/` until then.
- Move `src/resources/fonts/MaterialSymbolsOutlined.ttf`, which
  `scripts/build-icon-fonts.py` reads.
- `AGENTS.md` names the C++ classes, and several pages in `docs/`, such as
  `seek-previews.md` and `dolby-vision.md`, still describe CMake and CTest.

`tests/fixtures/`, `tests/contracts/`, `tests/scripts/` and
`tests/MpvFelVerificationTest.py` stay: the Rust checks use them.
`installer.nsi` keeps its list of Qt files, to clean up after an upgrade from
the Qt version.
