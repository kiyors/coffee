# Tests for the pinned Java toolchain (`lib/java/`).
{ pkgs, coffee }:
let
  inherit (pkgs) lib;
  jdk17 = coffee.java.toolchain {
    version = 17;
    gradle = true;
  };
  defaultJdk = coffee.java.toolchain { };
  badJava = builtins.tryEval (coffee.java.toolchain { version = 999; }).drvPath;
  badGradle = builtins.tryEval (coffee.java.toolchain { gradle = "999"; }).drvPath;
in
assert lib.hasPrefix "17." jdk17.version;
assert jdk17.gradle != null;
assert jdk17.javaHome == "${jdk17.jdk}";
assert defaultJdk.jdk != null;
assert !badJava.success;
assert !badGradle.success;
{
  java-resolve = pkgs.runCommand "coffee-check-java-resolve" { } ''
    # ${builtins.unsafeDiscardStringContext jdk17.drvPath}
    # ${builtins.unsafeDiscardStringContext defaultJdk.drvPath}
    touch $out
  '';
}
