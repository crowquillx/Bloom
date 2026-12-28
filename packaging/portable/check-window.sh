#!/usr/bin/env bash
# Opens an installed Bloom on a virtual X11 display with Mesa's software Vulkan
# driver, and checks that the libraries it opens at run time are the packaged
# ones.
#
# Usage: check-window.sh BLOOM LIBRARY_DIRECTORY
set -euo pipefail

if [[ $# -ne 2 ]]; then
    echo "Usage: $0 BLOOM LIBRARY_DIRECTORY" >&2
    exit 2
fi
BLOOM="$1"
LIBRARIES="$2"
WORK="$(mktemp -d)"
pids=()
# shellcheck disable=SC2329 # Called by the trap.
finish() {
    ((${#pids[@]} == 0)) || kill -KILL "${pids[@]}" 2>/dev/null || true
    rm -rf "$WORK"
}
trap finish EXIT

# Xvfb picks a free display and reports its number. Without -noreset it restarts when xwininfo, its
# only client, leaves, and drops Bloom if that connects just then.
mkfifo "$WORK/display"
Xvfb -displayfd 3 -noreset -screen 0 1280x800x24 -nolisten tcp 3> "$WORK/display" 2> "$WORK/xvfb.log" &
pids+=($!)
read -r number < "$WORK/display"
export DISPLAY=":$number"

env -u WAYLAND_DISPLAY HOME="$WORK" "$BLOOM" --test-mode &
bloom=$!
pids+=("$bloom")
packaged=(libXcursor.so.1 libXi.so.6 libvulkan.so.1 libxkbcommon.so.0 libxkbcommon-x11.so.0)

ready() {
    xwininfo -root -tree | grep -qF '"Bloom"' || return 1
    local library
    for library in "${packaged[@]}"; do
        grep -qF " $LIBRARIES/$library" "/proc/$bloom/maps" || { missing="$library"; return 1; }
    done
}
missing="its window"
for _ in $(seq 120); do
    kill -0 "$bloom" 2>/dev/null || { echo "Bloom ended early" >&2; exit 1; }
    if ready; then
        echo "Bloom opened a window with its packaged libraries"
        exit 0
    fi
    sleep 0.5
done
echo "Bloom did not open $missing from $LIBRARIES within a minute" >&2
exit 1
