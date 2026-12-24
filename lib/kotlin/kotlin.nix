# One Kotlin compiler release from data/kotlin/kotlin.json, wrapped onto a
# chosen JDK (defaulting to coffee's pinned Temurin LTS JDK).
{
  stdenvNoCC,
  fetchurl,
  unzip,
  makeWrapper,
}:
{ release, jdk }:
stdenvNoCC.mkDerivation {
  pname = "kotlin";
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
    mkdir -p "$out/share/kotlin" "$out/bin"
    cp -a . "$out/share/kotlin/"
    for tool in "$out/share/kotlin/bin/"*; do
      name="$(basename "$tool")"
      case "$name" in
        *.bat) continue ;;
      esac
      if [ -f "$tool" ] && [ -x "$tool" ]; then
        makeWrapper "$tool" "$out/bin/$name" \
          --set JAVA_HOME "${jdk}"
      fi
    done
    runHook postInstall
  '';

  meta = {
    description = "Kotlin compiler ${release.version} (pinned from JetBrains/kotlin)";
    mainProgram = "kotlinc";
    platforms = import ../common/systems.nix;
  };
}
