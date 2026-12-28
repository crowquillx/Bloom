{
  lib,
  includeTests ? false,
}:

lib.fileset.toSource {
  root = ../.;
  fileset = lib.fileset.unions (
    [
      ../Cargo.toml
      ../Cargo.lock
      ../LICENSE
      ../THIRD_PARTY_NOTICES.md
      ../crates
      ../packaging/CRATE-LICENSES.txt
      ../packaging/linux
    ]
    ++ lib.optionals includeTests [
      ../packaging/dependencies.json
      ../scripts/generate-update-manifest.py
      ../scripts/verify-dolby-vision-fel.py
      # tests/contracts names these C++ files as evidence that a requirement is
      # implemented, and fails without them.
      ../src
      ../tests/ServerDiscoveryTest.cpp
      ../tests/SiloAuthenticationTest.cpp
      ../tests/MpvFelVerificationTest.py
      ../tests/contracts
      ../tests/fixtures
      ../tests/scripts
    ]
  );
}
