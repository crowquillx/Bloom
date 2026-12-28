#!/usr/bin/env bash
set -euo pipefail

export DEBIAN_FRONTEND=noninteractive
apt-get update
# The second group only starts the finished program on a virtual display.
apt-get install -y --no-install-recommends \
    build-essential ca-certificates cmake curl file git libgl1-mesa-dev \
    libwayland-dev libxkbcommon-dev ninja-build patchelf pkg-config python3 \
    xz-utils zsync \
    libfontconfig1 libx11-6 libx11-xcb1 libxcb1 libxcursor1 libxi6 \
    libxkbcommon-x11-0 mesa-vulkan-drivers x11-utils xvfb

DEPS=/workspace/packaging/dependencies.json
jq_read() { python3 -c "import json; print(json.load(open('$DEPS'))$1)"; }
RUST_VERSION="$(jq_read "['rust']['version']")"
RUST_SHA="$(jq_read "['rust']['linux_sha256']")"
LINUXDEPLOY_VERSION="$(jq_read "['portable']['linuxdeploy_version']")"
LINUXDEPLOY_SHA="$(jq_read "['portable']['linuxdeploy_sha256']")"

# /cache is mounted only when the caller passes BLOOM_PORTABLE_CACHE_DIR. It
# holds the finished mpv prefix, Cargo's downloads and its target directory.
export CARGO_HOME=/build/cargo-home CARGO_TARGET_DIR=/build/target
if [[ -d /cache ]]; then
    export BLOOM_MPV_CACHE=/cache/bloom-mpv.tar
    export CARGO_HOME=/cache/cargo/home CARGO_TARGET_DIR=/cache/cargo/target
    # Under Docker the container runs as real root; hand the cache back to the
    # calling user. Podman's keep-id mapping already writes as that user.
    if [[ -n "${BLOOM_CACHE_OWNER:-}" ]]; then
        trap 'chown -R "$BLOOM_CACHE_OWNER" /cache' EXIT
    fi
fi

bash /workspace/packaging/portable/build-mpv.sh
export LD_LIBRARY_PATH="/opt/bloom-mpv/lib"
export APPIMAGE_EXTRACT_AND_RUN=1

RUST_NAME="rust-$RUST_VERSION-x86_64-unknown-linux-gnu"
curl -fsSL --retry 3 "https://static.rust-lang.org/dist/$RUST_NAME.tar.xz" -o /tmp/rust.tar.xz
echo "$RUST_SHA  /tmp/rust.tar.xz" | sha256sum -c -
tar -xf /tmp/rust.tar.xz -C /tmp
"/tmp/$RUST_NAME/install.sh" --prefix=/opt/rust --disable-ldconfig \
    --components=rustc,cargo,rust-std-x86_64-unknown-linux-gnu
export PATH="/opt/rust/bin:$PATH"

curl -fsSL --retry 3 \
    "https://github.com/linuxdeploy/linuxdeploy/releases/download/$LINUXDEPLOY_VERSION/linuxdeploy-x86_64.AppImage" \
    -o /usr/local/bin/linuxdeploy
echo "$LINUXDEPLOY_SHA  /usr/local/bin/linuxdeploy" | sha256sum -c -
chmod +x /usr/local/bin/linuxdeploy

# Only what the build reads, so a developer's target directory stays out. That
# leaves .cargo/config.toml behind too, which asks for clang and mold.
mkdir -p /build
cd /workspace
cp -a Cargo.toml Cargo.lock LICENSE THIRD_PARTY_NOTICES.md crates packaging scripts /build/
chmod -R u+w /build/crates /build/packaging /build/scripts
cd /build
BLOOM_PINNED_MPV_DESCRIBE="$(jq_read "['mpv']['describe']")"
export BLOOM_PINNED_MPV_DESCRIBE
# Bloom opens its libraries at run time, which searches its own RUNPATH.
# shellcheck disable=SC2016 # $ORIGIN is for the loader.
RUSTFLAGS='-C link-arg=-Wl,-rpath,$ORIGIN/../lib,--enable-new-dtags' \
    cargo build --release --locked --package bloom --jobs "${BLOOM_BUILD_JOBS:-$(nproc)}"
STAGE=/build/stage/usr
bash packaging/linux/install.sh "$CARGO_TARGET_DIR/release/bloom" "$STAGE"

