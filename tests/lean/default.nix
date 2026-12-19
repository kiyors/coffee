# Builds and runs a hello program with the default toolchain, checks version
# resolution and the missing-platform error.
{ pkgs, crucible }:
let
  inherit (crucible.lean) toolchain;
  inherit (pkgs) lib;
  system = pkgs.stdenv.hostPlatform.system;
  pins = lib.importJSON ../../data/lean/lean.json;
  lean = toolchain { };
  helpers = import ../lib.nix { inherit lib; };
  inherit (helpers) rejected;
  says = helpers.says [
    ../../lib/lean/toolchain.nix
    ../../lib/lean/lean.nix
    ../../lib/common/releases.nix
  ];

  window = helpers.window pins;
  available = lib.filter (release: release.platforms ? ${system}) window;
  newest = lib.last available;
  oldest = lib.head available;
  line = lib.versions.majorMinor newest.version;
  leanFor = pkgs.callPackage ../../lib/lean/lean.nix { };
  # Every pinned release has a build here today, so construct one without an
  # archive for this system to cover the missing-platform throw.
  missing = leanFor {
    version = "0.0.0";
    platforms = { };
  };
in
{
  lean =
    pkgs.runCommand "crucible-check-lean"
      {
        nativeBuildInputs = [ lean ];
        # Lean's bundled clang/linker needs the macOS SDK; the Nix sandbox
        # cannot run xcrun to find it, so point it at nixpkgs' SDK.
        SDKROOT =
          if pkgs.stdenv.hostPlatform.isDarwin then
            "${pkgs.apple-sdk}/Platforms/MacOSX.platform/Developer/SDKs/MacOSX.sdk"
          else
            null;
      }
      ''
        export HOME=$TMPDIR
        test ! -e ${lean}/lib
        for tool in clang clang++ ld.lld ld64.lld lld llvm-ar; do
          test ! -e ${lean}/bin/$tool
        done
        lean --version | grep -qF "Lean (version ${lean.version}"
        lake --version | grep -qF "(Lean version ${lean.version}"
        lean --run ${./hello.lean} > out
        grep -qx "hello from crucible" out
        mkdir lake-project
        cd lake-project
        cp ${./lakefile.lean} lakefile.lean
        cp ${./Main.lean} Main.lean
        lake build
        test "$(.lake/build/bin/hello)" = "hello from crucible"
        touch $out
      '';

  # "latest", a line and any exact release with a build here resolve; nothing
  # else does. `latest` skips releases that do not build on this system.
  lean-resolve =
    assert lean.version == newest.version;
    assert lean.lean.version == newest.version;
    assert (toolchain { inherit (oldest) version; }).version == oldest.version;
    assert (toolchain { version = line; }).version == newest.version;
    assert rejected (toolchain {
      version = "0.0.0";
    });
    assert rejected missing;
    assert lib.any (release: release.version == pins.latest) window;
    assert says "matches no pinned release";
    assert says "keep the crucible revision";
    assert says "has no build for";
    assert says "upstream ships";
    pkgs.runCommand "crucible-check-lean-resolve" { } "touch $out";
}
