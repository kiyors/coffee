# The public Android SDK API: reads data/android/android.json directly (no
# nixpkgs androidenv or unfree nixpkgs re-import).
{ lib, pkgs }:
let
  assertNative = import ../common/cross.nix { inherit lib pkgs; };
  systems = import ./systems.nix;
  sdkFor = pkgs.callPackage ./sdk.nix { };
  data = lib.importJSON ../../data/android/android.json;

  newestKey =
    attrs:
    let
      keys = lib.sort (a: b: builtins.compareVersions a b > 0) (lib.attrNames attrs);
    in
    lib.head keys;

  toolchain =
    {
      acceptLicense ? false,
      buildToolsVersions ? null,
      platformVersions ? null,
    }:
    assert (assertNative "Android SDK" "");
    if !acceptLicense then
      throw ''
        coffee: Android SDK requires accepting Google's unfree Android SDK license.
        Pass `acceptLicense = true;` to `android` to accept it.
      ''
    else if !(builtins.elem pkgs.stdenv.hostPlatform.system systems) then
      throw ''
        coffee: Android SDK has no upstream host binaries for ${pkgs.stdenv.hostPlatform.system}.
        Google publishes native host binaries only for: ${lib.concatStringsSep ", " systems}.
      ''
    else
      let
        bts = if buildToolsVersions == null then [ (newestKey data.buildTools) ] else buildToolsVersions;
        pls =
          if platformVersions == null then [ (newestKey data.platforms) ] else map toString platformVersions;
      in
      sdkFor {
        inherit data;
        buildToolsVersions = bts;
        platformVersions = pls;
      };
in
{
  inherit toolchain systems;
}
