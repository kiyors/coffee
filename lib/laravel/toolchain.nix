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
  laravelFor = pkgs.callPackage ./laravel.nix { };
  assertNative = import ../common/cross.nix { inherit lib pkgs; };
  releases = import ../common/releases.nix { inherit lib; };
  pinned = lib.importJSON ../../data/laravel/laravel.json;

  next = ''
    Pass one of those, or a line such as "0.5". The pin keeps a window of recent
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
    assert (assertNative "laravel" "");
    laravelFor (
      releases.resolve {
        name = "laravel";
        spec = version;
        data = pinned;
        inherit next;
      }
    );
}
