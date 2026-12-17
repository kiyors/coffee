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
  blazeFor = pkgs.callPackage ./blaze.nix { };
  assertNative = import ../common/cross.nix { inherit lib pkgs; };
  releases = import ../common/releases.nix { inherit lib; };

  # The Nix systems blaze publishes a release binary for, in
  # lib/common/systems.nix order. Not all systems crucible supports.
  systems = import ./systems.nix;

  pinned = lib.importJSON ../../data/blaze/blaze.json;

  next = ''
    Pass one of those, or a line such as "0.20261127". The pin keeps a window of
    recent releases; to stay on one that has left it, keep the crucible revision
    your flake.lock already has (`nix flake update nixpkgs` moves nixpkgs without
    moving crucible).
  '';
in
{
  inherit systems;

  toolchain =
    {
      version ? "latest",
    }:
    assert (assertNative "blaze" "");
    blazeFor (
      releases.resolve {
        name = "blaze";
        spec = version;
        data = pinned;
        inherit next;
      }
    );
}
