# One Gradle release from data/java/gradle.json, wrapped onto a chosen JDK.
{
  stdenvNoCC,
  fetchurl,
  unzip,
  makeWrapper,
}:
{ release, jdk }:
stdenvNoCC.mkDerivation {
  pname = "gradle";
  inherit (release) version;

  src = fetchurl {
    inherit (release) url hash;
  };

  nativeBuildInputs = [
    unzip
    makeWrapper
  ];

  dontConfigure = true;
  dontBuild = true;
  dontStrip = true;

  installPhase = ''
    runHook preInstall
    mkdir -p "$out/share/gradle" "$out/bin"
    cp -a . "$out/share/gradle/"
    makeWrapper "$out/share/gradle/bin/gradle" "$out/bin/gradle" \
      --set JAVA_HOME "${jdk}"
    runHook postInstall
  '';

  meta = {
    description = "Gradle ${release.version} (pinned from services.gradle.org)";
    mainProgram = "gradle";
    platforms = import ../common/systems.nix;
  };
}
