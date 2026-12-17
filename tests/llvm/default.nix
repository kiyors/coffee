# Builds and runs a hello program with the default toolchain, checks version
# resolution and the missing-platform error.
{ pkgs, crucible }:
let
  inherit (crucible.llvm) toolchain;
  inherit (pkgs) lib;
  system = pkgs.stdenv.hostPlatform.system;
  pins = lib.importJSON ../../data/llvm/llvm.json;
  llvm = toolchain { };
  rejected = toolchain: !(builtins.tryEval toolchain.drvPath).success;

  # tryEval reports failure but not the thrown text, so assert the wording in
  # the source that throws it; the rejections below cover the error paths.
  # Collapse whitespace so a phrase can span nixfmt's line wrapping.
  says =
    phrase:
    let
      source =
        builtins.readFile ../../lib/llvm/toolchain.nix
        + builtins.readFile ../../lib/llvm/llvm.nix
        + builtins.readFile ../../lib/common/releases.nix;
      flat = lib.concatStringsSep " " (
        builtins.filter builtins.isString (builtins.split "[[:space:]]+" source)
      );
    in
    lib.strings.hasInfix phrase flat;

  window = lib.sort (a: b: a.date < b.date) (lib.attrValues pins.releases);
  available = lib.filter (release: release.platforms ? ${system}) window;
  newest = lib.last available;
  oldest = lib.head available;
  line = lib.versions.majorMinor newest.version;
  # A pinned release without a build here: the current Linux-only LLVM releases
  # have no macOS archive, so on aarch64-darwin there is one to reject.
  missing = lib.findFirst (release: !(release.platforms ? ${system})) null window;
in
{
  llvm =
    pkgs.runCommand "crucible-check-llvm"
      {
        nativeBuildInputs = [ llvm ];
        # clang finds the macOS SDK itself in a login shell via xcrun, which
        # the Nix sandbox cannot run; point it at the nixpkgs SDK instead.
        SDKROOT =
          if pkgs.stdenv.hostPlatform.isDarwin then
            "${pkgs.apple-sdk}/Platforms/MacOSX.platform/Developer/SDKs/MacOSX.sdk"
          else
            null;
      }
      ''
        export HOME=$TMPDIR
        clang --version | grep -qF "clang version ${llvm.version}"
        ld.lld --version | grep -qF "${llvm.version}"
        clang -o $TMPDIR/hello ${./hello.c}
        test "$($TMPDIR/hello)" = "hello from crucible"
        clang++ -std=c++17 -o $TMPDIR/hello-cpp ${./hello.cpp}
        test "$($TMPDIR/hello-cpp)" = "hello from crucible"
        touch $out
      '';

  # "latest", a line and any exact release with a build here resolve; nothing
  # else does. `latest` skips releases that do not build on this system.
  llvm-resolve =
    assert llvm.version == newest.version;
    assert llvm.llvm.version == newest.version;
    assert (toolchain { inherit (oldest) version; }).version == oldest.version;
    assert (toolchain { version = line; }).version == newest.version;
    assert rejected (toolchain {
      version = "0.0.0";
    });
    assert lib.any (release: release.version == pins.latest) window;
    assert (
      if missing == null then
        true
      else
        rejected (toolchain {
          inherit (missing) version;
        })
    );
    assert says "matches no pinned release";
    assert says "keep the crucible revision";
    assert says "has no build for";
    assert says "upstream ships";
    pkgs.runCommand "crucible-check-llvm-resolve" { } "touch $out";
}
