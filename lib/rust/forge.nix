# Forge: a drop-in `cargo` whose rustc codegen backend replaces LLVM and
# shares compiled crates through a content-addressed store.
#
# The backend is a dylib built for one exact rustc release, and it only loads
# into that release. So this wraps the pinned archive around an existing
# crucible toolchain's `.stock` cargo and rustc: a release's root `backend/` is
# the rustc its `manifest.json` names as `rustc_toolchain`, and the other
# releases it backs live beside it under `backend/<release>`.
#
# The fork's cargo is deliberately not used: it keeps its build directory
# under $HOME, which would defeat forge's per-target store.
{
  lib,
  stdenv,
  fetchurl,
  autoPatchelfHook,
  runtimeShell,
}:
# { version, rustc_toolchain, rustc_toolchains, platforms.<system> = { url, hash } }:
# data/rust/forge.json.
release:
# A crucible Rust toolchain: forge compiles with its `.stock` cargo and rustc.
toolchain:
let
  inherit (stdenv.hostPlatform)
    isDarwin
    isLinux
    system
    ;
  inherit (lib)
    concatStringsSep
    elem
    hasSuffix
    ;

  source =
    release.platforms.${system}
      or (throw "crucible: forge ${release.version} has no build for ${system}; upstream ships ${concatStringsSep ", " (builtins.attrNames release.platforms)} only.");

  # forge names a nightly backend by its date, because every nightly shares
  # the same "x.y.z-nightly" version string.
  rustc =
    if hasSuffix "-nightly" toolchain.version then
      "nightly-${toolchain.manifest.date}"
    else
      toolchain.version;

  # The marker forge reads beside the plugin; without it `forge doctor` warns
  # and forge may fall back to LLVM for everything.
  marker = "librustc_codegen_forge.rustc-version";
  plugin = "librustc_codegen_forge.${if isDarwin then "dylib" else "so"}";
in
assert lib.assertMsg (toolchain ? stock) ''
  crucible: rust.forge needs a crucible Rust toolchain, the kind lib.<system>.rust builds.
  The package given has no `.stock` (the channel's own cargo and rustc), which forge needs to
  compile with.
'';
if !(elem rustc release.rustc_toolchains) then
  throw ''
    crucible: forge ${release.version} ships no backend for Rust ${rustc}, which this toolchain builds with.
    It backs ${concatStringsSep ", " release.rustc_toolchains}. Use cargo, or build forge around one of those
    releases (see docs/rust.md); a backend only loads into the exact rustc it was compiled against.
  ''
else
  stdenv.mkDerivation {
    pname = "forge";
    inherit (release) version;

    src = fetchurl { inherit (source) url hash; };

    # The archive unpacks `bin/`, `backend/` and the licences side by side, so
    # it has no single top-level directory to enter.
    unpackPhase = "tar xzf $src";
    sourceRoot = ".";

    # On Linux the binary asks for the system's loader, libc and libgcc_s, and
    # the codegen backend plugin links the wrapped rustc's librustc_driver.
    nativeBuildInputs = lib.optionals isLinux [ autoPatchelfHook ];
    buildInputs = lib.optionals isLinux [
      stdenv.cc.cc.lib
      toolchain.base
    ];

    dontConfigure = true;
    dontBuild = true;
    # The backend is a release-built plugin loaded into rustc; keep it as shipped.
    dontStrip = true;

    installPhase = ''
      runHook preInstall
      mkdir -p $out/bin $out/libexec $out/backend $out/share/licenses/forge
      install -m755 bin/forge $out/libexec/forge
      # Only the backend this toolchain loads is installed, at the archive
      # root's place, whichever subdirectory the release kept it in.
      install -m644 ${
        if rustc == release.rustc_toolchain then "backend" else "backend/${rustc}"
      }/${plugin} $out/backend/${plugin}
      install -m644 manifest.json $out/backend/manifest.json
      install -m644 LICENSE-MIT LICENSE-APACHE $out/share/licenses/forge/

      # forge trusts a backend whose marker matches the rustc it loads into,
      # and the archive carries none. Write the wrapped rustc's own identity
      # beside the plugin, as forge's installer does.
      {
        "${toolchain.stock}/bin/rustc" -vV
        echo "toolchain: ${rustc}"
      } > $out/backend/${marker}

      cat > $out/bin/forge <<EOF
      #!${runtimeShell}
      # These are the cargo and rustc this package was built around, not
      # whatever the shell has on PATH.
      export FORGE_CARGO='${toolchain.stock}/bin/cargo'
      export FORGE_RUSTC='${toolchain.stock}/bin/rustc'
      export FORGE_BACKEND='$out/backend/${plugin}'
      exec $out/libexec/forge "\$@"
      EOF
      chmod 755 $out/bin/forge
      runHook postInstall
    '';

    passthru = {
      inherit (release) version;
      # The toolchain this forge compiles with, for a shell that wants both.
      inherit toolchain;
    };

    meta = {
      description = "Forge ${release.version}: a Rust codegen backend and shared build cache (experimental cargo)";
      homepage = "https://forge.prismsdk.dev/";
      license = with lib.licenses; [
        mit
        asl20
      ];
      sourceProvenance = [ lib.sourceTypes.binaryNativeCode ];
      mainProgram = "forge";
      platforms = builtins.attrNames release.platforms;
    };
  }
