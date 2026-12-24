# One Eclipse Temurin JDK release from data/java/java.json, installed as
# upstream ships it (unwrapping macOS's `Contents/Home` layout so JAVA_HOME is
# always the derivation root).
{
  lib,
  stdenv,
  fetchurl,
  autoPatchelfHook,
  alsa-lib,
  fontconfig,
  freetype,
  libx11,
  libxext,
  libxi,
  libxrender,
  libxtst,
  zlib,
}:
release:
let
  inherit (stdenv.hostPlatform) system;
  src =
    release.platforms.${system} or (throw ''
      coffee: JDK ${release.version} has no pinned archive for ${system}.
      Pinned systems: ${lib.concatStringsSep ", " (lib.attrNames release.platforms)}.
    '');
in
stdenv.mkDerivation {
  pname = "temurin-jdk";
  inherit (release) version;

  src = fetchurl {
    inherit (src) url hash;
  };

  nativeBuildInputs = lib.optionals stdenv.hostPlatform.isLinux [ autoPatchelfHook ];
  buildInputs = lib.optionals stdenv.hostPlatform.isLinux [
    alsa-lib
    fontconfig
    freetype
    libx11
    libxext
    libxi
    libxrender
    libxtst
    stdenv.cc.cc.lib
    zlib
  ];

  # Preserve macOS signatures and avoid modifying bundled JDK metadata.
  dontStrip = true;
  dontPatchELF = stdenv.hostPlatform.isDarwin;

  installPhase = ''
    runHook preInstall
    mkdir -p "$out"
    if [ -d Contents/Home ]; then
      cp -a Contents/Home/. "$out/"
    else
      cp -a . "$out/"
    fi
    runHook postInstall
  '';

  passthru = {
    home = "${placeholder "out"}";
  };

  meta = {
    description = "Eclipse Temurin OpenJDK ${release.version}";
    mainProgram = "java";
    platforms = lib.attrNames release.platforms;
  };
}
