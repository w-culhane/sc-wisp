{
  description = "Steam-free Linux input mapper daemon for the 2026 Steam Controller (Triton)";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-26.11";
    crane.url = "github:ipetkov/crane";
  };

  outputs =
    { self, nixpkgs, crane, ... }:
    let
      system = "x86_64-linux";
      pkgs = nixpkgs.legacyPackages.${system};
      craneLib = crane.mkLib pkgs;

      src = craneLib.cleanCargoSource ./.;
      commonArgs = {
        pname = "sc-wisp";
        version = (builtins.fromTOML (builtins.readFile ./Cargo.toml)).package.version;
        inherit src;
        strictDeps = true;
      };
      cargoArtifacts = craneLib.buildDepsOnly commonArgs;
      sc-wisp = craneLib.buildPackage (
        commonArgs
        // {
          inherit cargoArtifacts;
          doCheck = false;
          meta = {
            description = "Steam-free Linux input mapper daemon for the 2026 Steam Controller (Triton)";
            mainProgram = "sc-wisp";
            platforms = pkgs.lib.platforms.linux;
          };
        }
      );
    in
    {
      packages.${system} = {
        inherit sc-wisp;
        default = sc-wisp;
      };

      overlays.default = final: _prev: {
        sc-wisp = self.packages.${final.stdenv.hostPlatform.system}.sc-wisp;
      };

      # Host-level NixOS module: udev rules for Valve Triton USB/BLE/Puck + uinput.
      nixosModules.default =
        { config, lib, pkgs, ... }:
        let
          cfg = config.hardware.sc-wisp;
        in
        {
          options.hardware.sc-wisp = {
            enable = lib.mkEnableOption "udev rules and uinput permissions for sc-wisp (2026 Steam Controller)";
          };

          config = lib.mkIf cfg.enable {
            boot.kernelModules = [ "uinput" ];
            services.udev.extraRules = ''
              # Valve 2026 Steam Controller (Triton) wired (1302), BLE (1303), Proteus Puck (1304), Nereid (1305)
              KERNEL=="hidraw*", ATTRS{idVendor}=="28de", ATTRS{idProduct}=="1302", MODE="0660", TAG+="uaccess"
              KERNEL=="hidraw*", KERNELS=="*28DE:1303*", MODE="0660", TAG+="uaccess"
              KERNEL=="hidraw*", ATTRS{idVendor}=="28de", ATTRS{idProduct}=="1304", MODE="0660", TAG+="uaccess"
              KERNEL=="hidraw*", ATTRS{idVendor}=="28de", ATTRS{idProduct}=="1305", MODE="0660", TAG+="uaccess"
              # Virtual gamepad / mouse / keyboard creation
              KERNEL=="uinput", SUBSYSTEM=="misc", MODE="0660", GROUP="input", TAG+="uaccess", OPTIONS+="static_node=uinput"
            '';
          };
        };

      # User-level Home Manager module: systemd user service + optional custom YAML profiles.
      homeManagerModules.default =
        { config, lib, pkgs, ... }:
        let
          cfg = config.services.sc-wisp;
        in
        {
          options.services.sc-wisp = {
            enable = lib.mkEnableOption "sc-wisp Steam Controller input mapper user service";
            package = lib.mkOption {
              type = lib.types.package;
              default = self.packages.${pkgs.stdenv.hostPlatform.system}.sc-wisp;
              description = "The sc-wisp package to run.";
            };
            defaultProfile = lib.mkOption {
              type = lib.types.str;
              default = "desktop";
              description = "Profile active when no game lease is held.";
            };
          };

          config = lib.mkIf cfg.enable {
            home.packages = [ cfg.package ];
            systemd.user.services.sc-wisp = {
              Unit = {
                Description = "sc-wisp Steam Controller input mapper daemon";
                After = [ "graphical-session.target" ];
                PartOf = [ "graphical-session.target" ];
              };
              Service = {
                ExecStart = "${lib.getExe cfg.package} daemon --default-profile ${lib.escapeShellArg cfg.defaultProfile}";
                Restart = "on-failure";
                RestartSec = 2;
              };
              Install = {
                WantedBy = [ "graphical-session.target" ];
              };
            };
          };
        };

      checks.${system} = {
        inherit sc-wisp;
        sc-wisp-tests = craneLib.cargoTest (commonArgs // { inherit cargoArtifacts; });
        sc-wisp-clippy = craneLib.cargoClippy (
          commonArgs
          // {
            inherit cargoArtifacts;
            cargoClippyExtraArgs = "--all-targets -- --deny warnings";
          }
        );
        sc-wisp-fmt = craneLib.cargoFmt { inherit src; };
      };

      devShells.${system}.default = pkgs.mkShell {
        inputsFrom = [ sc-wisp ];
        packages = with pkgs; [
          clippy
          rustfmt
          mold
        ];
        RUST_SRC_PATH = "${pkgs.rustPlatform.rustLibSrc}";
        CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS = "-C link-arg=-fuse-ld=mold";
      };
    };
}
