# One blaze release: the published release binary, wrapped for Nix.
#
# The archive carries `blaze`, `blaze-launcher` and `blaze-fact-shim`, which
# find each other as siblings, plus the pinned Rust toolchain shelf
# (content-addressed records under `toolchain/`). blaze reads that shelf only
# from its home: `$HOME/.blaze/v2/toolchain` in this release, so `bin/blaze`
# first copies any records the home's shelf lacks into it, as blaze's own
# installer does. The programs stay side by side in libexec, where `blaze`
# finds its siblings.
#
# blaze needs a C compiler for linking (`cc`, `clang` or `gcc`, or Apple's
# command line tools on macOS); it is not wrapped in one, like crucible's
# other toolchains, a dev shell supplies it.
{
  lib,
  stdenv,
  fetchurl,
  autoPatchelfHook,
  runtimeShell,
}:
let
  # The Nix systems blaze publishes a release binary for; `systems` in
  # toolchain.nix. Not every system crucible supports.
  blazeSystems = import ./systems.nix;
in
# { version, platforms.<system> = { url, hash } }: data/blaze/blaze.json.
release:
let
  inherit (stdenv.hostPlatform) system isLinux;
  releases = import ../common/releases.nix { inherit lib; };
  source = releases.platformSource "blaze" release system;
in
stdenv.mkDerivation {
  pname = "blaze";
  inherit (release) version;

  src = fetchurl { inherit (source) url hash; };

  # On Linux the binaries ask for the system's loader, libc, libm and libgcc_s.
  nativeBuildInputs = lib.optionals isLinux [ autoPatchelfHook ];
  buildInputs = lib.optionals isLinux [ stdenv.cc.cc.lib ];

  dontConfigure = true;
  dontBuild = true;
  # blaze reads its own sidecars beside the binaries; stripping must not touch them.
  dontStrip = true;

  installPhase = ''
    runHook preInstall
    mkdir -p $out/bin $out/libexec/blaze $out/share/blaze
    cp blaze blaze-launcher blaze-fact-shim $out/libexec/blaze/
    cp -r toolchain $out/share/blaze/toolchain
    ln -s $out/libexec/blaze/blaze-launcher $out/bin/blaze-launcher
    ln -s $out/libexec/blaze/blaze-fact-shim $out/bin/blaze-fact-shim
    cat > $out/bin/blaze <<EOF
    #!${runtimeShell}
    set -eu
    # This blaze release reads its toolchain shelf only from \$HOME/.blaze/v2/toolchain.
    shelf="\$HOME/.blaze/v2/toolchain"
    mkdir -p "\$shelf"
    for record in $out/share/blaze/toolchain/*; do
      name=\''${record##*/}
      if [ ! -f "\$shelf/\$name" ]; then
        cp "\$record" "\$shelf/.\$name.blaze-new"
        chmod 644 "\$shelf/.\$name.blaze-new"
        mv -f "\$shelf/.\$name.blaze-new" "\$shelf/\$name"
      fi
    done
    exec $out/libexec/blaze/blaze "\$@"
    EOF
    chmod 755 $out/bin/blaze
    runHook postInstall
  '';

  passthru = {
    inherit (release) version;
  };

  meta = {
    description = "blaze ${release.version}, rebuild Rust in milliseconds (experimental cargo replacement)";
    homepage = "https://github.com/indexable-inc/blaze";
    # Not nixpkgs' unrelated `blaze` (the Blaze C++ math library).
    license = with lib.licenses; [
      asl20
      mit
    ];
    sourceProvenance = [ lib.sourceTypes.binaryNativeCode ];
    mainProgram = "blaze";
    platforms = blazeSystems;
  };
}
