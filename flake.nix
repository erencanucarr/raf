{
  description = "Raf, a fast desktop-integrated Linux file manager";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-26.11";

  outputs =
    { self, nixpkgs }:
    let
      system = "x86_64-linux";
      pkgs = nixpkgs.legacyPackages.${system};
      manifest = (pkgs.lib.importTOML ./Cargo.toml).package;
      tools = [
        pkgs.libarchive
        pkgs._7zz
        pkgs.imagemagick
        pkgs.poppler-utils
        pkgs.curl
      ];
    in
    {
      packages.${system} = {
        raf = pkgs.rustPlatform.buildRustPackage {
          pname = manifest.name;
          version = manifest.version;
          src = pkgs.lib.cleanSourceWith {
            src = pkgs.lib.cleanSource ./.;
            filter = path: _: baseNameOf path != "baseline";
          };
          cargoLock.lockFile = ./Cargo.lock;

          nativeBuildInputs = [
            pkgs.pkg-config
            pkgs.wrapGAppsHook4
          ];
          buildInputs = [
            pkgs.gtk4
            pkgs.wayland
            pkgs.gst_all_1.gst-plugins-base
            pkgs.gst_all_1.gst-plugins-good
          ];
          # GTK brings gtk4-broadwayd, the off-screen display the window tests run on; they fail
          # rather than skip without it, so a check cannot pass with them unseen.
          nativeCheckInputs = tools ++ [ pkgs.gtk4 ];
          preCheck = ''
            export RAF_REQUIRE_DISPLAY=1
          '';

          preFixup = ''
            gappsWrapperArgs+=(--suffix PATH : ${pkgs.lib.makeBinPath tools})
          '';

          postInstall = ''
            export GDK_PIXBUF_MODULE_FILE="${
              pkgs.gnome._gdkPixbufCacheBuilder_DO_NOT_USE {
                extraLoaders = [
                  pkgs.librsvg
                  pkgs.webp-pixbuf-loader
                ];
              }
            }"
            install -Dm644 data/dev.erencan.Raf.desktop $out/share/applications/dev.erencan.Raf.desktop
            install -Dm644 data/dev.erencan.Raf.service.in $out/share/dbus-1/services/dev.erencan.Raf.service
            install -Dm644 data/org.freedesktop.FileManager1.service.in $out/share/dbus-1/services/org.freedesktop.FileManager1.service
            install -Dm644 data/org.freedesktop.impl.portal.desktop.raf.service.in $out/share/dbus-1/services/org.freedesktop.impl.portal.desktop.raf.service
            install -Dm644 data/raf.portal $out/share/xdg-desktop-portal/portals/raf.portal
            install -Dm644 data/raf.service.in $out/lib/systemd/user/raf.service
            install -Dm644 data/dev.erencan.Raf.svg $out/share/icons/hicolor/scalable/apps/dev.erencan.Raf.svg
            substituteInPlace \
              $out/share/dbus-1/services/dev.erencan.Raf.service \
              $out/share/dbus-1/services/org.freedesktop.FileManager1.service \
              $out/share/dbus-1/services/org.freedesktop.impl.portal.desktop.raf.service \
              $out/lib/systemd/user/raf.service \
              --replace-fail @bindir@ $out/bin
          '';

          meta = {
            description = "Fast desktop-integrated Linux file manager";
            homepage = "https://github.com/erencanucarr/raf";
            license = pkgs.lib.licenses.gpl3Plus;
            mainProgram = "raf";
            platforms = [ system ];
          };
        };
        default = self.packages.${system}.raf;
        perf-counts = self.packages.${system}.raf.overrideAttrs (old: {
          pname = "raf-perf-counts";
          nativeBuildInputs = old.nativeBuildInputs ++ [
            pkgs.valgrind
            pkgs.jq
          ];
          buildPhase = ''
            runHook preBuild
            cargo test --release --offline --no-run --message-format=json > build.json
            tests=$(jq -r 'select(.profile.test == true and .target.name == "raf") | .executable' build.json | tail -1)
            for workload in sort merge model config; do
              valgrind --tool=callgrind --toggle-collect="raf::perf::workload_$workload" \
                --callgrind-out-file="$workload.callgrind" \
                "$tests" --exact "perf::tests::$workload" --ignored --test-threads=1 > /dev/null 2> "$workload.log"
              echo "$workload $(awk '/^summary:/ { print $2 }' "$workload.callgrind")" >> counts
            done
            runHook postBuild
          '';
          doCheck = false;
          installPhase = "cp counts $out";
          postInstall = "";
          dontFixup = true;
        });
      };

      devShells.${system}.default = pkgs.mkShell {
        nativeBuildInputs = [
          pkgs.cargo
          pkgs.rustc
          pkgs.clippy
          pkgs.rustfmt
          pkgs.rust-analyzer
          pkgs.pkg-config
        ]
        ++ tools;
        buildInputs = [
          pkgs.gtk4
          pkgs.wayland
        ];
        RUST_SRC_PATH = "${pkgs.rustPlatform.rustLibSrc}";
      };

      checks.${system} = {
        build = self.packages.${system}.raf;
        clippy = self.packages.${system}.raf.overrideAttrs (old: {
          pname = "raf-clippy";
          nativeBuildInputs = old.nativeBuildInputs ++ [ pkgs.clippy ];
          buildPhase = ''
            runHook preBuild
            cargo clippy --all-targets --offline -- -D warnings
            runHook postBuild
          '';
          doCheck = false;
          installPhase = "touch $out";
          postInstall = "";
          dontFixup = true;
        });
        perf = pkgs.runCommand "raf-perf" { } ''
          bash ${./perf/compare.sh} ${./perf/baseline} ${self.packages.${system}.perf-counts}
          touch $out
        '';
        soak =
          pkgs.runCommand "raf-soak"
            {
              nativeBuildInputs = [
                self.packages.${system}.raf
                pkgs.sway
                pkgs.dbus
                pkgs.glib.bin
                pkgs.procps
              ];
              DBUS_SESSION_CONFIG = "${pkgs.dbus}/share/dbus-1/session.conf";
              FONTCONFIG_FILE = pkgs.makeFontsConf { fontDirectories = [ pkgs.dejavu_fonts ]; };
            }
            ''
              bash ${./perf/soak.sh}
              touch $out
            '';
        format =
          pkgs.runCommand "raf-format"
            {
              nativeBuildInputs = [
                pkgs.rustfmt
                pkgs.nixfmt
              ];
            }
            ''
              rustfmt --check --edition 2024 ${./src}/main.rs
              nixfmt --check ${./flake.nix} ${./nix}/*.nix
              touch $out
            '';
      };

      homeManagerModules.default = import ./nix/hm-module.nix self;

      formatter.${system} = pkgs.nixfmt;
    };
}
