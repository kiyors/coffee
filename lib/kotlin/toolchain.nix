# The public Kotlin toolchain API: universal `kotlin-compiler-<ver>.zip` from
# data/kotlin/kotlin.json, wrapped onto a pinned Temurin JDK (or an explicit
# `jdk` passed by the caller).
{ lib, pkgs }:
let
  assertNative = import ../common/cross.nix { inherit lib pkgs; };
  errors = import ../common/errors.nix { };
  joinWithSetupHook = import ../common/join.nix { inherit lib pkgs; };
  kotlinFor = pkgs.callPackage ./kotlin.nix { };
  java = import ../java { inherit pkgs; };

  data = lib.importJSON ../../data/kotlin/kotlin.json;

  resolve =
    version:
    let
      spec = if version == null || version == "latest" then data.latest else toString version;
      exact = data.releases.${spec} or null;
      byPrefix = lib.findFirst (r: lib.hasPrefix "${spec}." r.version) null (
        lib.attrValues data.releases
      );
    in
    if exact != null then
      exact
    else if byPrefix != null then
      byPrefix
    else
      throw (
        errors.notPinned {
          name = "Kotlin";
          inherit spec;
          releases = lib.concatStringsSep ", " (lib.attrNames data.releases);
          next = "Use \"latest\", a pinned line, or an exact release in data/kotlin/kotlin.json.";
        }
      );

  toolchain =
    {
      version ? "latest",
      jdk ? null,
      javaVersion ? "lts",
      ktlint ? false,
    }:
    assert (assertNative "Kotlin" "");
    let
      release = resolve version;
      jdkPkg = if jdk != null then jdk else (java.toolchain { version = javaVersion; }).jdk;
      compiler = kotlinFor {
        inherit release;
        jdk = jdkPkg;
      };
      ktlintPkg =
        if ktlint == false || ktlint == null then
          null
        else if lib.isDerivation ktlint then
          ktlint
        else if ktlint == true then
          pkgs.ktlint
        else
          throw "coffee: `kotlin.ktlint` expected bool, derivation, or null.";
    in
    joinWithSetupHook {
      name = "kotlin-toolchain-${release.version}";
      paths = [ compiler ] ++ lib.optional (ktlintPkg != null) ktlintPkg;
      setupHook = ''
        export JAVA_HOME=${jdkPkg}
      '';
      passthru = {
        inherit (release) version;
        kotlin = compiler;
        ktlint = ktlintPkg;
        jdk = jdkPkg;
      };
      meta = {
        description = "Kotlin ${release.version}${lib.optionalString (ktlintPkg != null) " with ktlint"}";
        mainProgram = "kotlinc";
        platforms = import ../common/systems.nix;
      };
    };
in
{
  inherit toolchain;
}
