#!/usr/bin/env bash
# Runs the tests of every crate and reports the lines they cover.
#
# nixpkgs builds rustc with another LLVM than the profile runtime inside it, so
# nothing reads the profiles it writes. This uses the pinned toolchain from
# rustup and its own LLVM tools.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
REPORT_DIR="${BLOOM_COVERAGE_REPORT_DIR:-$ROOT/build-analysis/coverage-report}"
JOBS="${BLOOM_BUILD_JOBS:-$(nproc)}"
CARGO_LLVM_COV_VERSION=0.9.0
command -v rustup >/dev/null || { echo "rustup is required for the matching LLVM tools" >&2; exit 1; }

RUST_VERSION="$(python3 -c "import json; print(json.load(open('$ROOT/packaging/dependencies.json'))['rust']['version'])")"
rustup toolchain install "$RUST_VERSION" --profile minimal --no-self-update --component llvm-tools
export RUSTUP_TOOLCHAIN="$RUST_VERSION"

export CARGO_TARGET_DIR="${BLOOM_ANALYSIS_BUILD_DIR:-$ROOT/build-analysis/coverage}"
# Overrides .cargo/config.toml, which needs clang and mold.
export CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER=cc RUSTFLAGS=""
cargo install --locked --version "$CARGO_LLVM_COV_VERSION" --root "$CARGO_TARGET_DIR/tools" --jobs "$JOBS" cargo-llvm-cov
export PATH="$CARGO_TARGET_DIR/tools/bin:$PATH"

cd "$ROOT"
mkdir -p "$REPORT_DIR"
cargo llvm-cov --locked --workspace --no-report --jobs "$JOBS"
cargo llvm-cov report --cobertura --output-path "$REPORT_DIR/coverage.xml"
cargo llvm-cov report --html --output-dir "$REPORT_DIR"
cargo llvm-cov report --json --summary-only --output-path "$REPORT_DIR/coverage-summary.json"
jq -r '
    .data[0].totals |
    "Lines:     \(.lines.covered)/\(.lines.count) (\(.lines.percent * 10 | round / 10)%)",
    "Functions: \(.functions.covered)/\(.functions.count) (\(.functions.percent * 10 | round / 10)%)",
    "Regions:   \(.regions.covered)/\(.regions.count) (\(.regions.percent * 10 | round / 10)%)"
' "$REPORT_DIR/coverage-summary.json" > "$REPORT_DIR/coverage.txt"
cat "$REPORT_DIR/coverage.txt"
