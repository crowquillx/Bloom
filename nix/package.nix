{
  lib,
  stdenv,
  rustPlatform,
  makeBinaryWrapper,
  mpv,
  fontconfig,
  libx11,
  libxcb,
  libxcursor,
  libxi,
  libxkbcommon,
  vulkan-loader,
  wayland,
}:

let
  cargo = import ./cargo.nix { inherit lib; };
  # Bloom links only glibc and opens these with dlopen, so no linker or
  # autoPatchelf step can find them. Checked by the `runtime-libraries` check.
  runtimeLibraries = [
    fontconfig
    libx11
    libxcb
    libxcursor
    libxi
    libxkbcommon
    vulkan-loader
    wayland
  ];
in
rustPlatform.buildRustPackage {
  pname = "bloom";
  inherit (cargo)
    version
    cargoLock
    postPatch
    env
    ;
  src = import ./source.nix { inherit lib; };

  strictDeps = true;
  nativeBuildInputs = [ makeBinaryWrapper ];

  cargoBuildFlags = [
    "--package"
    "bloom"
  ];
  # nix/tests.nix runs the tests of the whole workspace.
  doCheck = false;

  installPhase = ''
    runHook preInstall
    bash packaging/linux/install.sh \
      "target/${stdenv.hostPlatform.rust.cargoShortTarget}/release/bloom" "$out"
    mkdir -p "$out/lib/bloom"
    # The embedded backend and the seek preview helper look here first.
    ln -s "${lib.getLib mpv}/lib/libmpv.so.2" "$out/lib/bloom/libmpv.so.2"
    runHook postInstall
  '';

  # The RUNPATH reaches only Bloom's own dlopen calls. LD_LIBRARY_PATH would
  # also reach mpv and every other program Bloom starts.
  postFixup = ''
    patchelf --add-rpath "${lib.makeLibraryPath runtimeLibraries}" "$out/bin/bloom"
    wrapProgram "$out/bin/bloom" --prefix PATH : "${lib.makeBinPath [ mpv ]}"
    substituteInPlace "$out/share/applications/com.github.crowquillx.Bloom.desktop" \
      --replace-fail "Exec=bloom" "Exec=$out/bin/bloom"
  '';

  passthru = { inherit runtimeLibraries; };

  meta = {
    description = "Media client for Jellyfin and Silo servers, built with Rust and mpv";
    homepage = "https://github.com/crowquillx/Bloom";
    license = lib.licenses.mit;
    mainProgram = "bloom";
    platforms = [ "x86_64-linux" ];
  };
}
