# Runs Cargo over the whole workspace, either the tests or clippy. Neither
# installs anything; the package itself comes from nix/package.nix.
{
  lib,
  rustPlatform,
  clippy,
  mold,
  mpv,
  openssl,
  python3,
  tzdata,
  lint ? false,
}:

let
  cargo = import ./cargo.nix { inherit lib; };
in
rustPlatform.buildRustPackage {
  pname = if lint then "bloom-clippy" else "bloom-tests";
  inherit (cargo) version cargoLock postPatch;
  src = import ./source.nix {
    inherit lib;
    includeTests = true;
  };

  nativeBuildInputs = [
    mold
  ]
  ++ lib.optional lint clippy
  ++ lib.optionals (!lint) [
    openssl
    python3
  ];

  env =
    cargo.env
    // {
      # Many test programs, each linked separately.
      RUSTFLAGS = "-C link-arg=-fuse-ld=mold";
    }
    // lib.optionalAttrs (!lint) {
      # The mpv tests skip themselves without a real one.
      BLOOM_TEST_MPV = "${lib.getExe mpv}";
      BLOOM_LIBMPV = "${lib.getLib mpv}/lib/libmpv.so.2";
      # Time zone data for tests of local days across clock changes.
      TZDIR = "${tzdata}/share/zoneinfo";
    };

  dontBuild = true;
  doCheck = true;
  checkPhase = ''
    runHook preCheck
    export HOME="$TMPDIR/home"
    mkdir -p "$HOME"
  ''
  + (
    if lint then
      ''
        # The allowed lints judge the shape of an interface, not a mistake.
        cargo clippy --workspace --all-targets --frozen --keep-going --jobs "$NIX_BUILD_CORES" -- --deny warnings \
          --allow clippy::result_large_err --allow clippy::too_many_arguments --allow clippy::type_complexity
      ''
    else
      ''
        python3 tests/contracts/provider_contracts_test.py
        python3 -I tests/MpvFelVerificationTest.py
        cargo test --workspace --frozen --no-fail-fast --jobs "$NIX_BUILD_CORES"
        # Bloom must accept what the release workflow signs.
        python3 tests/scripts/update_manifest_test.py "$PWD/target/debug/examples/verify_envelope"
      ''
  )
  + ''
    runHook postCheck
  '';
  installPhase = ''
    touch "$out"
  '';
}
