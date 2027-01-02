#!/usr/bin/env bash
#
# Bumps the Bloom project version across all relevant files.
#
# Usage:
#   ./scripts/bump-version.sh 0.4.0
#   ./scripts/bump-version.sh 0.4.0 --tag
#

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(dirname "$SCRIPT_DIR")"

TAG=false

usage() {
    echo "Usage: $0 <X.Y.Z> [--tag]"
    echo ""
    echo "Arguments:"
    echo "  X.Y.Z    New version (e.g. 0.4.0)"
    echo "  --tag    Commit changes, create annotated tag, and show push instructions"
    exit 1
}

# Parse arguments
[[ $# -lt 1 ]] && usage
VERSION="$1"
shift

if [[ ! "$VERSION" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
    echo "Error: Version must be in X.Y.Z format (got: $VERSION)" >&2
    exit 1
fi

for arg in "$@"; do
    case "$arg" in
        --tag) TAG=true ;;
        *) echo "Unknown option: $arg" >&2; usage ;;
    esac
done

echo -e "\033[36mBumping version to $VERSION\033[0m"

# --- VERSION ---
printf '%s\n' "$VERSION" > "$REPO_ROOT/VERSION"
echo -e "  \033[32mUpdated VERSION\033[0m"

# --- Cargo.toml and Cargo.lock ---
# The program's own version. Every Bloom crate inherits it.
sed -i "/^\[workspace\.package\]/,/^\[/s/^version = \".*\"/version = \"$VERSION\"/" "$REPO_ROOT/Cargo.toml"
sed -i "/^name = \"bloom\(-[a-z]*\)\?\"$/{n;s/^version = \".*\"/version = \"$VERSION\"/}" "$REPO_ROOT/Cargo.lock"
grep -qF "version = \"$VERSION\"" "$REPO_ROOT/Cargo.toml"
echo -e "  \033[32mUpdated Cargo.toml and Cargo.lock\033[0m"

# PKGBUILD's pkgver() and the CI installer build (makensis /DVERSION=...) read
# VERSION. The Nix package fails to evaluate if VERSION and Cargo.toml differ.

echo ""
echo -e "\033[36m========================================\033[0m"
echo -e "\033[36m Version bumped to $VERSION\033[0m"
echo -e "\033[36m========================================\033[0m"

# --- Generate release notes ---
echo ""
echo -e "\033[36mGenerating release notes...\033[0m"
bash "$SCRIPT_DIR/generate-release-notes.sh" "$VERSION"

if $TAG; then
    echo -e "\n\033[36mCommitting and tagging...\033[0m"
    cd "$REPO_ROOT"
    git add -A
    git commit -m "release: v$VERSION"
    git tag -a "v$VERSION" -F "$REPO_ROOT/RELEASE_NOTES.md"

    echo -e "\n\033[33m Next steps:\033[0m"
    echo "  1. Push to trigger the release CI:"
    echo "     git push origin main v$VERSION"
    echo "  2. CI will automatically create a GitHub Release 'Bloom v$VERSION'"
    echo "     with versioned Windows and Linux artifacts."
else
    echo -e "\n\033[33m Next steps:\033[0m"
    echo "  1. Review the changes:  git diff"
    echo "  2. Commit:              git add -A && git commit -m \"release: v$VERSION\""
    echo "  3. Tag:                 git tag -a v$VERSION -F RELEASE_NOTES.md"
    echo "  4. Push:                git push origin main v$VERSION"
    echo ""
    echo "  Or re-run with --tag to do steps 2-3 automatically:"
    echo "     ./scripts/bump-version.sh $VERSION --tag"
fi
