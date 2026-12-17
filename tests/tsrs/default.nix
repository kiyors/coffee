# Runs the pinned tsrs on a small project, so a package that stops installing
# (or loses the lib.*.d.ts files the executable reads from beside itself)
# fails a check rather than a downstream shell, and checks the version
# resolution.
{ pkgs, crucible }:
let
  inherit (crucible.tsrs) toolchain;
  inherit (pkgs) lib;
  pins = lib.importJSON ../../data/tsrs/tsrs.json;
  tsrs = toolchain { };
  rejected = toolchain: !(builtins.tryEval toolchain.drvPath).success;

  # tryEval reports failure but not the thrown text, so assert the wording in
  # the source that throws it; the rejection below covers the error path.
  # Collapse whitespace so a phrase can span nixfmt's line wrapping.
  says =
    phrase:
    let
      # The window's error text lives in the shared resolver.
      source =
        builtins.readFile ../../lib/tsrs/toolchain.nix + builtins.readFile ../../lib/common/releases.nix;
      flat = lib.concatStringsSep " " (
        builtins.filter builtins.isString (builtins.split "[[:space:]]+" source)
      );
    in
    lib.strings.hasInfix phrase flat;
in
{
  # The project type-checks; a type error is reported with its code and fails
  # the run, through tsrs and through the Oxlint backend's tsrs-lint.
  tsrs =
    pkgs.runCommand "crucible-check-tsrs"
      {
        nativeBuildInputs = [ tsrs ];
      }
      ''
        export HOME=$TMPDIR
        tsrs --version | grep -qF "tsrs ${pins.latest},"
        cp -R ${./app} app && chmod -R u+w app && cd app
        tsrs -p .
        tsrs -p . --fast
        echo 'export const wrong: number = "1";' > src/wrong.ts
        if tsrs -p . > out; then
          echo "tsrs accepted a type error" >&2
          exit 1
        fi
        cat out
        grep -q 'src/wrong.ts(1,14): error TS2322' out
        tsrs-lint --help 2>&1 | grep -q 'Usage: tsrs-lint headless'
        touch $out
      '';

  # "latest", a line and any exact release in the window resolve; nothing
  # else does. The error names the window and how to stay on a release that
  # has left it.
  tsrs-resolve =
    let
      window = lib.sort (a: b: a.date < b.date) (lib.attrValues pins.releases);
      oldest = (builtins.head window).version;
      line = lib.versions.majorMinor pins.latest;
    in
    assert tsrs.version == pins.latest;
    assert (toolchain { version = "latest"; }).version == pins.latest;
    assert (toolchain { version = oldest; }).version == oldest;
    assert (toolchain { version = line; }).version == pins.latest;
    assert rejected (toolchain {
      version = "7.0.0";
    });
    assert says "matches no pinned release";
    assert says "keep the crucible revision";
    assert says "nix flake update nixpkgs";
    pkgs.runCommand "crucible-check-tsrs-resolve" { } "touch $out";
}
