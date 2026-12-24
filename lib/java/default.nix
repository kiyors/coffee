# The Java toolchain API for one nixpkgs instance: Eclipse Temurin LTS JDKs
# and Gradle pinned in data/java/.
{ pkgs }:
import ./toolchain.nix {
  inherit (pkgs) lib;
  inherit pkgs;
}
