#!/usr/bin/env bash
# Installs a built Bloom and its desktop files below a prefix. The Nix package,
# the portable build, the Flatpak and the Arch package all use this script.
#
# Usage: install.sh BLOOM_BINARY PREFIX
set -euo pipefail

if [[ $# -ne 2 ]]; then
    echo "Usage: $0 BLOOM_BINARY PREFIX" >&2
    exit 2
fi
BINARY="$1"
PREFIX="$2"
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
APP_ID=com.github.crowquillx.Bloom
FILES="$ROOT/packaging/linux"
LICENSES="$PREFIX/share/licenses/Bloom"

install -Dm755 "$BINARY" "$PREFIX/bin/bloom"
install -Dm644 "$FILES/$APP_ID.desktop" "$PREFIX/share/applications/$APP_ID.desktop"
install -Dm644 "$FILES/$APP_ID.svg" "$PREFIX/share/icons/hicolor/scalable/apps/$APP_ID.svg"
install -Dm644 "$FILES/$APP_ID.metainfo.xml" "$PREFIX/share/metainfo/$APP_ID.metainfo.xml"

# Fonts, shaders and controller mappings are inside the binary; their licences
# must travel with it.
install -Dm644 "$ROOT/LICENSE" "$LICENSES/LICENSE"
install -Dm644 "$ROOT/THIRD_PARTY_NOTICES.md" "$LICENSES/THIRD_PARTY_NOTICES.md"
install -Dm644 "$ROOT/packaging/CRATE-LICENSES.txt" "$LICENSES/CRATE-LICENSES.txt"
install -Dm644 "$ROOT/crates/bloom/assets/fonts/LICENSE.txt" "$LICENSES/Fonts-LICENSE.txt"
install -Dm644 "$ROOT/crates/bloom-config/assets/mpv-fonts/LICENSE-GandhiSans.txt" "$LICENSES/GandhiSans-LICENSE.txt"
install -Dm644 "$ROOT/crates/bloom-config/assets/gamepads/LICENSE" "$LICENSES/Gamepads-LICENSE"
