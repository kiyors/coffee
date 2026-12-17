# One Lean 4 release from leanprover/lean4: the official prebuilt `.tar.zst`
# archive installed whole, with lean, lake, leanc, the bundled clang/LLVM
# tools and the Lean library tree. The executables find the library and
# bundled toolchain relative to their install directory.
{
  lib,
  stdenv,
  fetchurl,
  zstd,
  patchelf,
  runtimeShell,
}:
# { version, platforms.<system> = { url, hash }, ... }: an entry of
# data/lean/lean.json.
release:
let
  inherit (stdenv.hostPlatform) system isLinux;
  source =
    release.platforms.${system}
      or (throw "crucible: Lean ${release.version} has no build for ${system}; upstream ships ${lib.concatStringsSep ", " (builtins.attrNames release.platforms)} only.");

  # The Linux release is built for FHS hosts. patchelf points the executables
  # at Nix's loader while their $ORIGIN RUNPATHs keep finding the bundled
  # libraries. `LEAN_CC` switches Lake and leanc off their embedded clang
  # sysroot flags and onto Nix's wrapped gcc; Lean's flags only add the
  # sysroot's `include` and `lib/lean` directories, so the bundled static
  # system libraries are exposed there for the linker.
  cc = "${stdenv.cc}/bin/cc";
  ar = "${stdenv.cc}/bin/ar";
  bundledLibs = [
    "libc++.a"
    "libc++abi.a"
    "libgmp.a"
    "libuv.a"
    "libssl.a"
    "libcrypto.a"
  ];
  linuxInstall = ''
    # The archive links its launchers against FHS glibc; point their
    # interpreters at the store loader while keeping their $ORIGIN RUNPATHs.
    interpreter="$(cat ${stdenv.cc}/nix-support/dynamic-linker)"
    for f in $out/bin/*; do
      if patchelf --print-interpreter "$f" >/dev/null 2>&1; then
        patchelf --set-interpreter "$interpreter" "$f"
      fi
    done
    patchShebangs $out/bin

    # Lake and leanc would otherwise invoke the bundled clang with its FHS
    # sysroot and glibc. Expose the archive's static C/C++ and system
    # libraries beside Lean's own, where its `-L <sysroot>/lib/lean` finds
    # them, and route both tools through Nix's wrapped gcc. Use Nix's ar for
    # Lean archives too.
    ${lib.concatMapStrings (name: ''
      ln -s ../${name} $out/lib/lean/${name}
    '') bundledLibs}
    mv $out/bin/lake $out/bin/.lake.orig
    cat > $out/bin/lake <<WRAPPER
    #!${runtimeShell}
    export LEAN_CC="\''${LEAN_CC:-${cc}}"
    exec "$out/bin/.lake.orig" "\$@"
    WRAPPER
    chmod 0755 $out/bin/lake

    mv $out/bin/leanc $out/bin/.leanc.orig
    cat > $out/bin/leanc <<WRAPPER
    #!${runtimeShell}
    export LEAN_CC="\''${LEAN_CC:-${cc}}"
    exec "$out/bin/.leanc.orig" "\$@"
    WRAPPER
    chmod 0755 $out/bin/leanc

    rm -f $out/bin/llvm-ar
    ln -s ${ar} $out/bin/llvm-ar
    # Nothing passes --sysroot any more, so the bundled glibc is unused and
    # carries a reference to the old build's store loader.
    rm -rf $out/lib/glibc
  '';

  drv = stdenv.mkDerivation {
    pname = "lean";
    inherit (release) version;

    src = fetchurl { inherit (source) url hash; };

    nativeBuildInputs = [ zstd ] ++ lib.optionals isLinux [ patchelf ];

    dontConfigure = true;
    dontBuild = true;
    # Upstream compresses the archive with a 1 GiB zstd window
    # (`--long=30`), which the decoder refuses unless told it may use that much
    # memory. Streaming the archive straight into $out also skips a second
    # multi-gigabyte tree under the build directory and lets tar drop the
    # lean-<version>-<platform>/ root instead of guessing it.
    dontUnpack = true;
    installPhase = ''
      runHook preInstall
      mkdir -p $out
      zstd -dc --long=31 --memory=1100MB "$src" | tar -xf - --strip-components=1 -C "$out"
      ${lib.optionalString isLinux linuxInstall}
      runHook postInstall
    '';

    # Stripping invalidates the code signatures on the macOS arm64 binaries
    # and gains little on an already release-built toolchain. The shipped
    # scripts are upstream's, not built here, so leave their shebangs alone
    # outside the Linux install that rewrites them for the store.
    dontStrip = true;
    dontPatchShebangs = true;

    doInstallCheck = true;
    installCheckPhase = ''
      runHook preInstallCheck
      export HOME=$TMPDIR
      $out/bin/lean --version | grep -qF "Lean (version ${release.version}"
      $out/bin/lake --version | grep -qF "(Lean version ${release.version}"
      runHook postInstallCheck
    '';

    passthru = {
      inherit (release) version;
      lean = drv;
    };

    meta = {
      description = "Lean ${release.version}, the theorem prover and Lake build tool";
      homepage = "https://lean-lang.org";
      license = lib.licenses.asl20;
      sourceProvenance = [ lib.sourceTypes.binaryNativeCode ];
      mainProgram = "lean";
      platforms = builtins.attrNames release.platforms;
    };
  };
in
drv
