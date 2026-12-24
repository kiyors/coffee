# Everything coffee provides, for one nixpkgs instance. The flake, the
# overlay and non-flake users all go through here.
{ pkgs }:
let
  self = rec {
    rust = import ./lib/rust { inherit pkgs; };
    node = import ./lib/node { inherit pkgs; };
    deno = import ./lib/deno { inherit pkgs; };
    elm = import ./lib/elm { inherit pkgs; };
    python = import ./lib/python { inherit pkgs; };
    go = import ./lib/go { inherit pkgs; };
    zig = import ./lib/zig { inherit pkgs; };
    tsrs = import ./lib/tsrs { inherit pkgs; };
    laravel = import ./lib/laravel { inherit pkgs; };
    llvm = import ./lib/llvm { inherit pkgs; };
    lean = import ./lib/lean { inherit pkgs; };
    java = import ./lib/java { inherit pkgs; };
    kotlin = import ./lib/kotlin { inherit pkgs; };
    android = import ./lib/android { inherit pkgs; };
    blaze = import ./lib/blaze { inherit pkgs; };
    toolchain = import ./lib/common/toolchain.nix {
      inherit pkgs;
      coffee = self;
    };

    # `coffee init | add | doctor`, what users install and `nix run` starts.
    # It leaves out `update` and `pin` and the TLS stack they need.
    cli = cli-full.override { net = false; };
    # The maintainer build: the above plus `update` and `pin`, for CI.
    cli-full = pkgs.callPackage ./crates/coffee/package.nix { inherit (rust.stable) rustPlatform; };
  };
in
self
