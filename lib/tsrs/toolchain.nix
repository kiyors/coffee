# The public toolchain API: a tsrs release from the window pinned in
# data/tsrs/tsrs.json.
#
# tsrs has no release lines to choose between: every version is a prerelease
# against one TypeScript release. The window still keeps the recent ones, so a
# project that named a release keeps building after `crucible update` pins a
# newer one; the resolution rules live in lib/common/releases.nix.
{
  lib,
  pkgs,
}:
let
  tsrsFor = pkgs.callPackage ./tsrs.nix { };
  assertNative = import ../common/cross.nix { inherit lib pkgs; };
  releases = import ../common/releases.nix { inherit lib; };
  pinned = lib.importJSON ../../data/tsrs/tsrs.json;

  next = ''
    Pass one of those, or a line such as "7.1". The pin keeps a window of recent
    releases; to stay on one that has left it, keep the crucible revision your
    flake.lock already has (`nix flake update nixpkgs` moves nixpkgs without
    moving crucible).
  '';
in
{
  toolchain =
    {
      version ? "latest",
    }:
    assert (assertNative "tsrs" "");
    tsrsFor (
      releases.resolve {
        name = "tsrs";
        spec = version;
        data = pinned;
        inherit next;
      }
    );
}
