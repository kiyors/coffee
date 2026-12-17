# The public toolchain API: a Laravel CLI release from the window pinned in
# data/laravel/laravel.json.
#
# Upstream ships a single active CLI line (`laravel/cli-releases`), so the
# window is recent releases of that line rather than several majors; the
# resolution rules live in lib/common/releases.nix.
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
    name = "laravel";
    data = lib.importJSON ../../data/laravel/laravel.json;
    pkgFor = pkgs.callPackage ./laravel.nix { };
    exampleLine = "0.5";
  };
}
