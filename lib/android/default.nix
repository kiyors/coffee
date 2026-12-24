# The Android SDK API for one nixpkgs instance, assembled directly from the
# archives pinned in data/android/android.json (no androidenv dependency).
{ pkgs }:
import ./toolchain.nix {
  inherit (pkgs) lib;
  inherit pkgs;
}
