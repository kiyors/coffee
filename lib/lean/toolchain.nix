# The public toolchain API: a Lean 4 release from the window pinned in
# data/lean/lean.json.
#
# Upstream ships one archive per release and not every release necessarily
# builds every platform; "latest" and a line pick the newest pinned release
# with a build for this system. An exact release is taken as written and
# lean.nix names what it ships when it cannot build here.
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
    name = "Lean";
    data = lib.importJSON ../../data/lean/lean.json;
    pkgFor = pkgs.callPackage ./lean.nix { };
    exampleLine = "4.37";
    filterBySystem = true;
  };
}
