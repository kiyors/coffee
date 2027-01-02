# Builds a small crate with each toolchain, so a fork release that cannot drive
# the channel's rustc fails CI rather than a dev shell.
{ pkgs, coffee }:
let
  inherit (pkgs) lib;
  inherit (coffee) rust;
  host = pkgs.stdenv.hostPlatform.rust.rustcTarget;
  blazePins = lib.importJSON ../../data/blaze/blaze.json;
  forgePins = lib.importJSON ../../data/rust/forge.json;
  hasBlazeSystem = lib.elem pkgs.stdenv.hostPlatform.system coffee.blaze.systems;
  hasForge = rust.forgeSupports rust.stable;
  forgeWindow = helpers.window forgePins;
  forgeBacksStable = release: builtins.elem rust.stable.version release.rustc_toolchains;
  forgeCompatible = builtins.filter forgeBacksStable forgeWindow;
  expectedForge = builtins.elemAt forgeCompatible (builtins.length forgeCompatible - 1);
  oldestForge = builtins.head forgeWindow;

  src = ./hello;

  wasm = rust.toolchain { targets = [ "wasm32-unknown-unknown" ]; };
  fromFile = rust.fromToolchainFile { file = ./rust-toolchain.toml; };
  # The same file without two components: one the file names, and the
  # rust-analyzer every toolchain otherwise gets.
  excluded = rust.fromToolchainFile {
    file = ./rust-toolchain.toml;
    exclude = [
      "clippy"
      "rust-analyzer"
    ];
  };

  helpers = import ../lib.nix { inherit lib; };
  inherit (helpers) rejected;
  forgeSays = helpers.says [ ../../lib/rust/forge.nix ];

  # The path projects pinning a numbered channel take: the upstream
  # channel-rust-*.toml as `manifest`.
  fromManifest = rust.fromToolchainFile {
    file = ./rust-toolchain-1.99.toml;
    manifest = builtins.fetchurl {
      url = "https://static.rust-lang.org/dist/channel-rust-1.99.0.toml";
      sha256 = "sha256-zm3dyIY2T414ZRR3EhLOvptzG6gta4WZUcawzMUWtqI=";
    };
  };

  # The fork keeps its build directory under $HOME/.cargo/targets, so it gets a
  # writable HOME; it never touches the network for a crate without deps.
  cargoRun =
    name: toolchain: script:
    pkgs.runCommand "coffee-check-rust-${name}"
      {
        # runCommand has no C compiler, which rustc needs as its linker driver;
        # a dev shell from mkShell always has one.
        nativeBuildInputs = [
          toolchain
          pkgs.stdenv.cc
        ];
      }
      ''
        export HOME=$TMPDIR
        cp -r ${src} hello
        chmod -R u+w hello
        cd hello
        ${lib.optionalString (name != "stock") "cargo -V | grep -q huacnlee/cargo"}
        ${script}
        touch $out
      '';

  runHello = ''
    cargo -V
    test "$(cargo run --offline --quiet)" = "hello from coffee"
  '';
