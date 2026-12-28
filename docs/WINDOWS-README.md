# Building Bloom on Windows

This guide explains how to build Bloom natively on Windows with the provided
PowerShell script.

## Prerequisites

1.  **Rust**: install [rustup](https://rustup.rs) and keep its default MSVC
    toolchain. `packaging/dependencies.json` (`rust.version`) names the version
    CI uses; newer stable versions work too.
2.  **C++ build tools**: **Visual Studio 2022** or newer, or its Build Tools,
    with the "Desktop development with C++" workload (MSVC x64). Rust needs its
    linker, and SQLite is compiled with its C compiler.
3.  **7-Zip**, with `7z` on `PATH`, to unpack the libmpv that `build.ps1` fetches.
4.  **Git**, to fetch the UI toolkit.

Qt and CMake are no longer needed.

## Building using build.ps1

1.  Open PowerShell in the repository folder.
2.  Run the script:

    ```powershell
    .\scripts\build.ps1
    ```

    This will:
    *   Fetch and verify the pinned libmpv.
    *   Build Bloom in `build-windows/`.
    *   Put `Bloom.exe` and `libmpv-2.dll` into `install-windows/bin/`. Start it
        from there.

### Customizing the build

**Clean rebuild:**

```powershell
.\scripts\build.ps1 -Clean
```

**Debug build:**

```powershell
.\scripts\build.ps1 -Config Debug
```

**Another libmpv:** set `MPV_ROOT` to an extracted `mpv-dev` SDK. The script
warns when it is not the pinned one.

## Running Cargo yourself

`cargo build --release --package bloom` and `cargo test --workspace` work
without the script. Bloom only looks for libmpv next to its own executable, so
copy `libmpv-2.dll` beside `bloom.exe` before you play something, or set
`BLOOM_LIBMPV` to its path.

## Packaging

To stage the portable package and build the installer, see
[WINDOWS-BUILD.md](WINDOWS-BUILD.md).

## Running tests on Windows

```powershell
.\scripts\build.ps1 -BuildTests
.\scripts\run-windows-tests.ps1
```

To run only the tests whose name contains some text:

```powershell
.\scripts\run-windows-tests.ps1 -Filter manifest
```
