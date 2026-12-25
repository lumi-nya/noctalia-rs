{
  description = "Rust development environment";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixpkgs-unstable";
    crane.url = "github:ipetkov/crane";
    flake-utils.url = "github:numtide/flake-utils";

    rust-overlay = {
      url = "github:oxalica/rust-overlay";
      inputs.nixpkgs.follows = "nixpkgs";
    };
  };

  outputs = {
    self,
    nixpkgs,
    crane,
    flake-utils,
    rust-overlay,
    ...
  }:
    flake-utils.lib.eachDefaultSystem (
      system: let
        pkgs = import nixpkgs {
          inherit system;
          overlays = [(import rust-overlay)];
        };

        rustToolchain = pkgs.rust-bin.stable.latest.minimal.override {
          extensions = [
            "rust-src"
            "rustfmt"
            "clippy"
            "rust-analyzer"
          ];
        };

        craneLib =
          (crane.mkLib pkgs).overrideToolchain rustToolchain;

        src = pkgs.lib.cleanSourceWith {
          src = ./.;
          filter = path: _: let
            name = builtins.baseNameOf path;
          in
            name
            != "target"
            && name != ".git"
            && name != "result"
            && name != ".direnv";
        };

        commonArgs = {
          inherit src;
          strictDeps = true;
          pname = binName;
        };

        cargoArtifacts = craneLib.buildDepsOnly commonArgs;

        package = craneLib.buildPackage (
          commonArgs
          // {
            inherit cargoArtifacts;

            postInstall = ''
              install -Dm755 "$out/bin/${binName}" "$out/${helperName}"
              rm -f "$out/bin/${binName}"
              "$out/${helperName}" emit "$out" "${helperName}"
            '';
          }
        );

        binCargoPath = ./example/Cargo.toml;
        cargoToml = builtins.fromTOML (builtins.readFile binCargoPath);
        binName = cargoToml.package.name;
        helperName = "example-helper";
      in {
        formatter = pkgs.alejandra;
        mkPlugin = args:
          import ./nix/mkPlugin.nix ({inherit pkgs;} // args);
        packages.default = package;

        apps.default = {
          type = "app";
          program = "${package}/${helperName}";
        };

        checks = {
          build = package;

          clippy = craneLib.cargoClippy (
            commonArgs
            // {
              inherit cargoArtifacts;
              cargoClippyExtraArgs = "--workspace --all-features --all-targets -- -D warnings";
            }
          );

          nextest = craneLib.cargoNextest (
            commonArgs
            // {
              inherit cargoArtifacts;
              partitions = 1;
              partitionType = "count";
            }
          );

          tarpaulin = craneLib.mkCargoDerivation (
            commonArgs
            // {
              inherit src cargoArtifacts;
              pname = "${binName}-tarpaulin";
              buildPhaseCargoCommand = "cargo tarpaulin --fail-under 70";
              installPhase = "mkdir -p $out";
              nativeBuildInputs = [pkgs.cargo-tarpaulin];
            }
          );

          fmt = craneLib.cargoFmt {
            inherit src;
          };
        };

        devShells.default = craneLib.devShell {
          checks = self.checks.${system};
          inputsFrom = [package];

          packages = with pkgs; [
            rustToolchain
            pkg-config
            cargo-nextest
            cargo-watch
            cargo-tarpaulin
            bacon
          ];

          RUST_BACKTRACE = "1";
        };
      }
    );
}
