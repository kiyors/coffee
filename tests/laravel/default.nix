# Runs the pinned Laravel CLI and checks version resolution.
{ pkgs, crucible }:
let
  inherit (crucible.laravel) toolchain;
  inherit (pkgs) lib;
  pins = lib.importJSON ../../data/laravel/laravel.json;
  laravel = toolchain { };
  rejected = toolchain: !(builtins.tryEval toolchain.drvPath).success;

  # tryEval reports failure but not the thrown text, so assert the wording in
  # the source that throws it; the rejection below covers the error path.
  says =
    phrase:
    let
      # The window's error text lives in the shared resolver.
      source =
        builtins.readFile ../../lib/laravel/toolchain.nix + builtins.readFile ../../lib/common/releases.nix;
      flat = lib.concatStringsSep " " (
        builtins.filter builtins.isString (builtins.split "[[:space:]]+" source)
      );
    in
    lib.strings.hasInfix phrase flat;
in
{
  laravel =
    pkgs.runCommand "crucible-check-laravel"
      {
        nativeBuildInputs = [ laravel ];
      }
      ''
        export HOME=$TMPDIR
        laravel --version | grep -qF "Laravel CLI ${pins.latest}"
        laravel --help | grep -qF "Create a Laravel application"
        laravel new --help | grep -qF -- "--php"
        laravel new --help | grep -qF -- "--rust"
        laravel new --help | grep -qF -- "--go"
        touch $out
      '';

  # "latest", a line and any exact release in the window resolve; nothing
  # else does.
  laravel-resolve =
    let
      window = lib.sort (a: b: a.date < b.date) (lib.attrValues pins.releases);
      oldest = (builtins.head window).version;
      line = lib.versions.majorMinor pins.latest;
    in
    assert laravel.version == pins.latest;
    assert (toolchain { version = oldest; }).version == oldest;
    assert (toolchain { version = line; }).version == pins.latest;
    assert rejected (toolchain {
      version = "0.0.0";
    });
    assert says "matches no pinned release";
    assert says "keep the crucible revision";
    assert says "nix flake update nixpkgs";
    pkgs.runCommand "crucible-check-laravel-resolve" { } "touch $out";
}
