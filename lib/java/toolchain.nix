# The public Java toolchain API: Eclipse Temurin LTS JDKs (data/java/java.json)
# with optional Gradle (data/java/gradle.json) wrapped onto that JDK.
{ lib, pkgs }:
let
  assertNative = import ../common/cross.nix { inherit lib pkgs; };
  errors = import ../common/errors.nix { };
  joinWithSetupHook = import ../common/join.nix { inherit lib pkgs; };
  jdkFor = pkgs.callPackage ./jdk.nix { };
  gradleFor = pkgs.callPackage ./gradle.nix { };

  jdkData = lib.importJSON ../../data/java/java.json;
  gradleData = lib.importJSON ../../data/java/gradle.json;

  resolveJdk =
    version:
    let
      spec =
        if version == null || version == "lts" || version == "latest" then
          jdkData.lts
        else
          toString version;
      release = jdkData.releases.${spec} or null;
      exact = lib.findFirst (r: r.version == spec || lib.hasPrefix "${spec}." r.version) null (
        lib.attrValues jdkData.releases
      );
    in
    if release != null then
      release
    else if exact != null then
      exact
    else
      throw (
        errors.notPinned {
          name = "Java";
          inherit spec;
          releases = lib.concatStringsSep ", " (lib.attrNames jdkData.releases);
          next = "Use one of the pinned Temurin LTS majors (for example 17, 21, or 25), or pass `jdk = pkgs.<jdk>;`.";
        }
      );

  resolveGradle =
    spec:
    let
      key = if spec == true || spec == null || spec == "latest" then gradleData.latest else toString spec;
      byLine = gradleData.releases.${key} or null;
      byVersion = lib.findFirst (r: r.version == key || lib.hasPrefix "${key}." r.version) null (
        lib.attrValues gradleData.releases
      );
    in
    if byLine != null then
      byLine
    else if byVersion != null then
      byVersion
    else
      throw (
        errors.notPinned {
          name = "Gradle";
          spec = key;
          releases = lib.concatMapStringsSep ", " (r: r.version) (lib.attrValues gradleData.releases);
          next = "Use a pinned Gradle line or version, or pass a Gradle derivation directly.";
        }
      );

  toolchain =
    {
      version ? "lts",
      jdk ? null,
      gradle ? false,
      maven ? false,
      lombok ? false,
    }:
    assert (assertNative "Java" "");
    let
      jdkRelease = if jdk != null then null else resolveJdk version;
      jdkPkg = if jdk != null then jdk else jdkFor jdkRelease;
      gradlePkg =
        if gradle == false || gradle == null then
          null
        else if lib.isDerivation gradle then
          gradle
        else if gradle == true || builtins.isString gradle || builtins.isInt gradle then
          gradleFor {
            release = resolveGradle gradle;
            jdk = jdkPkg;
          }
        else
          throw "coffee: `java.gradle` expected bool, version string/int, derivation, or null.";
      mavenPkg =
        if maven == false || maven == null then
          null
        else if lib.isDerivation maven then
          maven
        else if maven == true then
          pkgs.maven.override { jdk_headless = jdkPkg; }
        else
          throw "coffee: `java.maven` expected bool, derivation, or null.";
      lombokPkg =
        if lombok == false || lombok == null then
          null
        else if lib.isDerivation lombok then
          lombok
        else if lombok == true then
          pkgs.lombok.override { jdk = jdkPkg; }
        else
          throw "coffee: `java.lombok` expected bool, derivation, or null.";
      resolvedVersion = if jdkRelease != null then jdkRelease.version else (jdkPkg.version or "custom");
    in
    joinWithSetupHook {
      name = "java-toolchain-${resolvedVersion}";
      paths = [
        jdkPkg
      ]
      ++ lib.optional (gradlePkg != null) gradlePkg
      ++ lib.optional (mavenPkg != null) mavenPkg;
      setupHook = ''
        export JAVA_HOME=${jdkPkg}
      ''
      + lib.optionalString (lombokPkg != null) ''
        case " ''${JAVA_TOOL_OPTIONS:-} " in
          *"-javaagent:${lombokPkg}/share/java/lombok.jar"*) ;;
          *) export JAVA_TOOL_OPTIONS="-javaagent:${lombokPkg}/share/java/lombok.jar''${JAVA_TOOL_OPTIONS:+ $JAVA_TOOL_OPTIONS}" ;;
        esac
      '';
      passthru = {
        jdk = jdkPkg;
        gradle = gradlePkg;
        maven = mavenPkg;
        lombok = lombokPkg;
        version = resolvedVersion;
        javaHome = "${jdkPkg}";
      };
      meta = {
        description = "Temurin JDK ${resolvedVersion}${
          lib.optionalString (gradlePkg != null) " with Gradle ${gradlePkg.version}"
        }";
        mainProgram = "java";
        platforms = import ../common/systems.nix;
      };
    };
in
{
  inherit toolchain;
}
