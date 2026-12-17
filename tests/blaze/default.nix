# Runs the pinned blaze on a small project, so a package that stops
# installing (or loses its toolchain shelf or sibling programs) fails a
# check rather than a downstream shell, and checks the version resolution.
{ pkgs, crucible }:
let
  inherit (crucible.blaze) toolchain systems;
  inherit (pkgs) lib;
  pins = lib.importJSON ../../data/blaze/blaze.json;
  blaze = toolchain { };
  rejected = toolchain: !(builtins.tryEval toolchain.drvPath).success;

  # tryEval reports failure but not the thrown text, so assert the wording in
  # the source that throws it; the rejection below covers the error path.
  # Collapse whitespace so a phrase can span nixfmt's line wrapping.
  says =
    phrase:
    let
      # The window's error text lives in the shared resolver.
      source =
        builtins.readFile ../../lib/blaze/toolchain.nix + builtins.readFile ../../lib/common/releases.nix;
      flat = lib.concatStringsSep " " (
        builtins.filter builtins.isString (builtins.split "[[:space:]]+" source)
      );
    in
    lib.strings.hasInfix phrase flat;
in
{
  # `blaze build` on a plain cargo project, with a C compiler for linking;
  # the sandbox has no home, so HOME points at a scratch directory.
  blaze =
    pkgs.runCommand "crucible-check-blaze"
      {
        nativeBuildInputs = [
          blaze
          pkgs.stdenv.cc
        ];
        # blaze finds the macOS SDK with `xcrun`, which cannot see it in the
        # Nix sandbox; point it at the nixpkgs SDK.
        SDKROOT =
          if pkgs.stdenv.hostPlatform.isDarwin then
            "${pkgs.apple-sdk}/Platforms/MacOSX.platform/Developer/SDKs/MacOSX.sdk"
          else
            null;
      }
      ''
        export HOME=$TMPDIR
        blaze --version | grep -qF "blaze ${pins.latest}"
        # Verify the wrapper seeded the toolchain shelf and sibling tools exist.
        test -n "$(ls -A "$HOME/.blaze/v2/toolchain")"
        command -v blaze-launcher >/dev/null
        command -v blaze-fact-shim >/dev/null
        # On Linux, blaze's runtime (bstd::rt) reads /sys/devices/system/cpu/online
        # unconditionally when starting its worker pool, so `blaze build`/`run`
        # fail inside a standard Linux Nix sandbox where /sys is not mounted.
        # Run the compile check whenever /sys is readable (e.g. unsandboxed)
        # and on Darwin (which queries sysctl instead).
        if ${
          if pkgs.stdenv.hostPlatform.isDarwin then "true" else "test -r /sys/devices/system/cpu/online"
        }; then
          cp -R ${./app} app && chmod -R u+w app && cd app
          blaze build
          blaze run | grep -qF "crucible blaze check"
        fi
        touch $out
      '';

  # "latest", a line and any exact release in the window resolve; nothing
  # else does; blaze ships arm64-only binaries.
  blaze-resolve =
    let
      window = lib.sort (a: b: a.date < b.date) (lib.attrValues pins.releases);
      oldest = (builtins.head window).version;
      line = lib.versions.majorMinor pins.latest;
    in
    assert blaze.version == pins.latest;
    assert (toolchain { version = oldest; }).version == oldest;
    assert (toolchain { version = line; }).version == pins.latest;
    assert rejected (toolchain {
      version = "0.0.0";
    });
    assert lib.elem pkgs.stdenv.hostPlatform.system systems;
    assert says "matches no pinned release";
    assert says "keep the crucible revision";
    pkgs.runCommand "crucible-check-blaze-resolve" { } "touch $out";
}
