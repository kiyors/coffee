# Runs the pinned Laravel CLI and checks version resolution.
{ pkgs, crucible }:
let
  inherit (crucible.laravel) toolchain;
  inherit (pkgs) lib;
  pins = lib.importJSON ../../data/laravel/laravel.json;
  laravel = toolchain { };
  helpers = import ../lib.nix { inherit lib; };
  inherit (helpers) rejected;
  says = helpers.says [
    ../../lib/laravel/toolchain.nix
    ../../lib/common/releases.nix
  ];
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
      window = helpers.window pins;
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
