# Maintainer: crowquillx
#
# Development package built from the main branch. pkgver() derives the version
# from the VERSION file and the commit, so release bumps need no edit here.
pkgname=bloom-jellyfin-git
_srcname=Bloom
pkgver=0.8.0
pkgrel=1
pkgdesc="Media client for Jellyfin and Silo servers"
arch=('x86_64')
url="https://github.com/crowquillx/Bloom"
license=('MIT')
# Bloom opens all but gcc-libs at run time, so namcap calls them unneeded.
depends=(
    'fontconfig'
    'gcc-libs'
    'libx11'
    'libxcb'
    'libxcursor'
    'libxi'
    'libxkbcommon'
    'libxkbcommon-x11'
    'mpv'
    'vulkan-driver'
    'vulkan-icd-loader'
    'wayland'
)
optdepends=(
    'libpulse: notice audio output changes while nothing plays'
    'org.freedesktop.secrets: keep sign-ins in a keyring'
)
makedepends=(
    'cargo'
    'git'
)
# Replaces the old non-git package; pacman offers to remove it on install.
provides=('bloom-jellyfin')
conflicts=('bloom-jellyfin')
source=("$_srcname::git+https://github.com/crowquillx/Bloom.git#branch=main")
sha256sums=('SKIP')
# makepkg's LTO flags reach the C code in SQLite and ring, whose objects Rust's
# linker step then cannot read.
options=('!lto')

pkgver() {
    cd "$_srcname"
    printf '%s.r%s.g%s' \
        "$(tr -d '\n' < VERSION)" \
        "$(git rev-list --count HEAD)" \
        "$(git rev-parse --short=7 HEAD)"
}

prepare() {
    cd "$_srcname"
    export CARGO_HOME="$srcdir/cargo-home"
    cargo fetch --locked --target x86_64-unknown-linux-gnu
}

build() {
    cd "$_srcname"
    export CARGO_HOME="$srcdir/cargo-home"
    # .cargo/config.toml asks for clang and mold, which only speed up
    # development builds. An empty RUSTFLAGS overrides its flags.
    export CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER=cc RUSTFLAGS="${RUSTFLAGS:-}"
    cargo build --release --frozen --package bloom
}

package() {
    cd "$_srcname"
    bash packaging/linux/install.sh target/release/bloom "$pkgdir/usr"
    install -Dm644 LICENSE "$pkgdir/usr/share/licenses/$pkgname/LICENSE"
}
