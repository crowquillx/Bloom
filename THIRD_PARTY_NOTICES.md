Third-Party Notices

This project includes and/or distributes third-party software.

Bloom project license
- Bloom source code is licensed under the MIT License.
- See `LICENSE`.

libmpv / mpv
- Bloom uses mpv/libmpv for playback.
- Windows distribution artifacts may bundle a `libmpv` runtime DLL.
- CI currently sources Windows libmpv SDK/runtime from:
  - https://github.com/shinchiro/mpv-winbuild-cmake/releases/download/20261210/mpv-dev-x86_64-20261210-git-afd386480c.7z
- Upstream mpv project:
  - https://mpv.io/
  - https://github.com/mpv-player/mpv

Licensing for bundled libmpv
- Bloom CI and the Windows auto-fetch helper use the pinned `mpv-dev-x86_64-20261210-git-afd386480c.7z` SDK artifact from the source above.
- Its SHA-256 is `9f7cb0c52e4e1297aa5ab2e33fe59273b81646a8d93b9361042d8d4c875d3af5`.
- That SDK includes mpv `v0.42.0-269-gafd386480`, FFmpeg `N-129782-ga08586ab6`, and libplacebo `v7.414.0 (v7.387.0-254-gbd81996-dirty)`.
- Linux packages build mpv commit `afd386480c27e8556e9fdef503a9ca82ab754d4f`, libplacebo commit `bd819969bc5de677e9ed01bba984d8799a7ea04e`, and FFmpeg `9.0.2`. Source locations and hashes are in `packaging/dependencies.json`, `nix/mpv-stack.nix`, and the Flatpak manifest.
- mpv/libmpv licensing details are defined by the upstream artifact and its included license files.
- When redistributing Bloom binaries that bundle libmpv, include the corresponding upstream license texts/notices provided with that libmpv artifact.

Important note
- If a non-LGPL mpv/libmpv artifact is used for packaging, licensing obligations may differ.
- Verify the exact license metadata of the bundled mpv/libmpv package before distribution.

Portable Wayland and Vulkan clients
- Portable Linux artifacts also bundle Wayland client libraries from Wayland `1.23.1` and the Vulkan loader from `vulkan-sdk-1.4.309.0`.
- The build uses matching Vulkan headers and wayland-protocols `1.45`.
- Source license files are copied to the artifact's `share/licenses/` directory with the playback stack license files.
- Sources:
  - https://gitlab.freedesktop.org/wayland/wayland
  - https://gitlab.freedesktop.org/wayland/wayland-protocols
  - https://github.com/KhronosGroup/Vulkan-Loader
  - https://github.com/KhronosGroup/Vulkan-Headers

nv-codec-headers
- Portable Linux builds compile FFmpeg with nv-codec-headers `12.2.72.0` for NVIDIA codec support.
- These headers use the MIT License and carry individual copyright notices.
- Portable artifacts include the original headers and their full notices in `share/licenses/nv-codec-headers/`.
- Source: https://github.com/FFmpeg/nv-codec-headers

Bundled mpv GLSL shaders
- Bloom bundles these shader files under `crates/bloom-config/assets/mpv-shaders/` and copies them to Bloom's mpv config shader directory at runtime:
  - `FSRCNNX_x2_8-0-4-1.glsl`
  - `KrigBilateral.glsl`
  - `SSimDownscaler.glsl`
  - `ArtCNN_C4F16.glsl`
  - `nnedi3-nns32-win8x6.hook`
- `FSRCNNX_x2_8-0-4-1.glsl`, `KrigBilateral.glsl`, `SSimDownscaler.glsl`, and
  `nnedi3-nns32-win8x6.hook` state GNU Lesser General Public License version 3.0 or later.
- `ArtCNN_C4F16.glsl` states the MIT License in its file header.
- Sources:
  - FSRCNNX: https://github.com/igv/FSRCNN-TensorFlow/releases/tag/1.1
  - KrigBilateral: https://gist.github.com/igv/a015fc885d5c22e6891820ad89555637
  - SSimDownscaler: https://gist.github.com/igv/36508af3ffc84410fe39761d6969be10
  - ArtCNN: https://github.com/Artoriuz/ArtCNN
  - nnedi3: https://github.com/bjin/mpv-prescalers

KDE's Wayland protocols
- Bloom's Linux build is generated in part from `kde-output-device-v2.xml` and
  `kde-output-management-v2.xml` under `crates/bloom-mpv/protocols/`. They state the MIT-CMU
  License and carry their copyright notices.
- Source: https://invent.kde.org/libraries/plasma-wayland-protocols

gamescope's Wayland protocol
- Bloom's Linux build is generated in part from `gamescope-control.xml` under
  `crates/bloom-mpv/protocols/`. It states the MIT License and Valve's copyright notice.
- Source: https://github.com/ValveSoftware/gamescope

Bundled Gandhi Sans fonts
- Bloom bundles Gandhi Sans OpenType fonts under `crates/bloom-config/assets/mpv-fonts/` and copies them
  to Bloom's mpv config font directory at runtime for libass subtitle styling.
- License text is included at `crates/bloom-config/assets/mpv-fonts/LICENSE-GandhiSans.txt`.
- Source/license reference: https://www.fontsquirrel.com/license/gandhi-sans

Attribution
- Bloom's embedded mpv architecture was inspired by Plezy:
  - https://github.com/edde746/plezy