in
{
  rust-stable = cargoRun "stable" rust.stable ''
    ${runHello}
    cargo clippy --offline --quiet -- -D warnings
    cargo fmt --check
    # llvm-tools live in the sysroot, linked against rustc's libLLVM.
    "$(rustc --print sysroot)/lib/rustlib/${host}/bin/llvm-nm" --version
    ${rust.stable.rust-analyzer}/bin/rust-analyzer --version
    tombi --version
    # Exported by the toolchain's setup hook.
    test -f "$RUST_SRC_PATH/core/src/lib.rs"
  '';

  # A RUST_SRC_PATH inherited from the login shell (another release, or a
  # store path since collected) must not beat the toolchain's own sources.
  rust-src-path =
    pkgs.runCommand "coffee-check-rust-src-path"
      {
        nativeBuildInputs = [ rust.stable ];
        RUST_SRC_PATH = "/nonexistent/lib/rustlib/src/rust/library";
      }
      ''
        test "$RUST_SRC_PATH" = "${rust.stable.rustSrcPath}"
        test -f "$RUST_SRC_PATH/core/src/lib.rs"
        touch $out
      '';

  # The channel's own cargo, as packages are built with.
  rust-stock = cargoRun "stock" rust.stable.stock ''
    cargo -V | grep -vq huacnlee/cargo
    test ! -e "${rust.stable.stock}/bin/tombi"
    ${runHello}
  '';

  rust-nightly = cargoRun "nightly" rust.nightly runHello;

  # A linked .wasm module, not just an rlib: the link goes through the
  # sysroot's rust-lld (as wasm-ld) on every host.
  rust-wasm32 = cargoRun "wasm32" wasm ''
    cargo rustc --offline --lib --crate-type cdylib --target wasm32-unknown-unknown
    find -L ~/.cargo/targets target -name 'hello.wasm' -path '*wasm32*' 2>/dev/null | grep -q .
  '';

  rust-from-toolchain-file = cargoRun "from-toolchain-file" fromFile ''
    ${runHello}
    rustc --print target-list >/dev/null
    test -d "$(rustc --print sysroot)/lib/rustlib/wasm32-unknown-unknown"
  '';

  rust-exclude =
    assert excluded.rust-analyzer == null;
    cargoRun "exclude" excluded ''
      ${runHello}
      cargo fmt --check
      sysroot=$(rustc --print sysroot)
      test ! -e "$sysroot/bin/clippy-driver"
      test ! -e "$sysroot/bin/rust-analyzer"
    '';

  # Mistakes that would otherwise build a toolchain that cannot compile.
  rust-exclude-errors =
    assert rejected (rust.toolchain { exclude = [ "rustc" ]; });
    assert rejected (rust.toolchain { exclude = [ "rust-std" ]; });
    assert rejected (rust.toolchain { components = [ "rustc" ]; });
    assert rejected (rust.toolchain { exclude = [ "cargo" ]; });
    # ...while dropping an optional component still evaluates.
    assert !rejected (rust.toolchain { exclude = [ "llvm-tools" ]; });
    # blaze is opt-in and boolean: off by default, rejected when non-bool,
    # included on arm64 systems and skipped cleanly on x86_64-linux.
    assert rust.stable.blaze == null;
    assert rust.stable.forge == null;
    assert rust.stable.tombi != null;
    assert (rust.toolchain { tombi = false; }).tombi == null;
    assert
      (rust.fromToolchainFile {
        file = ./rust-toolchain.toml;
        tombi = false;
      }).tombi == null;
    assert rejected (rust.toolchain { blaze = "latest"; });
    assert rejected (rust.toolchain { forge = "latest"; });
    assert rejected (rust.toolchain { tombi = "yes"; });
    assert (
      let
        withBlaze = rust.toolchain { blaze = true; };
        fileWithBlaze = rust.fromToolchainFile {
          file = ./rust-toolchain.toml;
          blaze = true;
        };
      in
      if hasBlazeSystem then
        withBlaze.blaze.version == blazePins.latest && fileWithBlaze.blaze.version == blazePins.latest
      else
        withBlaze.blaze == null && fileWithBlaze.blaze == null
    );
    assert (
      let
        withForge = rust.toolchain { forge = true; };
        nightlyWithForge = rust.toolchain {
          channel = "nightly";
          forge = true;
        };
      in
      nightlyWithForge.forge == null
      && (if hasForge then withForge.forge.version == expectedForge.version else withForge.forge == null)
    );
    pkgs.runCommand "coffee-check-rust-exclude-errors" { } "touch $out";

  rust-from-manifest = cargoRun "from-manifest" fromManifest ''
    rustc -V | grep -q "rustc 1.99.0 "
    ${runHello}
    cargo clippy --offline --quiet -- -D warnings
  '';

  # A manifest from another release series is a mistake in the flake input,
  # not something to build silently.
  rust-manifest-errors =
    assert rejected (
      rust.fromToolchainFile {
        file = ./rust-toolchain-1.99.toml;
        manifest = ./channel-rust-1.100.toml;
      }
    );
    pkgs.runCommand "coffee-check-rust-manifest-errors" { } "touch $out";

  # The stock-cargo sibling builds packages in the sandbox.
  rust-platform = rust.stable.rustPlatform.buildRustPackage {
    pname = "hello";
    version = "0.1.0";
    inherit src;
    cargoLock.lockFile = ./hello/Cargo.lock;
    doInstallCheck = true;
    installCheckPhase = ''
      test "$($out/bin/hello)" = "hello from coffee"
    '';
  };

  inherit (rust) cargo;
}
// lib.optionalAttrs pkgs.stdenv.hostPlatform.isLinux {
  # Links through rustc's bundled rust-lld (gcc-ld/ld.lld), the default on
  # x86_64-linux and forced here so every Linux host covers it. The sandbox has
  # no /lib64, so the binary only runs if the ld wrapper gave it the store's
  # dynamic linker.
  rust-lld = cargoRun "rust-lld" rust.nightly ''
    export RUSTFLAGS="-Zunstable-options -Clinker-features=+lld -Clink-self-contained=+linker"
    ${runHello}
    exe=$(cargo build --offline --quiet --message-format=json \
      | grep -o '"executable":"[^"]*"' | cut -d'"' -f4 | tail -1)
    # rust-lld did the link, not a fallback to the system linker...
    ${pkgs.binutils-unwrapped}/bin/readelf -p .comment "$exe" | grep -q 'Linker: LLD'
    # ...and the binary asks for the store's ld.so.
    ${pkgs.patchelf}/bin/patchelf --print-interpreter "$exe" | grep -q '^/nix/store/'
  '';
}
// lib.optionalAttrs hasBlazeSystem {
  # blaze = true adds blaze on arm64 systems while leaving .stock untouched.
  rust-blaze =
    let
      withBlaze = rust.toolchain { blaze = true; };
    in
    cargoRun "blaze" withBlaze ''
      ${runHello}
      blaze --version | grep -qF "blaze ${blazePins.latest}"
      test ! -e "${withBlaze.stock}/bin/blaze"
    '';
}
// lib.optionalAttrs hasForge {
  # Forge compiles and runs the same crate through its own codegen backend.
  # `HOME` is writable because forge keeps its content-addressed store there.
  rust-forge =
    pkgs.runCommand "coffee-check-rust-forge"
      {
        nativeBuildInputs = [
          (rust.forge { })
          pkgs.stdenv.cc
        ];
        # forge probes the macOS SDK for its native C/C++ cache, and `xcrun`
        # cannot see it in the Nix sandbox.
        SDKROOT =
          if pkgs.stdenv.hostPlatform.isDarwin then
            "${pkgs.apple-sdk}/Platforms/MacOSX.platform/Developer/SDKs/MacOSX.sdk"
          else
            null;
        # Linux Nix builds run in a user namespace where host uid 0 on /nix
        # maps to overflowuid 65534, so forge rejects the store plugin as
        # untrusted unless allowed for the sandbox check.
        FORGE_ALLOW_UNTRUSTED_BACKEND = if pkgs.stdenv.hostPlatform.isLinux then "1" else null;
      }
      ''
        export HOME=$TMPDIR
        # Not `forge --version | grep -q`: the sandbox's stdenv sets pipefail,
        # so grep closing the pipe early would fail the build with SIGPIPE.
        forge --version > forge-version.txt
        grep -qF "forge v${expectedForge.version}" forge-version.txt
        rforge --version > rforge-version.txt
        diff -u forge-version.txt rforge-version.txt
        # The wrapped rustc and the backend's marker must agree.
        forge doctor
        cp -r ${./hello} hello
        chmod -R u+w hello
        cd hello
        forge build
        test "$(./target/debug/hello)" = "hello from coffee"
        touch $out
      '';

  # "latest", a line and any exact release in the window resolve to the
  # window; a toolchain no pinned release backs is rejected at evaluation
  # time, naming the releases it does back.
  rust-forge-resolve =
    assert rust.forgeSupports rust.stable;
    assert (rust.forge { }).drvPath == (rust.forge { toolchain = rust.stable; }).drvPath;
    assert (rust.forge { inherit (expectedForge) version; }).drvPath == (rust.forge { }).drvPath;
    assert (rust.toolchain { forge = true; }).forge.drvPath == (rust.forge { }).drvPath;
    assert !((rust.toolchain { forge = true; }).stock ? forge);
    # The window keeps a project on the release it named before the pins moved,
    # and rejects one built for an older rustc than the default stable.
    assert (
      if forgeBacksStable oldestForge then
        (rust.forge { inherit (oldestForge) version; }).version == oldestForge.version
      else
        rejected (rust.forge { inherit (oldestForge) version; })
    );
    assert
      (rust.forge { version = lib.versions.majorMinor expectedForge.version; }).version
      == expectedForge.version;
    assert rejected (rust.forge { version = "0.0.0"; });
    assert rejected (
      rust.forge {
        toolchain = rust.toolchain { channel = "beta"; };
      }
    );
    # Nightlies are identified by date, not by their shared version string.
    assert !(rust.forgeSupports rust.nightly);
    assert rejected (rust.forge { toolchain = rust.nightly; });
    # The error tells the user which releases the pin backs.
    assert forgeSays "ships no backend for Rust";
    assert forgeSays "a backend only loads into the exact rustc it was compiled against";
    pkgs.runCommand "coffee-check-rust-forge-resolve" { } "touch $out";
}
