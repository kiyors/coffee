# The public toolchain API: a blaze release from the window pinned in
# data/blaze/blaze.json.
#
# blaze is a cargo-compatible Rust build tool with its own compiler and
# linker (`blaze build|check|run|test|clean`; other cargo commands are not
# blaze's yet) and its own pinned Rust nightly, not the toolchain it runs
# inside. It is experimental; keep cargo or CI as the final word. Upstream
# publishes no x86_64-linux binary, so blaze is offered only where it ships:
# `systems`. `crucible update blaze` refreshes the window; no hash is needed.
{
  lib,
  pkgs,
}:
let
  releases = import ../common/releases.nix { inherit lib; };
  # The Nix systems blaze publishes a release binary for, in
  # lib/common/systems.nix order. Not all systems crucible supports.
  systems = import ./systems.nix;
in
{
  inherit systems;

  toolchain = releases.windowToolchain {
    inherit pkgs;
    name = "blaze";
    data = lib.importJSON ../../data/blaze/blaze.json;
    pkgFor = pkgs.callPackage ./blaze.nix { };
    exampleLine = "0.20261127";
  };
}
