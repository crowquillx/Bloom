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
      ../tests/MpvFelVerificationTest.py
      ../tests/contracts
      ../tests/fixtures
      ../tests/scripts
    ]
  );
}
