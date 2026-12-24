# Tests for the pinned Kotlin toolchain (`lib/kotlin/`).
{ pkgs, coffee }:
let
  jdk17 = (coffee.java.toolchain { version = 17; }).jdk;
  kotlinLatest = coffee.kotlin.toolchain { };
  kotlinWithJdk17 = coffee.kotlin.toolchain { jdk = jdk17; };
  badKotlin = builtins.tryEval (coffee.kotlin.toolchain { version = "999.0.0"; }).drvPath;
in
assert kotlinWithJdk17.jdk.drvPath == jdk17.drvPath;
assert kotlinLatest.kotlin != null;
assert !badKotlin.success;
{
  kotlin-resolve = pkgs.runCommand "coffee-check-kotlin-resolve" { } ''
    # ${builtins.unsafeDiscardStringContext kotlinLatest.drvPath}
    # ${builtins.unsafeDiscardStringContext kotlinWithJdk17.drvPath}
    touch $out
  '';
}
