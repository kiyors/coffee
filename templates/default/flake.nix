{
  description = "Rust project pinned from rust-toolchain.toml, with a buildRustPackage package (the default template)";

  inputs = {
    nixpkgs.url = "github:nixos/nixpkgs/nixos-unstable";
    coffee = {
      url = "github:kiyors/coffee";
      inputs.nixpkgs.follows = "nixpkgs";
    };
  };

  outputs =
    { coffee, ... }:
    let
      # rust-toolchain.toml is the one place the Rust version lives, for rustup
      # and CI as much as for Nix. `blaze = true` adds the young, experimental
      # blaze cargo-alternative on arm64 systems (skipped on x86_64-linux, kept
      # out of `.rustPlatform`). To pin a numbered channel ("1.99"), add its
      # manifest as an input and pass it here; `coffee pin rust 1.99` prints both.
      rustFor =
        system:
        coffee.lib.${system}.rust.fromToolchainFile {
          file = ./rust-toolchain.toml;
          blaze = true;
        };
    in
    {
      devShells = coffee.lib.forAllSystems (system: {
        default = coffee.lib.${system}.toolchain {
          rust = rustFor system;
        };
      });

      # Package builds use the stock cargo with the same rustc: the fork keeps
      # its build directory outside the Nix sandbox.
      packages = coffee.lib.forAllSystems (system: {
        default = (rustFor system).rustPlatform.buildRustPackage {
          pname = "hello";
          version = "0.1.0";
          src = ./.;
          cargoLock.lockFile = ./Cargo.lock;
        };
      });
    };
}
