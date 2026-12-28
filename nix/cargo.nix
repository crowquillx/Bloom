# What every Cargo derivation of Bloom shares: the version, the vendored
# dependencies and the metadata compiled into the program.
{ lib }:

let
  version = (lib.importTOML ../Cargo.toml).workspace.package.version;
  pins = lib.importJSON ../packaging/dependencies.json;
in
assert lib.assertMsg (
  version == lib.strings.removeSuffix "\n" (builtins.readFile ../VERSION)
) "Cargo.toml has version ${version}, but VERSION differs; use scripts/bump-version.sh";
{
  inherit version;

  # One hash covers every crate of a Git repository. When the `rune` revision
  # in Cargo.toml changes, put the hash Nix reports here.
  cargoLock = {
    lockFile = ../Cargo.lock;
    outputHashes."rune-0.0.1" = "sha256-s6C3Hyj9fHvX0f0M1EiSVmWtn4+kt4+5re8YCX9TsXk=";
  };

  # `rune-text` includes fonts from `../rune/assets`, its neighbour in Rune's
  # repository. Vendoring puts versions in the directory names, so give it that
  # path too. Cargo skips a directory without a checksum file.
  postPatch = ''
    mkdir "$cargoDepsCopy/rune"
    ln -s "$(echo "$cargoDepsCopy"/rune-[0-9]*)/assets" "$cargoDepsCopy/rune/assets"
  '';

  # Read by `option_env!` in bloom-updates and bloom-mpv.
  env = {
    BLOOM_BUILD_CHANNEL = "stable";
    BLOOM_BUILD_ID = version;
    BLOOM_PINNED_MPV_DESCRIBE = pins.mpv.describe;
  };
}
