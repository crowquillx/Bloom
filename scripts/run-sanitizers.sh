#!/usr/bin/env bash
# Runs the tests of the crates that own processes, threads, foreign code and
# untrusted input under AddressSanitizer or ThreadSanitizer.
#
# nixpkgs' rustc has no sanitizer runtime, so this uses the pinned toolchain
# from rustup. The flags are unstable; RUSTC_BOOTSTRAP allows them on a stable
# compiler.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
MODE="${1:-address}"
JOBS="${BLOOM_BUILD_JOBS:-$(nproc)}"
TARGET=x86_64-unknown-linux-gnu

cargo_args=(test --locked --no-fail-fast --lib --tests --target "$TARGET" --jobs "$JOBS")
case "$MODE" in
    address)
        crates=(bloom-config bloom-http bloom-images bloom-mpv bloom-policy bloom-updates)
        export ASAN_OPTIONS="detect_leaks=1:halt_on_error=1:strict_string_checks=1"
        ;;
    thread)
        # The standard library must be instrumented too, or every std lock
        # looks like a race.
        crates=(bloom-mpv bloom-rt)
        cargo_args+=(-Zbuild-std)
        export TSAN_OPTIONS="halt_on_error=1:history_size=7"
        ;;
    *)
        echo "Usage: $0 address|thread" >&2
        exit 2
        ;;
esac
command -v rustup >/dev/null || { echo "rustup is required for the sanitizer runtimes" >&2; exit 1; }

RUST_VERSION="$(python3 -c "import json; print(json.load(open('$ROOT/packaging/dependencies.json'))['rust']['version'])")"
components=()
[[ "$MODE" == thread ]] && components=(--component rust-src)
rustup toolchain install "$RUST_VERSION" --profile minimal --no-self-update "${components[@]}"
export RUSTUP_TOOLCHAIN="$RUST_VERSION" RUSTC_BOOTSTRAP=1

# Reports and suppressions name functions, which takes a symbolizer. Ubuntu's
# carries its version.
symbolizer="$(compgen -c llvm-symbolizer | sort -uV | tail -1)"
[[ -n "$symbolizer" ]] || { echo "llvm-symbolizer is required to name functions" >&2; exit 1; }
symbolizer="external_symbolizer_path=$(command -v "$symbolizer")"
export ASAN_OPTIONS="${ASAN_OPTIONS:-}:$symbolizer" TSAN_OPTIONS="${TSAN_OPTIONS:-}:$symbolizer"
export LSAN_OPTIONS="suppressions=$ROOT/scripts/sanitizer-leaks.txt:print_suppressions=0"

export CARGO_TARGET_DIR="${BLOOM_ANALYSIS_BUILD_DIR:-$ROOT/build-analysis/$MODE}"
# Overrides .cargo/config.toml, which needs clang and mold.
export CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER=cc
export RUSTFLAGS="-Zsanitizer=$MODE -Cforce-frame-pointers=yes"
for crate in "${crates[@]}"; do cargo_args+=(--package "$crate"); done
cd "$ROOT"
exec cargo "${cargo_args[@]}"
