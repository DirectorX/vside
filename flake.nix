{
  description = "vside — VapourSynth editor for Linux";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

  outputs =
    { nixpkgs, ... }:
    let
      systems = [
        "x86_64-linux"
        "aarch64-linux"
      ];
      forAllSystems = nixpkgs.lib.genAttrs systems;
      perSystem =
        system:
        let
          pkgs = import nixpkgs { inherit system; };
          inherit (pkgs) lib;
          libraries = with pkgs; [
            alsa-lib
            fontconfig
            freetype
            libxkbcommon
            libxcb
            libX11
            libXcursor
            libXi
            libXinerama
            libXrandr
            openssl
            wayland
            vulkan-loader
            libGL
            stdenv.cc.cc.lib
          ];
          libraryPath = lib.makeLibraryPath libraries;
          unwrapped = pkgs.rustPlatform.buildRustPackage {
            pname = "vside-unwrapped";
            version = (lib.importTOML ./Cargo.toml).package.version;
            # Runtime/Nix/documentation edits must not invalidate the Rust build.
            src = lib.fileset.toSource {
              root = ./.;
              fileset = lib.fileset.unions [
                ./Cargo.toml
                ./Cargo.lock
                (lib.fileset.fileFilter (file: file.name != ".DS_Store") ./src)
                (lib.fileset.fileFilter (file: file.name != ".DS_Store") ./assets)
              ];
            };
            cargoHash = "sha256-aAfYIGuS8vIL1ZDBbj+M22xCeufAyCoX0kKWGVjULA4=";
            nativeBuildInputs = with pkgs; [
              pkg-config
              cmake
              copyDesktopItems
              rustPlatform.bindgenHook
            ];
            buildInputs = libraries;
            # GUI/GPU tests require a running desktop; run tests in nix develop.
            doCheck = false;
            cargoBuildFlags = [
              "--bin"
              "vside"
            ];
            desktopItems = [
              (pkgs.makeDesktopItem {
                name = "vside";
                desktopName = "vside";
                comment = "VapourSynth editor and video preview";
                exec = "vside %F";
                icon = "vside";
                terminal = false;
                categories = [
                  "AudioVideo"
                  "Development"
                ];
                mimeTypes = [ "text/x-python" ];
              })
            ];
            postInstall = ''
              install -Dm644 assets/icon.png $out/share/icons/hicolor/1024x1024/apps/vside.png
            '';
            meta = {
              description = "VapourSynth editor with native video preview";
              homepage = "https://github.com/DirectorX/vside";
              license = lib.licenses.mit;
              platforms = systems;
              mainProgram = "vside";
            };
          };
          vside = lib.makeOverridable (
            {
              vapoursynthPlugins ? [ ],
              pythonPackages ? (_: [ ]),
            }:
            let
              vapoursynth =
                if vapoursynthPlugins == [ ] then
                  pkgs.vapoursynth
                else
                  pkgs.vapoursynth.withPlugins vapoursynthPlugins;
              # Apply throughout the Python package set, including transitive
              # dependencies of script libraries, not just the top-level module.
              pythonInterpreter = pkgs.python3.override {
                packageOverrides = final: prev: {
                  vapoursynth = prev.vapoursynth.override { inherit vapoursynth; };
                };
              };
              python = pythonInterpreter.withPackages (ps: [ ps.vapoursynth ] ++ pythonPackages ps);
            in
            pkgs.runCommand "vside-${unwrapped.version}"
              {
                nativeBuildInputs = [ pkgs.makeWrapper ];
                inherit (unwrapped) meta version;
                passthru = { inherit unwrapped python vapoursynth; };
              }
              ''
                mkdir -p $out/bin
                ln -s ${unwrapped}/share $out/share
                makeWrapper ${unwrapped}/bin/vside $out/bin/vside \
                  --prefix PATH : ${
                    lib.makeBinPath [
                      python
                      pkgs.xdg-utils
                    ]
                  } \
                  --prefix LD_LIBRARY_PATH : ${libraryPath} \
                  --prefix PYTHONPATH : ${python}/${pkgs.python3.sitePackages} \
                  --set-default VSSCRIPT_PATH ${vapoursynth}/lib/libvapoursynth-script.so
              ''
          ) { };
          customized = vside.override {
            vapoursynthPlugins = with pkgs; [
              vapoursynth-bestsource
              vapoursynth-mvtools
            ];
            pythonPackages = ps: [ ps.numpy ];
          };
          runtimeCheck =
            package:
            pkgs.runCommand "${package.name}-runtime-check" { } ''
              export HOME=$TMPDIR
              ${package}/bin/vside --vside-test-runtime > $out
            '';
        in
        {
          packages = {
            inherit vside;
            default = vside;
            vside-unwrapped = unwrapped;
          };
          apps.default = {
            type = "app";
            program = "${vside}/bin/vside";
            meta.description = "VapourSynth editor and video preview";
          };
          checks = {
            runtime = runtimeCheck vside;
            customized-runtime = pkgs.runCommand "vside-customized-runtime-check" { } ''
              export HOME=$TMPDIR
              ${customized}/bin/vside --vside-test-runtime > $out
              ${customized.python}/bin/python - <<'PY'
              import numpy as np
              import vapoursynth as vs
              assert {"bs", "mv"} <= {p.namespace for p in vs.core.plugins()}
              clip = vs.core.std.BlankClip(width=int(np.int32(64)), height=64, format=vs.YUV420P8)
              assert vs.core.mv.Super(clip, pel=1).get_frame(0).width >= 64
              PY
            '';
          };
          devShells.default = pkgs.mkShell {
            inputsFrom = [ unwrapped ];
            packages = with pkgs; [
              cargo
              rustc
              rustfmt
              clippy
              rust-analyzer
              vside.python
              vside.vapoursynth
              xdg-utils
            ];
            LD_LIBRARY_PATH = libraryPath;
            PYTHONPATH = "${vside.python}/${pkgs.python3.sitePackages}";
            VSSCRIPT_PATH = "${vside.vapoursynth}/lib/libvapoursynth-script.so";
          };
          formatter = pkgs.nixfmt;
        };
    in
    {
      packages = forAllSystems (system: (perSystem system).packages);
      apps = forAllSystems (system: (perSystem system).apps);
      checks = forAllSystems (system: (perSystem system).checks);
      devShells = forAllSystems (system: (perSystem system).devShells);
      formatter = forAllSystems (system: (perSystem system).formatter);
    };
}
