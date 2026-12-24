{
  description = "A Rust project with coffee";

  inputs = {
    nixpkgs.url = "github:nixos/nixpkgs/nixos-unstable";
    coffee = {
      url = "github:kiyors/coffee";
      inputs.nixpkgs.follows = "nixpkgs";
    };
    # Must match `channel` in rust-toolchain.
    rust-manifest = {
      url = "https://static.rust-lang.org/dist/channel-rust-1.100.toml";
      flake = false;
    };
  };

  outputs =
    { coffee, rust-manifest, ... }:
    {
      # Rust: rust-toolchain(.toml) -> rustc, huacnlee/cargo, rust-analyzer, RUST_SRC_PATH.
      devShells = coffee.lib.forAllSystems (system: {
        default = coffee.lib.${system}.toolchain {
          dir = ./.;
          rust.manifest = rust-manifest;
        };
      });
    };
}
