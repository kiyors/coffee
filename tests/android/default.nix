# Tests for the pinned Android SDK (`lib/android/`).
{ pkgs, coffee }:
let
  inherit (pkgs) lib;
  inherit (pkgs.stdenv.hostPlatform) system;
  supported = lib.elem system coffee.android.systems;

  unlicensed =
    builtins.tryEval
      (coffee.android.toolchain {
        buildToolsVersions = [ "36.0.0" ];
        platformVersions = [ "36" ];
      }).drvPath;
  sdkEval =
    if supported then
      coffee.android.toolchain {
        acceptLicense = true;
        buildToolsVersions = [ "36.0.0" ];
        platformVersions = [ "36" ];
      }
    else
      builtins.tryEval
        (coffee.android.toolchain {
          acceptLicense = true;
          buildToolsVersions = [ "36.0.0" ];
          platformVersions = [ "36" ];
        }).drvPath;
in
assert !unlicensed.success;
assert (
  if supported then
    sdkEval.buildToolsVersions == [ "36.0.0" ]
    && sdkEval.platformVersions == [ "36" ]
    && lib.hasSuffix "/libexec/android-sdk" sdkEval.sdkRoot
  else
    !sdkEval.success
);
{
  android-resolve = pkgs.runCommand "coffee-check-android-resolve" { } ''
    # ${
      if supported then builtins.unsafeDiscardStringContext sdkEval.drvPath else "unsupported-${system}"
    }
    touch $out
  '';
}
