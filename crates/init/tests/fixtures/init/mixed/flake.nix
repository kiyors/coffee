{
  description = "A Rust, Node.js, Deno, Python, Go, Zig and Elm project with crucible";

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
      # Deno: deno.json(c) -> newest pinned Deno release.
      # Python: pyproject.toml / .python-version -> CPython and uv.
      # Go: go.mod -> go.dev release with GOTOOLCHAIN=local.
      # Zig: build.zig.zon -> pinned ziglang.org release.
      # Elm: elm.json -> compiler from signed @elm_binaries npm packages.
      devShells = crucible.lib.forAllSystems (system: {
        default = crucible.lib.${system}.toolchain {
          dir = ./.;
        };
      });
    };
}
