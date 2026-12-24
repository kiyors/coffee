# The Kotlin toolchain API for one nixpkgs instance: Kotlin compiler releases
# pinned from JetBrains/kotlin in data/kotlin/kotlin.json.
{ pkgs }:
import ./toolchain.nix {
  inherit (pkgs) lib;
  inherit pkgs;
}
