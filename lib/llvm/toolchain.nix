# The public toolchain API: an official LLVM release from the window pinned in
# data/llvm/llvm.json.
#
# Upstream ships one archive per release and not every release builds every
# platform (the 23.1.6-23.1.8 releases have no macOS ARM64 archive), so
# "latest" and a line pick the newest pinned release with a build for this
# system. An exact release is taken as written and llvm.nix names what it
# ships when it cannot build here.
{
  lib,
  pkgs,
}:
let
  llvmFor = pkgs.callPackage ./llvm.nix { inherit pkgs; };
  assertNative = import ../common/cross.nix { inherit lib pkgs; };
  releases = import ../common/releases.nix { inherit lib; };
  pinned = lib.importJSON ../../data/llvm/llvm.json;
  system = pkgs.stdenv.hostPlatform.system;

  # A release that ships an archive for this system; the filter keeps
  # `toolchain { }` working after a Linux-only release lands at the top of
  # the window.
  available = release: release.platforms ? ${system};
  window = releases.releases "llvm" pinned;
  knownSystems = lib.unique (lib.concatMap (release: builtins.attrNames release.platforms) window);

  next = ''
    Pass one of those, or a line such as "23.1". The pin keeps a window of
    recent releases; to stay on one that has left it, keep the crucible revision
    your flake.lock already has (`nix flake update nixpkgs` moves nixpkgs without
    moving crucible).
  '';

  resolve =
    { version }:
    if !(lib.any available window) then
      throw ''
        crucible: no pinned LLVM release has a build for ${system}.
        The window is ${lib.concatStringsSep ", " (map (release: release.version) window)};
        upstream ships ${lib.concatStringsSep ", " knownSystems} only. Update crucible, or
        build on one of those systems.
      ''
    else
      releases.resolve {
        name = "LLVM";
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
    assert (assertNative "LLVM" "");
    llvmFor (resolve {
      inherit version;
    });
}
