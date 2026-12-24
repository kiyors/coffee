# One Laravel CLI release: the native executable from laravel/cli-releases.
#
# The tarball holds the single `laravel` executable, README.md and LICENSE.md.
# On Linux, autoPatchelf points it at the store's glibc and libgcc_s.
{
  lib,
  stdenv,
  fetchurl,
  autoPatchelfHook,
}:
# { version, platforms.<system> = { url, hash } }: data/laravel/laravel.json.
release:
let
  inherit (stdenv.hostPlatform) system isLinux;
  source =
    release.platforms.${system}
      or (throw "coffee: laravel ${release.version} has no build for ${system}.");
  drv = stdenv.mkDerivation {
    pname = "laravel-cli";
    inherit (release) version;

    src = fetchurl { inherit (source) url hash; };

    nativeBuildInputs = lib.optionals isLinux [ autoPatchelfHook ];
    buildInputs = lib.optionals isLinux [ stdenv.cc.cc.lib ];

    dontConfigure = true;
    dontBuild = true;
    dontStrip = true;

    installPhase = ''
      runHook preInstall
      install -Dm755 laravel $out/bin/laravel
      runHook postInstall
    '';

    passthru = {
      inherit (release) version;
      laravel = drv;
    };

    meta = {
      description = "Laravel CLI ${release.version}, create Laravel applications in PHP, Rust, or Go and run their commands";
      homepage = "https://github.com/laravel/cli";
      license = lib.licenses.mit;
      sourceProvenance = [ lib.sourceTypes.binaryNativeCode ];
      mainProgram = "laravel";
      platforms = import ../common/systems.nix;
    };
  };
in
drv
