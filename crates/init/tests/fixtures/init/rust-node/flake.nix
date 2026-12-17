{
  description = "A Rust and Node.js project with crucible";

  inputs = {
    nixpkgs.url = "github:nixos/nixpkgs/nixos-unstable";
    crucible = {
      url = "github:kiyors/crucible";
      inputs.nixpkgs.follows = "nixpkgs";
    };
  };

  outputs =
    { crucible, ... }:
    {
      # Rust: rust-toolchain(.toml) -> rustc, huacnlee/cargo, rust-analyzer, RUST_SRC_PATH.
      # Node.js: package.json / .node-version / .nvmrc -> node, npm, vp, packageManager.
      devShells = crucible.lib.forAllSystems (system: {
        default = crucible.lib.${system}.toolchain {
          dir = ./.;
        };
      });
    };
}
