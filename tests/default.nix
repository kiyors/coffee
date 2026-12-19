# The flake's checks, one set per language.
{
  pkgs,
  crucible,
  options,
}:
let
  inherit (pkgs) lib;
in
import ./rust { inherit pkgs crucible; }
// import ./node { inherit pkgs crucible; }
// import ./init.nix { inherit pkgs crucible; }
// import ./deno { inherit pkgs crucible; }
// import ./elm { inherit pkgs crucible; }
// import ./python { inherit pkgs crucible; }
// import ./go { inherit pkgs crucible; }
// import ./zig { inherit pkgs crucible; }
// import ./tsrs { inherit pkgs crucible; }
// import ./laravel { inherit pkgs crucible; }
// import ./llvm { inherit pkgs crucible; }
// import ./lean { inherit pkgs crucible; }
// import ./toolchain.nix { inherit pkgs crucible; }
// lib.optionalAttrs (lib.elem pkgs.stdenv.hostPlatform.system crucible.blaze.systems) (
  import ./blaze { inherit pkgs crucible; }
)
// {
  # Verify the standalone Home Manager options tree used by LSP tooling
  # (such as nixd) evaluates and keeps `rust.channel` constrained as an enum.
  options-schema =
    let
      crucibleOpts = options.programs.crucible;
      expected = [
        "blaze"
        "cli"
        "deno"
        "elm"
        "go"
        "laravel"
        "lean"
        "llvm"
        "node"
        "python"
        "rust"
        "tsrs"
        "zig"
      ];
      channelType = crucibleOpts.rust.channel.type.description;
    in
    assert builtins.all (name: crucibleOpts ? ${name}) expected;
    assert channelType == ''one of "stable", "beta", "nightly"'';
    pkgs.runCommand "crucible-check-options-schema" { } "touch $out";

  # Built and unit-tested by the stable toolchain's rustPlatform, with and
  # without the `net` feature.
  crucible = crucible.cli;
  crucible-full = crucible.cli-full;

  # `cargo clippy --workspace --all-targets` with every warning an error.
  # It reuses the CLI package's vendored dependencies, since the sandbox
  # cannot download crates, and its stock toolchain, which carries clippy.
  crucible-clippy = crucible.cli-full.overrideAttrs {
    pname = "crucible-clippy";
    buildPhase = ''
      runHook preBuild
      cargo clippy --offline --workspace --all-targets -- -D warnings
      runHook postBuild
    '';
    doCheck = false;
    installPhase = "touch $out";
  };

  # The Node template ships a dev shell with pnpm in it. Evaluate that shell
  # with a stub toolchain instead of grepping the template text: a comment
  # mentioning pnpm cannot satisfy the assert, and dropping the package manager
  # from the dev shell's toolchain call fails evaluation.
  node-template =
    let
      system = pkgs.stdenv.hostPlatform.system;
      marker = pkgs.runCommand "node-template-pnpm-marker" { } "touch $out";
      nodeToolchain =
        args:
        assert lib.assertMsg
          (
            builtins.isString (args.packageManager or null)
            && builtins.match "pnpm@[0-9]+" args.packageManager != null
          )
          ''
            crucible: the node template's dev shell must request a pinned pnpm package manager
          '';
        marker;
      stubCrucible = crucible // {
        node = crucible.node // {
          toolchain = nodeToolchain;
        };
      };
      outputs = (import ../templates/node/flake.nix).outputs {
        crucible = {
          lib = {
            forAllSystems = lib.genAttrs [ system ];
            ${system} = {
              toolchain = import ../lib/common/toolchain.nix {
                inherit pkgs;
                crucible = stubCrucible;
              };
            };
          };
        };
      };
      shell = outputs.devShells.${system}.default;
    in
    assert lib.assertMsg (lib.elem marker shell.nativeBuildInputs) ''
      crucible: the node template's dev shell must use its pnpm toolchain
    '';
    pkgs.runCommand "crucible-check-node-template" { } "touch $out";

  # `crucible doctor`, run here with the fork first on PATH so it passes. The
  # user build is what `nix run github:kiyors/crucible` starts, so it must say
  # the same thing as the full one, list only its own commands, and point
  # `pin` and `update` at `crucible-full`. A bare `crucible` prints the
  # commands. It runs in a project with every language's files and none of
  # their toolchains, so each language's checks speak up without failing the
  # run.
  crucible-commands =
    pkgs.runCommand "crucible-check-commands"
      {
        nativeBuildInputs = [ crucible.rust.stable ];
      }
      ''
        export HOME=$TMPDIR
        full=${lib.getExe crucible.cli-full}
        slim=${lib.getExe crucible.cli}
        mkdir project && cd project
        echo 3.14 > .python-version
        printf 'module example.com/m\n\ngo 1.26\n' > go.mod
        echo '.{ .name = .m, .minimum_zig_version = "0.15.2" }' > build.zig.zon
        echo '{}' > deno.json
        echo '{"elm-version": "0.19.3"}' > elm.json
        # The nixpkgs-only stacks only speak up when their project files are
        # here; their lines are info, so the doctor run still passes.
        echo '// swift-tools-version: 5.10' > Package.swift
        echo 'elixir 1.17.3-otp-27' > .tool-versions
        echo 'resource "null_resource" "x" {}' > main.tf
        # A bare `crucible` lists the commands and does nothing else.
        ! $slim > help 2>&1
        for cmd in init add doctor; do grep -qE "^  $cmd " help; done
        ! grep -qE '^  (update|pin) ' help
        ! $full > help-full 2>&1
        for cmd in update pin; do grep -qE "^  $cmd " help-full; done
        $full doctor > full
        grep -q 'huacnlee/cargo' full
        # The user build must still carry the Node.js checks,
        grep -q 'VP_HOME' full
        # and the Python, Go, Zig and Deno ones.
        grep -q 'no python3 is on PATH' full
        grep -q 'no go is on PATH' full
        grep -q 'no zig is on PATH' full
        grep -q 'deno.json is here, but no deno is on PATH' full
        grep -q 'elm.json is here, but no elm is on PATH' full
        grep -q 'Swift is nixpkgs-only in crucible' full
        grep -q 'Elixir is nixpkgs-only in crucible' full
        grep -q 'HashiCorp tools are nixpkgs-only in crucible' full
        $slim doctor > slim
        diff full slim
        ! $slim pin rust 1.99 2> missing
        grep -q 'github:kiyors/crucible#crucible-full -- pin rust 1.99' missing
        ! $slim update 2> missing
        grep -q 'github:kiyors/crucible#crucible-full -- update' missing
        touch $out
      '';

  # The package manager checks with fake executables: devEngines as the
  # fallback for packageManager, a range, a second pnpm further down PATH, and
  # a pnpm wrapper that runs on another node than the one on PATH.
  crucible-doctor-package-manager = pkgs.runCommand "crucible-check-doctor-package-manager" { } ''
    export HOME=$TMPDIR
    root=$PWD
    mkdir -p first second other/bin project
    printf '#!${pkgs.runtimeShell}\necho v24.11.0\n' > first/node
    cp first/node other/bin/node
    printf '#!${pkgs.runtimeShell}\n[ "$1" = --version ] && exec echo 10.4.1\nexec "%s" "$@"\n' \
      "$root/other/bin/node" > first/pnpm
    printf '#!${pkgs.runtimeShell}\necho 9.15.0\n' > second/pnpm
    chmod +x first/* second/pnpm other/bin/node
    echo '{"devEngines":{"packageManager":[{"name":"pnpm","version":">=10 <11"}]}}' \
      > project/package.json
    cd project
    PATH=$root/first:$root/second:$PATH ${lib.getExe crucible.cli} doctor > out || true
    cat out
    grep -q 'is pnpm 10.4.1, which matches pnpm@>=10 <11' out
    grep -q 'another pnpm is on PATH: .*/second/pnpm' out
    grep -q 'runs on .*/other/bin/node, not the node on PATH' out
    touch $out
  '';
}
