{
  description = "A Rust and Node.js project with coffee";

  inputs = {
    nixpkgs.url = "github:nixos/nixpkgs/nixos-unstable";
    coffee = {
      url = "github:kiyors/coffee";
      inputs.nixpkgs.follows = "nixpkgs";
    };
  };

  outputs =
    { coffee, ... }:
    {
      # Rust: rust-toolchain(.toml) -> rustc, huacnlee/cargo, rust-analyzer, RUST_SRC_PATH.
      # Node.js: package.json / .node-version / .nvmrc -> node, npm, vp, packageManager.
      devShells = coffee.lib.forAllSystems (system: {
        default = coffee.lib.${system}.toolchain {
          dir = ./.;
        };
      });
    };
}
