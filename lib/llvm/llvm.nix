# One official LLVM release from llvm/llvm-project: the `.tar.zst` distribution
# installed whole, so clang, lld, lldb and the llvm-* tools find their resource
# directories and shared libraries beside them. clang/clang++ are wrapped with
# nixpkgs' cc-wrapper so Nix builds find the store's libc and C++ runtime
# instead of /usr/include, /usr/lib or upstream's bundled libraries.
{
  lib,
  pkgs,
  stdenv,
  fetchurl,
  zstd,
  autoPatchelfHook,
  zlib,
  libxml2,
  ncurses,
  libedit,
  python3,
  wrapCCWith,
  symlinkJoin,
}:
# { version, platforms.<system> = { url, hash } }: data/llvm/llvm.json.
release:
let
  inherit (stdenv.hostPlatform) system isLinux isDarwin;
  source =
    release.platforms.${system}
      or (throw "crucible: LLVM ${release.version} has no build for ${system}; upstream ships ${lib.concatStringsSep ", " (builtins.attrNames release.platforms)} only.");

  raw = stdenv.mkDerivation {
    pname = "llvm-unwrapped";
    inherit (release) version;

    src = fetchurl { inherit (source) url hash; };

    # The Linux archives link glibc and libstdc++, plus the system libraries
    # the release build found on its runner. macOS only links system libraries.
    nativeBuildInputs = [ zstd ] ++ lib.optionals isLinux [ autoPatchelfHook ];
    buildInputs = lib.optionals isLinux [
      stdenv.cc.cc.lib
      zlib
      libxml2
      ncurses
      libedit
      python3
    ];

    dontConfigure = true;
    dontBuild = true;
    # Upstream compresses the archive with a 1 GiB zstd window
    # (`--long=30`), which the decoder refuses unless told it may use that much
    # memory. Streaming the archive straight into $out also skips a second
    # multi-gigabyte tree under the build directory and lets tar drop the
    # LLVM-<version>-<platform>/ root instead of guessing it.
    dontUnpack = true;
    installPhase = ''
      runHook preInstall
      mkdir -p $out
      zstd -dc --long=31 --memory=1100MB "$src" | tar -xf - --strip-components=1 -C "$out"
      ${lib.optionalString isDarwin ''
        # The release archive bundles libc++, libc++abi and libunwind. On
        # macOS the system libc++ is the runtime (darwin.libcxx supplies the
        # tbd stubs), and leaving these libraries in lib/ would let Nix's
        # `-L<toolchain>/lib` shadow that stub and mix libc++ ABI tags with
        # Nix's hardening flags.
        rm -f $out/lib/libc++* $out/lib/libunwind*
      ''}
      runHook postInstall
    '';

    # Stripping invalidates the ad-hoc signatures on the macOS arm64 binaries
    # and gains little on an already release-built toolchain. The shipped
    # scripts are upstream's, not built here, so leave their shebangs alone.
    dontStrip = true;
    dontPatchShebangs = true;

    doInstallCheck = true;
    installCheckPhase = ''
      runHook preInstallCheck
      export HOME=$TMPDIR
      $out/bin/clang --version | grep -qF "clang version ${release.version}"
      runHook postInstallCheck
    '';
  };

  # The wrapper supplies Nix's libc and C++ search paths. On Darwin the runtime
  # is the system libc++ behind darwin.libcxx's tbd stubs, with the headers that
  # ship in the LLVM release (not nixpkgs' libc++ headers, whose ABI tags and
  # SDK expectations differ).
  wrapper = wrapCCWith {
    cc = raw;
    isClang = true;
    libcxx = null;
    nixSupport = lib.optionalAttrs isDarwin {
      cc-ldflags = "-L ${pkgs.darwin.libcxx}/lib";
      libcxx-ldflags = "-stdlib=libc++";
    };
  };

  # The toolchain API returns this package directly, so its `.llvm` passthru
  # points back at it (as toolchain.nix documents).
  drv = symlinkJoin {
    name = "llvm-${release.version}";
    paths = [
      wrapper
      raw
    ];
    passthru = {
      inherit (release) version;
      llvm = drv;
    };

    meta = {
      description = "LLVM ${release.version}: the official clang, lld, lldb and LLVM tools";
      homepage = "https://llvm.org";
      # LLVM moved to Apache-2.0 WITH LLVM-exception for contributions after
      # June 2024 while the older NCSA-licensed code remains; nixpkgs uses the
      # same compound expression for LLVM 19 and later.
      license =
        with lib.licenses;
        AND [
          ncsa
          (WITH asl20 llvm-exception)
        ];
      sourceProvenance = [ lib.sourceTypes.binaryNativeCode ];
      mainProgram = "clang";
      platforms = builtins.attrNames release.platforms;
    };
  };
in
drv
