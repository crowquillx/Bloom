# Starts the packaged program: its command line, the seek preview helper with
# the packaged libmpv, and a real window on a headless X11 and Wayland server
# with Mesa's software Vulkan driver. The window part proves that every library
# Bloom opens at run time is found through the package alone.
{
  lib,
  runCommand,
  bloom,
  fontconfig,
  mesa,
  weston,
  xorg-server,
  xwininfo,
}:

runCommand "bloom-release-smoke"
  {
    nativeBuildInputs = [
      weston
      xorg-server
      xwininfo
    ];
  }
  ''
    export HOME="$TMPDIR/home" XDG_CACHE_HOME="$TMPDIR/cache" XDG_RUNTIME_DIR="$TMPDIR/run"
    mkdir -p "$HOME" "$XDG_CACHE_HOME"
    mkdir -m 700 "$XDG_RUNTIME_DIR"
    export FONTCONFIG_FILE=${fontconfig.out}/etc/fonts/fonts.conf
    export LC_ALL=C.UTF-8

    output="$(${bloom}/bin/bloom --version 2>&1)"
    printf '%s\n' "$output"
    test "$output" = "Bloom ${bloom.version}"
    ${bloom}/bin/bloom --help | grep -F -- "-v, --verbose"
    ${bloom}/bin/bloom --seek-preview-helper --self-test

    export VK_DRIVER_FILES=${mesa}/share/vulkan/icd.d/lvp_icd.x86_64.json

    # Waits up to a minute for a command to succeed while Bloom keeps running.
    wait_for() {
      local pid="$1"
      shift
      for _ in $(seq 120); do
        kill -0 "$pid" || { echo "Bloom ended early" >&2; return 1; }
        "$@" && return 0
        sleep 0.5
      done
      echo "Timed out: $*" >&2
      return 1
    }
    has_loaded() {
      local library
      for library in "''${@:2}"; do
        grep -qF "/$library" "/proc/$1/maps" || return 1
      done
    }

    echo "== X11"
    # Xvfb reports its display once it takes connections. Without -noreset it restarts when
    # xwininfo, its only client, leaves, and drops Bloom if that connects just then.
    mkfifo "$TMPDIR/display"
    Xvfb -displayfd 3 -noreset -screen 0 1280x800x24 -nolisten tcp 3> "$TMPDIR/display" &
    server=$!
    read -r number < "$TMPDIR/display"
    env -u WAYLAND_DISPLAY DISPLAY=":$number" ${bloom}/bin/bloom --test-mode &
    pid=$!
    has_window() { DISPLAY=":$number" xwininfo -root -tree | grep -F '"Bloom"'; }
    wait_for "$pid" has_window
    wait_for "$pid" has_loaded "$pid" libX11.so.6 libxkbcommon.so.0 libxkbcommon-x11.so.0 libXcursor.so.1 libXi.so.6 libvulkan.so.1
    kill -KILL "$pid"; wait "$pid" || true
    kill "$server"; wait "$server" || true

    echo "== Wayland"
    weston --backend=headless --renderer=pixman --socket=bloom-smoke --idle-time=0 --no-config &
    server=$!
    for _ in $(seq 60); do [ -S "$XDG_RUNTIME_DIR/bloom-smoke" ] && break; sleep 0.5; done
    env -u DISPLAY WAYLAND_DISPLAY=bloom-smoke ${bloom}/bin/bloom --test-mode &
    pid=$!
    # libxkbcommon is opened with the first keyboard, which this server lacks.
    wait_for "$pid" has_loaded "$pid" libwayland-client.so.0 libvulkan.so.1
    sleep 3
    kill -0 "$pid"
    kill -KILL "$pid"; wait "$pid" || true
    kill "$server"; wait "$server" || true

    touch "$out"
  ''
