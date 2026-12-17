{
  description = "A Rust project with crucible";

  inputs = {
    nixpkgs.url = "github:nixos/nixpkgs/nixos-unstable";
    crucible = {
      url = "github:kiyors/crucible";
      inputs.nixpkgs.follows = "nixpkgs";
    };
    # Must match `channel` in rust-toolchain.
    rust-manifest = {
      url = "https://static.rust-lang.org/dist/channel-rust-1.100.toml";
      flake = false;
    };
  };

  outputs =
    { crucible, rust-manifest, ... }:
    {
      # Rust: rust-toolchain(.toml) -> rustc, huacnlee/cargo, rust-analyzer, RUST_SRC_PATH.
      devShells = crucible.lib.forAllSystems (system: {
        default = crucible.lib.${system}.toolchain {
          dir = ./.;
          rust.manifest = rust-manifest;
        };
      });
    };
}
