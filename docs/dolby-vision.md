# Dolby Vision processing and Profile 7 FEL

Bloom lets mpv apply the Dolby Vision data of a film: the RPU (metadata for each scene) and, for
profile 7, the full enhancement layer (FEL). What leaves the computer is HDR10 or SDR; Bloom never
sends Dolby Vision itself over HDMI. HDR on the display therefore does not prove that the RPU or FEL
was used.

## What happens to a file

| Source | Result |
| --- | --- |
| SDR | No Dolby Vision filter and no HDR request |
| HDR10, HLG | HDR, or tone-mapped to SDR, as the settings say |
| Profile 5 | It has no HDR10 picture of its own. mpv makes one from the RPU, and it goes out as HDR. "Dolby Vision without HDR10" in the settings can turn it into SDR instead |
| Profile 7 with MEL | RPU applied; the minimal layer holds no picture data |
| Profile 7 with FEL | Both layers combined, if this mpv can |
| Profile 8 | RPU applied to the HDR10 or HLG picture |

The server says which profile a file has. `FEL` or `MEL` in a file name is only a hint for the log.

`HdrKind` in `crates/bloom-policy/src/hdr.rs` classifies the file, and `HdrInput::output` decides
between HDR and SDR. Tone mapping comes after the Dolby Vision processing. Bloom never asks the
server to transcode because of HDR.

An mpv profile decides what the display is told: `target`, its own limits (the default), or
`source-dynamic`, the video's metadata. On Linux some desktops need more; see [HDR and refresh rate
on Linux](linux-hdr.md).

## The filter

For Dolby Vision, `with_dolby_vision_filter` in `crates/bloom-policy/src/dolby_vision.rs` adds:

```text
--vf-append=@bloom-dovi:format=dolbyvision=yes:enhancement-layer=yes
```

It comes after every other option, since a later `--vf=` would drop it, and leaves the user's
filters and shaders alone. An older mpv gets `dolbyvision=yes` only, or no filter if it does not
know that either: an unknown option would keep it from starting. A user's filter can still remove
the data before Bloom's. Bloom keeps it, and logs "These options remove Dolby Vision".

## Which player can do it

| Backend | |
| --- | --- |
| `win-libmpv` | Yes, with `gpu-next` and the packaged DLL. Not yet verified on real hardware |
| `external-mpv-ipc` | Yes, if that mpv can. The packaged one can; another one may be too old |
| `linux-libmpv-opengl` | No. Its software renderer applies neither RPU nor FEL |

## What FEL needs

All of these; a version number alone proves nothing:

- mpv with [PR #17932](https://github.com/mpv-player/mpv/pull/17932), merged on July 1, 2026
- FFmpeg with the `dovi_split` bitstream filter: libavcodec 62.36.100, first released in FFmpeg 9.0
- libplacebo with API 370. mpv also builds with an older one and then silently leaves the FEL
  renderer out
- the `gpu-next` output

## Finding out

`crates/bloom-mpv/src/probe.rs` asks external mpv in the background which filter options it takes,
with a deadline of 4 seconds for each question. The embedded players ask libmpv itself.
`FelCapability` turns the answers into one log line:

```text
fel=supported (mpv-el=… ffmpeg-dovi_split=… libplacebo=… renderer=…)
```

`unknown` means that there is no evidence, not that it is missing. Builds that ship the pinned mpv
set `BLOOM_PINNED_MPV_DESCRIBE`, so Bloom recognises the checked one.

During playback Bloom logs "Playback diagnostics" under `bloom.playback`, 1.5 and 8 seconds after
the file opened. The line (`PlaybackDiagnostics` in `crates/bloom-policy/src/diagnostics.rs`) has
what is really in use: output, decoder and whether it fell back to software, colour hints, filters,
formats, dropped frames, and for Dolby Vision whether the RPU reached the renderer and FEL was
combined. What mpv does not report stays "unavailable" or unknown. Only the renderer's enhancement
layer pass proves FEL.

## Dependency audit and pins

`packaging/dependencies.json` is the record. Every package ships this stack:

| Component | Pin |
| --- | --- |
| mpv, everywhere | `v0.42.0-269-gafd386480`, commit `afd386480c27e8556e9fdef503a9ca82ab754d4f` |
| Windows SDK | shinchiro `mpv-dev-x86_64-20261210-git-afd386480c.7z`, SHA-256 `9f7cb0c52e4e1297aa5ab2e33fe59273b81646a8d93b9361042d8d4c875d3af5` |
| Windows FFmpeg | `N-129782-ga08586ab6`, commit `a08586ab61540afbf523538f6896af8969a22483` |
| Windows libplacebo | `v7.414.0 (v7.387.0-254-gbd81996-dirty)`, as the DLL reports it |
| Linux libplacebo | `7.414.0`, commit `bd819969bc5de677e9ed01bba984d8799a7ea04e` |
| Linux FFmpeg | `9.0.2` |

**Windows.** Headers, import library and DLL come from one archive with one checksum. The DLL
contains FFmpeg and libplacebo; since its libplacebo is marked `dirty`, only the checksum says
exactly what is in it. shinchiro keeps archives for a limited time. The second address in the record
is a mirror among Bloom's releases; being listed does not mean that the file is there. Before the
original goes away, a maintainer has to put the same archive there or move the pin.

CI builds with `-RequireFelCapableMpv`. `scripts/package-windows.ps1` checks the packaged DLL again
and writes `mpv-provenance.json` beside it. `-AllowUnverifiedMpv` turns its error into a warning,
for local packages only.

**Nix.** `nix/mpv-stack.nix` builds one mpv for the program on `PATH` and for libmpv. FFmpeg is the
unchanged one from nixpkgs, so it comes from the binary cache; if its version is not the pinned one,
evaluation fails.

**AppImage, Debian and tar.** `packaging/portable/build-mpv.sh` builds the same versions in an
Ubuntu 24.04 container, with newer Wayland and Vulkan libraries that go into the package. Graphics
drivers stay the computer's own.

**Flatpak.** `packaging/flatpak/com.github.crowquillx.Bloom.yml` builds the same versions under
`/app`, with Vulkan off. mpv there renders with OpenGL.

After changing a pin, check without a film:

```sh
nix build .#checks.x86_64-linux.mpv-fel-capability .#checks.x86_64-linux.dependency-pins
```

`scripts/check-mpv-fel-capability.py` tries the options, compares versions and looks in the
libraries for the compiled code. The markers it looks for belong to these sources; update them when
upstream changes. This does not replace playing a real FEL film.

## Trying it with a film

Use a profile 7 FEL file you may legally use, and do not add it to the repository.

```sh
mpv_package=$(nix build --no-link --print-out-paths '.#mpv^out')
nix develop --command python3 -I scripts/verify-dolby-vision-fel.py \
  --mpv "$mpv_package/bin/mpv" --sample /path/to/p7-fel.mkv \
  --output /tmp/bloom-fel-check --start 30 --seconds 8 --output-mode sdr
```

It plays the same place with and without the enhancement layer and writes `report.json`, logs and
pictures. It passes only if mpv combined the layers in the first run, not in the second, and the
pictures differ. A frame to which FEL adds nothing fails; try another place then. Repeat with
`--output-mode hdr` on an HDR display. `--hwdec=no` tests software decoding.

The script tests mpv, not Bloom, so look at Bloom's log for the same film as well. What was tried is
in [manual validation](manual-validation.md#dolby-vision-fel-upgrade).
