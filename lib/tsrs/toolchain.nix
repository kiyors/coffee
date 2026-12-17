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
  releases = import ../common/releases.nix { inherit lib; };
in
{
  toolchain = releases.windowToolchain {
    inherit pkgs;
    name = "tsrs";
    data = lib.importJSON ../../data/tsrs/tsrs.json;
    pkgFor = pkgs.callPackage ./tsrs.nix { };
    exampleLine = "7.1";
  };
}
