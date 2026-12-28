{
  description = "Bloom - reproducible development, build, test, and release tooling";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
  };

  outputs =
    { self, nixpkgs }:
    let
      supportedSystems = [ "x86_64-linux" ];
      forAllSystems = nixpkgs.lib.genAttrs supportedSystems;
      # Pinned post-PR-#17932 mpv/libmpv stack (see nix/mpv-stack.nix). Every
      # Bloom derivation receives this mpv so the linked libmpv and the mpv on
      # the runtime PATH are always the same store path.
      mpvStackFor = pkgs: pkgs.callPackage ./nix/mpv-stack.nix { };
    in
    {
      packages = forAllSystems (
        system:
        let
          pkgs = import nixpkgs { inherit system; };
          mpvStack = mpvStackFor pkgs;
          bloom = pkgs.callPackage ./nix/package.nix { inherit (mpvStack) mpv; };
        in
        {
          inherit bloom;
          inherit (mpvStack) mpv;
          Bloom = bloom;
          default = bloom;
          # The Qt program this one replaces, with its tests and QML lint. Not
          # part of `checks`; goes away with the C++ source.
          bloom-qt = pkgs.callPackage ./nix/qt-package.nix { inherit (mpvStack) mpv; };
          bloom-qt-tests = pkgs.callPackage ./nix/qt-tests.nix { inherit (mpvStack) mpv; };
          bloom-qt-qml-lint = pkgs.callPackage ./nix/qml-lint.nix { inherit (mpvStack) mpv; };
        }
      );

      apps = forAllSystems (
        system:
        let
          pkgs = import nixpkgs { inherit system; };
          bloom = self.packages.${system}.bloom;
          mkApp = name: text: {
            type = "app";
            program = "${
              pkgs.writeShellApplication {
                inherit name;
                runtimeInputs = with pkgs; [
                  appstream
                  bash
                  bubblewrap
                  cargo
                  coreutils
                  curl
                  docker-client
                  findutils
                  flatpak
                  flatpak-builder
                  git
                  jq
                  librsvg
                  nix
                  podman
                  python3
                  skopeo
                ];
                runtimeEnv.GDK_PIXBUF_MODULE_FILE = "${pkgs.librsvg}/lib/gdk-pixbuf-2.0/2.10.0/loaders.cache";
                inherit text;
              }
            }/bin/${name}";
          };
        in
        {
          default = {
            type = "app";
            program = "${bloom}/bin/bloom";
          };
          bloom = self.apps.${system}.default;
          package-linux = mkApp "package-linux" ''
            exec ${./scripts/package-linux-portable.sh} "$@"
          '';
          package-flatpak = mkApp "package-flatpak" ''
            exec ${./scripts/package-flatpak.sh} "$@"
          '';
          verify-artifacts = mkApp "verify-artifacts" ''
            exec ${./scripts/verify-release-artifacts.sh} "$@"
          '';
        }
      );

      checks = forAllSystems (
        system:
        let
          pkgs = import nixpkgs { inherit system; };
          bloom = self.packages.${system}.bloom;
          inherit (self.packages.${system}) mpv;
          # The Portable Linux and Flatpak packaging builds mpv without
          # scripting. That removes the `load-scripts` and `ytdl` options, which
          # the seek preview helper used to treat as fatal.
          mpvNoScripting = mpv.overrideAttrs (old: {
            mesonFlags = old.mesonFlags ++ [
              "-Dlua=disabled"
              "-Djavascript=disabled"
            ];
          });
        in
        {
          inherit bloom;
          tests = pkgs.callPackage ./nix/tests.nix { inherit mpv; };
          clippy = pkgs.callPackage ./nix/tests.nix {
            inherit mpv;
            lint = true;
          };
          seek-preview-no-scripting =
            pkgs.runCommand "bloom-seek-preview-no-scripting" { nativeBuildInputs = [ pkgs.python3 ]; }
              ''
                export HOME="$TMPDIR/home"
                mkdir -p "$HOME"
                export LC_ALL=C
                # Fail loudly if this mpv still has scripting: the self-test
                # would then pass without exercising the fallback.
                python3 - <<'PY'
                import ctypes
                import locale
                import sys

                locale.setlocale(locale.LC_NUMERIC, "C")
                libmpv = ctypes.CDLL("${mpvNoScripting}/lib/libmpv.so")
                libmpv.mpv_create.restype = ctypes.c_void_p
                libmpv.mpv_set_option_string.argtypes = [
                    ctypes.c_void_p,
                    ctypes.c_char_p,
                    ctypes.c_char_p,
                ]
                libmpv.mpv_terminate_destroy.argtypes = [ctypes.c_void_p]
                handle = libmpv.mpv_create()
                if not handle:
                    sys.exit("mpv_create failed")
                try:
                    status = libmpv.mpv_set_option_string(handle, b"ytdl", b"no")
                    if status != -5:
                        sys.exit(f"ytdl: expected MPV_ERROR_OPTION_NOT_FOUND, got {status}")
                finally:
                    libmpv.mpv_terminate_destroy(handle)
                PY
                BLOOM_LIBMPV="${mpvNoScripting}/lib/libmpv.so.2" \
                  ${bloom}/bin/bloom --seek-preview-helper --self-test
                touch "$out"
              '';
          mpv-fel-capability =
            pkgs.runCommand "bloom-mpv-fel-capability"
              {
                nativeBuildInputs = [ pkgs.python3 ];
              }
              ''
                export HOME="$TMPDIR/home"
                mkdir -p "$HOME"
                # Probe the exact mpv that Bloom puts on PATH, plus the libmpv it loads.
                bloom_wrapper="${bloom}/bin/bloom"
                grep -aqF "${mpv}/bin" "$bloom_wrapper" || {
                  echo "Bloom wrapper does not put the pinned mpv on PATH" >&2
                  exit 1
                }
                test "$(readlink -f ${bloom}/lib/bloom/libmpv.so.2)" = "$(readlink -f ${mpv}/lib/libmpv.so.2)" || {
                  echo "Bloom does not load the pinned libmpv" >&2
                  exit 1
                }
                python3 -I ${./scripts/check-mpv-fel-capability.py} \
                  --dependencies ${./packaging/dependencies.json} \
                  --mpv ${mpv}/bin/mpv \
                  --library ${mpv}/lib/libmpv.so \
                  --library ${pkgs.lib.getLib mpv.ffmpeg}/lib/libavcodec.so \
                  --library ${pkgs.lib.getLib mpv.libplacebo}/lib/libplacebo.so \
                  --require-fel \
                  --require-pin
                touch "$out"
              '';
          dependency-pins =
            pkgs.runCommand "bloom-dependency-pins-check"
              {
                nativeBuildInputs = [ pkgs.python3 ];
              }
              ''
                python3 -I ${./scripts/check-mpv-fel-capability.py} \
                  --dependencies ${./packaging/dependencies.json} \
                  --flatpak-manifest ${./packaging/flatpak/com.github.crowquillx.Bloom.yml} \
                  --portable-script ${./packaging/portable/build.sh} \
                  --check-pins
                touch "$out"
              '';
          release-smoke = pkgs.callPackage ./nix/release-smoke.nix { inherit bloom; };
          automation-lint =
            pkgs.runCommand "bloom-automation-lint"
              {
                nativeBuildInputs = with pkgs; [
                  actionlint
                  shellcheck
                ];
              }
              ''
                # Globs, so new scripts and workflows are linted without
                # editing this list.
                shellcheck ${./scripts}/*.sh ${./packaging/portable}/*.sh ${./packaging/linux}/*.sh
                actionlint ${./.github/workflows}/*.yml
                touch "$out"
              '';
          metadata =
            pkgs.runCommand "bloom-metadata-check"
              {
                nativeBuildInputs = with pkgs; [
                  appstream
                  desktop-file-utils
                ];
              }
              ''
                desktop-file-validate ${./packaging/linux/com.github.crowquillx.Bloom.desktop}
                appstreamcli validate --no-net ${./packaging/linux/com.github.crowquillx.Bloom.metainfo.xml}
                touch "$out"
              '';
          release-manifest =
            pkgs.runCommand "bloom-release-manifest-check"
              {
                nativeBuildInputs = [ pkgs.jq ];
              }
              ''
                jq -e '
                  .schema == 1 and
                  (.rust.version | type == "string") and
                  (.rust.linux_sha256 | length == 64) and
                  (.qt.version | type == "string") and
                  (.mpv.version | type == "string") and
                  (.mpv.source_revision | length == 40) and
                  (.mpv.windows_sdk_sha256 | length == 64) and
                  (.zimg.sha256 | length == 64) and
                  (.dolby_vision_fel.mpv_merge_commit | length == 40) and
                  (.portable.image | startswith("docker://")) and
                  (.flatpak.sdk_commit | length == 64) and
                  (.flatpak.platform_commit | length == 64) and
                  (.gtest.version | type == "string") and
                  (.gtest.commit | length == 40)
                ' ${./packaging/dependencies.json} >/dev/null
                touch "$out"
              '';
        }
      );

      devShells = forAllSystems (
        system:
        let
          pkgs = import nixpkgs { inherit system; };
          bloom = self.packages.${system}.bloom;
          inherit (self.packages.${system}) mpv;
          pins = pkgs.lib.importJSON ./packaging/dependencies.json;
          packages = with pkgs; [
            appstream
            cachix
            cargo
            clang
            clippy
            desktop-file-utils
            flatpak
            flatpak-builder
            gdb
            git
            jq
            mold
            mpv
            nixfmt
            podman
            python3
            rust-analyzer
            rustc
            rustfmt
            skopeo
          ];
          env = {
            BLOOM_PINNED_MPV_DESCRIBE = pins.mpv.describe;
            # Bloom opens these with dlopen. As a RUNPATH they reach only the
            # program itself, not the mpv or other tools it starts. Added to the
            # flags in .cargo/config.toml.
            CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS = "-C link-arg=-Wl,-rpath,${
              pkgs.lib.makeLibraryPath (bloom.runtimeLibraries ++ [ mpv ])
            }";
            RUST_SRC_PATH = "${pkgs.rustPlatform.rustLibSrc}";
          };
          shellHook = ''
            echo "Bloom development shell"
            echo "  build:    nix build"
            echo "  run:      nix run"
            echo "  validate: nix flake check"
            echo "  package:  nix run .#package-linux -- --output dist"
          '';
        in
        {
          default = pkgs.mkShell {
            name = "bloom";
            inherit packages env shellHook;
          };
          # For the Qt program until the C++ source is removed: CMake and Ninja
          # with the environment nix/qt-package.nix builds in.
          qt = pkgs.mkShell {
            name = "bloom-qt";
            inputsFrom = [ self.packages.${system}.bloom-qt ];
            packages = [
              pkgs.ccache
              pkgs.clang-tools
              pkgs.gdb
            ];
            BLOOM_QT_SHELL = "1"; # scripts/run-clang-tidy.sh
          };
        }
      );

      formatter = forAllSystems (system: nixpkgs.legacyPackages.${system}.nixfmt-tree);
    };
}
