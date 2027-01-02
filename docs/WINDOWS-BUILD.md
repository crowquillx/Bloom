# Building Bloom Packages for Windows

Windows builds are native MSVC x64 builds with the embedded `win-libmpv`
backend. Windows always uses embedded libmpv, and only `scripts/build.ps1`
fetches and verifies the pinned one. For a first local build, see
[WINDOWS-README.md](WINDOWS-README.md).

## Pinned versions

`packaging/dependencies.json` is the single source for the Windows toolchain
inputs, and CI reads it directly:

- `rust.version`: the Rust toolchain. CI installs it with rustup. Locally, any
  newer stable toolchain works too.
- `mpv.windows_sdk_*`: the libmpv SDK archive, its SHA-256, and mirrors.
  `build.ps1` downloads it into `third_party\mpv`, verifies the checksum, and
  checks the DLL's Dolby Vision FEL support. Bloom opens the DLL at run time, so
  nothing links against the SDK.

CI builds on `windows-2025` with the runner image's newest Visual Studio MSVC
x64 tools, which rustc and the `cc` crate find by themselves.

## Build, test, and package

From any PowerShell prompt:

```powershell
.\scripts\build.ps1 -Clean -RequireFelCapableMpv
.\scripts\package-windows.ps1 -InstallDir install-windows -OutputDir Bloom-Windows
makensis installer.nsi
```

`build.ps1` uses `build-windows\` as Cargo's target directory and puts
`Bloom.exe` and `libmpv-2.dll` into `install-windows\bin\`. The C runtime is
linked in, so the program needs no Visual C++ redistributable.
`package-windows.ps1` stages the portable `Bloom-Windows\` tree: those two
files, `licenses\`, and `mpv-provenance.json`. It starts the staged program and
decodes a test frame with its libmpv. `installer.nsi` packages that tree into
`Bloom-Setup-<version>.exe`.

`-BuildChannel` and `-BuildId` set the metadata the updater compares; see
[build metadata](build.md#build-metadata).

To build and run the tests, use a separate build tree so the packaged binaries
stay as they are (CI does the same for stable releases):

```powershell
.\scripts\build.ps1 -BuildDir build-windows-tests -InstallDir install-windows-tests -Clean -BuildTests
.\scripts\run-windows-tests.ps1 -BuildDir build-windows-tests -InstallDir install-windows-tests
```

## Installer

The installer version comes from `VERSION`. CI passes it explicitly with
`makensis /DVERSION=X.Y.Z installer.nsi`; without `/DVERSION` the script reads
the `VERSION` file. The installer and uninstaller use
`packaging\windows\bloom.ico`.

Install:

- Requires administrator rights and installs for all users. Start menu and
  desktop shortcuts go to the all-users locations. Shortcuts that older
  installers put in the elevating administrator's profile are removed.
- Defaults to `C:\Program Files\Bloom`. An existing install's registered
  `InstallLocation` replaces that default, and `/D=` overrides both.
- Always installs into a folder named `Bloom`. A new install into a typed
  folder such as `C:\Apps` goes to `C:\Apps\Bloom`. A folder that already
  contains `Bloom.exe` is upgraded in place.
- Before copying, removes the previous version's payload, so files a newer
  version dropped, such as the Qt libraries of 0.8 and older, do not linger.
  `package-windows.ps1` stages `bloom-install-manifest.txt`, which lists every
  packaged file and then every packaged directory deepest-first. The installer deletes exactly those files
  and removes a directory only once it is empty, so other files in a shared
  folder survive. An install made before the manifest existed is cleaned with
  a fixed list (`Bloom.exe`, DLLs, `qml\`, `share\`, the Qt plugin folders)
  only in the default `C:\Program Files\Bloom`; anywhere else it is
  overwritten in place, and the manifest covers the next upgrade.
- Writes the 64-bit uninstall registry key the in-app updater checks (see
  [updates](updates.md#install-handoff)).

Uninstall removes the manifest's entries (or, for a pre-manifest install in the
default folder, the fixed list) plus `Uninstall.exe`, then the install folder
only if it is empty. Settings in `%APPDATA%\Bloom` are kept.

## CI

The `windows` job in `.github/workflows/ci.yml` runs the steps above through
`.github/actions/windows-build` and `.github/actions/setup-nsis`, and uploads
`Bloom-Windows.zip` and the installer. The `windows-tests` job runs only for
stable tags (or a manual run with **windows_tests**) and blocks the stable
release if it fails. See [build.md](build.md#windows).
