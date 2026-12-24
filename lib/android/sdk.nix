# Assemble an Android SDK tree directly from the zips pinned in
# data/android/android.json (no nixpkgs androidenv or unfree nixpkgs re-import).
{
  lib,
  stdenv,
  fetchurl,
  unzip,
  autoPatchelfHook,
  ncurses,
  zlib,
}:
{
  data,
  buildToolsVersions,
  platformVersions,
}:
let
  inherit (stdenv.hostPlatform) system;
  systems = import ./systems.nix;

  sourceFor =
    label: entry:
    entry.platforms.${system} or (throw ''
      coffee: Android SDK ${label} has no upstream archive for ${system}.
      Google publishes native host binaries only for: ${lib.concatStringsSep ", " systems}.
    '');

  unpackZip =
    name: url: hash:
    stdenv.mkDerivation {
      inherit name;
      src = fetchurl { inherit url hash; };
      nativeBuildInputs = [ unzip ] ++ lib.optionals stdenv.hostPlatform.isLinux [ autoPatchelfHook ];
      buildInputs = lib.optionals stdenv.hostPlatform.isLinux [
        ncurses
        zlib
        stdenv.cc.cc.lib
      ];
      # Android prebuilts bundle optional shared objects and legacy runtime libs
      # for sub-tools that are not exercised in typical Gradle builds.
      autoPatchelfIgnoreMissingDeps = lib.optionals stdenv.hostPlatform.isLinux [ "*" ];
      sourceRoot = ".";
      dontStrip = true;
      dontPatchELF = stdenv.hostPlatform.isDarwin;
      unpackPhase = ''
        runHook preUnpack
        unzip -q "$src"
        runHook postUnpack
      '';
      installPhase = ''
        runHook preInstall
        mkdir -p "$out"
        entries=(*)
        if [ "''${#entries[@]}" -eq 1 ] && [ -d "''${entries[0]}" ]; then
          cp -a "''${entries[0]}/." "$out/"
        else
          cp -a . "$out/"
        fi
        runHook postInstall
      '';
    };

  ctSrc = sourceFor "cmdline-tools" data.cmdlineTools;
  ptSrc = sourceFor "platform-tools" data.platformTools;

  cmdlineTools = unpackZip "android-cmdline-tools-${data.cmdlineTools.version}" ctSrc.url ctSrc.hash;
  platformTools =
    unpackZip "android-platform-tools-${data.platformTools.version}" ptSrc.url
      ptSrc.hash;

  buildToolDrvs = map (
    ver:
    let
      entry =
        data.buildTools.${ver} or (throw ''
          coffee: Android build-tools "${ver}" is not pinned in data/android/android.json.
          Pinned build-tools: ${lib.concatStringsSep ", " (lib.attrNames data.buildTools)}.
        '');
      src = sourceFor "build-tools;${ver}" entry;
    in
    {
      inherit ver;
      drv = unpackZip "android-build-tools-${ver}" src.url src.hash;
    }
  ) buildToolsVersions;

  platformDrvs = map (
    api:
    let
      entry =
        data.platforms.${api} or (throw ''
          coffee: Android platform API "${api}" is not pinned in data/android/android.json.
          Pinned platforms: ${lib.concatStringsSep ", " (lib.attrNames data.platforms)}.
        '');
    in
    {
      inherit api;
      drv = unpackZip "android-platform-${api}-r${entry.version}" entry.url entry.hash;
    }
  ) platformVersions;
in
stdenv.mkDerivation {
  pname = "android-sdk";
  version = data.platformTools.version;

  dontUnpack = true;
  dontConfigure = true;
  dontBuild = true;
  dontStrip = true;
  dontFixup = true;

  installPhase = ''
    runHook preInstall
    sdk="$out/libexec/android-sdk"
    mkdir -p "$sdk/cmdline-tools" "$sdk/build-tools" "$sdk/platforms" "$sdk/licenses" "$out/bin"

    ln -s "${cmdlineTools}" "$sdk/cmdline-tools/latest"
    ln -s "${platformTools}" "$sdk/platform-tools"

    ${lib.concatMapStringsSep "\n" (bt: ''
      ln -s "${bt.drv}" "$sdk/build-tools/${bt.ver}"
    '') buildToolDrvs}

    ${lib.concatMapStringsSep "\n" (pl: ''
      ln -s "${pl.drv}" "$sdk/platforms/android-${pl.api}"
    '') platformDrvs}

    # Standard accepted license hashes so Gradle/AGP skips interactive prompts
    # once the user explicitly passed `acceptLicense = true`.
    printf '\n24333f8a63b6825ea9c5514f83c2829b004d1fee\n' > "$sdk/licenses/android-sdk-license"
    printf '\n84831b9409646a918e30573bab4c9c91346d8abd\n' > "$sdk/licenses/android-sdk-preview-license"

    for tool in "$sdk/platform-tools/"* "$sdk/cmdline-tools/latest/bin/"*; do
      if [ -f "$tool" ] && [ -x "$tool" ]; then
        ln -s "$tool" "$out/bin/$(basename "$tool")"
      fi
    done
    runHook postInstall
  '';

  passthru = {
    sdkRoot = "${placeholder "out"}/libexec/android-sdk";
    inherit buildToolsVersions platformVersions;
  };

  meta = {
    description = "Android SDK assembled from pins in data/android/android.json";
    platforms = systems;
  };
}
