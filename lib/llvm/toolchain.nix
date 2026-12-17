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
  releases = import ../common/releases.nix { inherit lib; };
in
{
  toolchain = releases.windowToolchain {
    inherit pkgs;
    name = "LLVM";
    data = lib.importJSON ../../data/llvm/llvm.json;
    pkgFor = pkgs.callPackage ./llvm.nix { };
    exampleLine = "23.1";
    filterBySystem = true;
  };
}
