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
  leanFor = pkgs.callPackage ./lean.nix { };
  assertNative = import ../common/cross.nix { inherit lib pkgs; };
  releases = import ../common/releases.nix { inherit lib; };
  pinned = lib.importJSON ../../data/lean/lean.json;
  system = pkgs.stdenv.hostPlatform.system;

  # A release that ships an archive for this system; the filter keeps
  # `toolchain { }` working if a release lacks a platform.
  available = release: release.platforms ? ${system};
  window = releases.releases "lean" pinned;
  knownSystems = lib.unique (lib.concatMap (release: builtins.attrNames release.platforms) window);

  next = ''
    Pass one of those, or a line such as "4.37". The pin keeps a window of
    recent releases; to stay on one that has left it, keep the crucible revision
    your flake.lock already has (`nix flake update nixpkgs` moves nixpkgs without
    moving crucible).
  '';

  resolve =
    { version }:
    if !(lib.any available window) then
      throw ''
        crucible: no pinned Lean release has a build for ${system}.
        The window is ${lib.concatStringsSep ", " (map (release: release.version) window)};
        upstream ships ${lib.concatStringsSep ", " knownSystems} only. Update crucible, or
        build on one of those systems.
      ''
    else
      releases.resolve {
        name = "Lean";
        spec = version;
        data = pinned;
        inherit next;
        where = available;
      };
in
{
  toolchain =
    {
      version ? "latest",
    }:
    assert (assertNative "Lean" "");
    leanFor (resolve {
      inherit version;
    });
}
