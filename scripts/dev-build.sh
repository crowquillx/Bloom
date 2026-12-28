#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
BUILD_DIR="$ROOT/build-dev"
BUILD_TYPE="Debug"
BUILD_TESTS=false
JOBS="${BLOOM_BUILD_JOBS:-$(nproc)}"
CLEAN=false
CONFIGURE_ONLY=false
RUN=false

usage() {
    cat <<'EOT'
Usage: ./scripts/dev-build.sh [options]

Builds Bloom with Cargo in the Nix-pinned development environment. Later runs
rebuild only what changed.

Options:
  --build-dir DIR       Cargo target directory (default: build-dev)
  --build-type TYPE     Debug, Release or RelWithDebInfo (default: Debug)
  --tests               Also build the tests of every crate
  --jobs N              Parallel build jobs (default: BLOOM_BUILD_JOBS or CPU count)
  --clean               Remove the build directory first
  --configure-only      Download the dependencies without building
  --run                 Run Bloom after a successful build
  -h, --help            Show this help
EOT
}

while (($#)); do
    case "$1" in
        --build-dir) [[ $# -ge 2 ]] || { echo "--build-dir requires a value" >&2; exit 2; }; BUILD_DIR="$2"; shift 2 ;;
        --build-type) [[ $# -ge 2 ]] || { echo "--build-type requires a value" >&2; exit 2; }; BUILD_TYPE="$2"; shift 2 ;;
        --tests) BUILD_TESTS=true; shift ;;
        --jobs) [[ $# -ge 2 ]] || { echo "--jobs requires a value" >&2; exit 2; }; JOBS="$2"; shift 2 ;;
        --clean) CLEAN=true; shift ;;
        --configure-only) CONFIGURE_ONLY=true; shift ;;
        --run) RUN=true; shift ;;
        -h|--help) usage; exit 0 ;;
        *) echo "Unknown argument: $1" >&2; usage >&2; exit 2 ;;
    esac
done

[[ "$BUILD_DIR" == /* ]] || BUILD_DIR="$ROOT/$BUILD_DIR"

PROFILE_ARGS=()
PROFILE_DIR=debug
case "$BUILD_TYPE" in
    Debug) ;;
    Release) PROFILE_ARGS=(--release); PROFILE_DIR=release ;;
    RelWithDebInfo)
        PROFILE_ARGS=(--release); PROFILE_DIR=release
        export CARGO_PROFILE_RELEASE_DEBUG=line-tables-only CARGO_PROFILE_RELEASE_STRIP=none ;;
    *) echo "Unknown build type: $BUILD_TYPE (expected Debug, Release or RelWithDebInfo)" >&2; exit 2 ;;
esac

if [[ -z "${IN_NIX_SHELL:-}" ]]; then
    args=(--build-dir "$BUILD_DIR" --build-type "$BUILD_TYPE" --jobs "$JOBS")
    $BUILD_TESTS && args+=(--tests)
    $CLEAN && args+=(--clean)
    $CONFIGURE_ONLY && args+=(--configure-only)
    $RUN && args+=(--run)
    exec nix develop "$ROOT" --command "$ROOT/scripts/dev-build.sh" "${args[@]}"
fi

for required_command in cargo clang mold; do
    command -v "$required_command" >/dev/null || {
        echo "Required command not found in development shell: $required_command" >&2
        exit 1
    }
done

if $CLEAN; then
    echo "Removing $BUILD_DIR"
    rm -rf -- "$BUILD_DIR"
fi

echo "Building Bloom"
echo "  build directory: $BUILD_DIR"
echo "  build type:      $BUILD_TYPE"
echo "  tests:           $BUILD_TESTS"

export CARGO_TARGET_DIR="$BUILD_DIR"
cd "$ROOT"

if $CONFIGURE_ONLY; then
    exec cargo fetch --locked
fi

cargo build --locked --package bloom --jobs "$JOBS" "${PROFILE_ARGS[@]}"
if $BUILD_TESTS; then
    cargo test --locked --workspace --no-run --jobs "$JOBS" "${PROFILE_ARGS[@]}"
fi

if $RUN; then
    exec "$BUILD_DIR/$PROFILE_DIR/bloom"
fi