# linuxdeploy follows linked libraries only, so name the ones Bloom opens at run
# time. It leaves out X11, xcb and fontconfig, which every desktop has.
APPDIR=/build/AppDir
linuxdeploy \
    --appdir "$APPDIR" \
    --executable "$STAGE/bin/bloom" \
    --executable /opt/bloom-mpv/bin/mpv \
    --library /opt/bloom-mpv/lib/libmpv.so.2 \
    --library /usr/lib/x86_64-linux-gnu/libXcursor.so.1 \
    --library /usr/lib/x86_64-linux-gnu/libXi.so.6 \
    --library /usr/lib/x86_64-linux-gnu/libxkbcommon.so.0 \
    --library /usr/lib/x86_64-linux-gnu/libxkbcommon-x11.so.0 \
    --desktop-file "$STAGE/share/applications/com.github.crowquillx.Bloom.desktop" \
    --icon-file "$STAGE/share/icons/hicolor/scalable/apps/com.github.crowquillx.Bloom.svg"

# linuxdeploy excludes Wayland and Vulkan libraries by default. This mpv
# needs newer client APIs than Ubuntu 24.04, so ship the compatible clients.
# GPU drivers and ICDs remain host-owned.
for library in libwayland-client.so libwayland-cursor.so libwayland-egl.so libvulkan.so; do
    cp -L "/opt/bloom-mpv/lib/$library" "$APPDIR/usr/lib/$(readelf -d "/opt/bloom-mpv/lib/$library" | sed -n 's/.*SONAME.*\[\(.*\)\].*/\1/p')"
done
export LD_LIBRARY_PATH="$APPDIR/usr/lib"

# shellcheck disable=SC2016
readelf -d "$APPDIR/usr/bin/bloom" | grep -F 'RUNPATH' | grep -F '$ORIGIN/../lib' || {
    echo "The deployed Bloom does not search its own lib directory" >&2
    exit 1
}
while IFS= read -r -d '' elf; do
    if unresolved="$(ldd "$elf" 2>/dev/null | grep 'not found' || true)" && [[ -n "$unresolved" ]]; then
        echo "Unresolved runtime dependencies in $elf:" >&2
        echo "$unresolved" >&2
        exit 1
    fi
done < <(find "$APPDIR/usr" -type f -print0)

"$APPDIR/usr/bin/bloom" --version
"$APPDIR/usr/bin/mpv" --version
"$APPDIR/usr/bin/bloom" --seek-preview-helper --self-test

python3 -I /build/scripts/check-mpv-fel-capability.py \
    --dependencies "$DEPS" \
    --mpv "$APPDIR/usr/bin/mpv" \
    --library "$(find "$APPDIR/usr/lib" -maxdepth 1 -name 'libmpv.so.*' | head -1)" \
    --library "$(find "$APPDIR/usr/lib" -maxdepth 1 -name 'libavcodec.so.*' | head -1)" \
    --library "$(find "$APPDIR/usr/lib" -maxdepth 1 -name 'libplacebo.so.*' | head -1)" \
    --require-fel --require-pin

cp -a "$STAGE/share/." "$APPDIR/usr/share/"
cp -a /opt/bloom-mpv/share/licenses/. "$APPDIR/usr/share/licenses/"

ARCH=x86_64 OUTPUT="/output/Bloom-${BLOOM_VERSION}-linux-x86_64.AppImage" \
    linuxdeploy --appdir "$APPDIR" --output appimage

env -u LD_LIBRARY_PATH "/output/Bloom-${BLOOM_VERSION}-linux-x86_64.AppImage" --version

tar --sort=name --mtime='UTC 1970-01-01' --owner=0 --group=0 --numeric-owner \
    -C "$APPDIR/usr" -czf "/output/Bloom-${BLOOM_VERSION}-linux-x86_64.tar.gz" .

DEB="/output/bloom_${BLOOM_VERSION}_amd64.deb"
bash /build/packaging/portable/build-deb.sh "$APPDIR" "$BLOOM_VERSION" "$DEB"
# Install the package and start it without the build's LD_LIBRARY_PATH, so the
# relocated tree must resolve its libraries and mpv on its own.
apt-get install -y --no-install-recommends "$DEB"
test "$(readlink /usr/bin/bloom)" = /opt/bloom/bin/bloom
unset LD_LIBRARY_PATH
/usr/bin/bloom --version
/opt/bloom/bin/mpv --version
/usr/bin/bloom --seek-preview-helper --self-test
bash /build/packaging/portable/check-window.sh /usr/bin/bloom /opt/bloom/lib

cd /output
sha256sum \
    "Bloom-${BLOOM_VERSION}-linux-x86_64.AppImage" \
    "Bloom-${BLOOM_VERSION}-linux-x86_64.tar.gz" \
    "bloom_${BLOOM_VERSION}_amd64.deb" > SHA256SUMS-linux-x86_64.txt
