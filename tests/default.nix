# The flake's checks, one set per language.
{
  pkgs,
  coffee,
  options,
}:
let
  inherit (pkgs) lib;
in
import ./rust { inherit pkgs coffee; }
// import ./node { inherit pkgs coffee; }
// import ./init.nix { inherit pkgs coffee; }
// import ./deno { inherit pkgs coffee; }
// import ./elm { inherit pkgs coffee; }
// import ./python { inherit pkgs coffee; }
// import ./go { inherit pkgs coffee; }
// import ./zig { inherit pkgs coffee; }
// import ./tsrs { inherit pkgs coffee; }
// import ./laravel { inherit pkgs coffee; }
// import ./llvm { inherit pkgs coffee; }
// import ./lean { inherit pkgs coffee; }
// import ./java { inherit pkgs coffee; }
// import ./kotlin { inherit pkgs coffee; }
// import ./android { inherit pkgs coffee; }
// import ./toolchain.nix { inherit pkgs coffee; }
// lib.optionalAttrs (lib.elem pkgs.stdenv.hostPlatform.system coffee.blaze.systems) (
  import ./blaze { inherit pkgs coffee; }
)
// {
  # Verify the standalone Home Manager options tree used by LSP tooling
  # (such as nixd) evaluates and keeps `rust.channel` constrained as an enum.
  options-schema =
    let
      coffeeOpts = options.programs.coffee;
      expected = [
        "blaze"
        "cli"
        "deno"
        "elm"
        "forge"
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
      channelType = coffeeOpts.rust.channel.type.description;
    in
    assert builtins.all (name: coffeeOpts ? ${name}) expected;
    assert channelType == ''one of "stable", "beta", "nightly"'';
    pkgs.runCommand "coffee-check-options-schema" { } "touch $out";

  # Built and unit-tested by the stable toolchain's rustPlatform, with and
  # without the `net` feature.
  coffee = coffee.cli;
  coffee-full = coffee.cli-full;

  # `cargo clippy --workspace --all-targets` with every warning an error.
  # It reuses the CLI package's vendored dependencies, since the sandbox
  # cannot download crates, and its stock toolchain, which carries clippy.
  coffee-clippy = coffee.cli-full.overrideAttrs {
    pname = "coffee-clippy";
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
            coffee: the node template's dev shell must request a pinned pnpm package manager
          '';
        marker;
      stubCoffee = coffee // {
        node = coffee.node // {
          toolchain = nodeToolchain;
        };
      };
      outputs = (import ../templates/node/flake.nix).outputs {
        coffee = {
          lib = {
            forAllSystems = lib.genAttrs [ system ];
            ${system} = {
              toolchain = import ../lib/common/toolchain.nix {
                inherit pkgs;
                coffee = stubCoffee;
              };
            };
          };
        };
      };
      shell = outputs.devShells.${system}.default;
    in
    assert lib.assertMsg (lib.elem marker shell.nativeBuildInputs) ''
      coffee: the node template's dev shell must use its pnpm toolchain
    '';
    pkgs.runCommand "coffee-check-node-template" { } "touch $out";

  # `coffee doctor`, run here with the fork first on PATH so it passes. The
  # user build is what `nix run github:kiyors/coffee` starts, so it must say
  # the same thing as the full one, list only its own commands, and point
  # `pin` and `update` at `coffee-full`. A bare `coffee` prints the
  # commands. It runs in a project with every language's files and none of
  # their toolchains, so each language's checks speak up without failing the
  # run.
  coffee-commands =
    pkgs.runCommand "coffee-check-commands"
      {
        nativeBuildInputs = [ coffee.rust.stable ];
      }
      ''
        export HOME=$TMPDIR
        full=${lib.getExe coffee.cli-full}
        slim=${lib.getExe coffee.cli}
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
        # A bare `coffee` lists the commands and does nothing else.
        ! $slim > help 2>&1
        for cmd in init add doctor agent-doctor; do grep -qE "^  $cmd " help; done
        ! grep -qE '^  (update|pin) ' help
        ! $full > help-full 2>&1
        for cmd in update pin; do grep -qE "^  $cmd " help-full; done
        # Exercise the shipped clap tree and registry without scanning the builder.
        mkdir usage
        truncate -s 2M usage/example
        for cli in "$slim" "$full"; do
          "$cli" analyze --quiet usage > quiet
          if grep -q 'usage/example' quiet; then exit 1; fi
          "$cli" analyze --top 0 usage > volumes
          if grep -qE 'Nothing above|usage/example' volumes; then exit 1; fi
          "$cli" analyze usage > rows
          grep -q 'usage/example' rows
          if "$cli" analyze usage/example; then exit 1; fi
          "$cli" clean --help > clean-help
          grep -q -- '--dry-run' clean-help
          grep -q 'without a review prompt' clean-help
          grep -q 'project purge picker' clean-help
          for flag in --only --skip --user-only --no-direnv; do
            grep -q -- "$flag" clean-help
          done
          grep -q 'system' clean-help
          "$cli" clean all --skip nix,system,tools,purge --help > /dev/null
          "$cli" clean --only nix --help > /dev/null
          "$cli" clean tools --help > /dev/null
          "$cli" clean system --help > /dev/null
          "$cli" purge --help > purge-help
          grep -q 'Select project artifacts interactively' purge-help
          grep -q 'interactive picker' purge-help
          "$cli" purge --list-targets > targets
          grep -q '^node_modules ' targets
          "$cli" uninstall --help > uninstall-help
          grep -q -- '--keep-data' uninstall-help
          "$cli" agent-doctor --help > agent-doctor-help
          grep -q -- '--strict' agent-doctor-help
          grep -q -- '--quiet' agent-doctor-help
          "$cli" generate-completion bash > completion
          for subcommand in clean purge uninstall agent-doctor; do
            grep -q "$subcommand" completion
          done
        done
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
        grep -q 'Swift is nixpkgs-only in coffee' full
        grep -q 'Elixir is nixpkgs-only in coffee' full
        grep -q 'HashiCorp tools are nixpkgs-only in coffee' full
        $slim doctor > slim
        diff full slim
        ! $slim pin rust 1.99 2> missing
        grep -q 'github:kiyors/coffee#coffee-full -- pin rust 1.99' missing
        ! $slim update 2> missing
        grep -q 'github:kiyors/coffee#coffee-full -- update' missing
        touch $out
      '';

  # The package manager checks with fake executables: devEngines as the
  # fallback for packageManager, a range, a second pnpm further down PATH, and
  # a pnpm wrapper that runs on another node than the one on PATH.
  coffee-doctor-package-manager = pkgs.runCommand "coffee-check-doctor-package-manager" { } ''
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
    PATH=$root/first:$root/second:$PATH ${lib.getExe coffee.cli} doctor > out || true
    cat out
    grep -q 'is pnpm 10.4.1, which matches pnpm@>=10 <11' out
    grep -q 'another pnpm is on PATH: .*/second/pnpm' out
    grep -q 'runs on .*/other/bin/node, not the node on PATH' out
    # An otherwise valid version is unusable when the probe overflows stderr.
    printf '#!${pkgs.runtimeShell}\necho 10.4.1\nhead -c 262145 /dev/zero >&2\n' > "$root/first/pnpm"
    PATH=$root/first:$root/second:$PATH ${lib.getExe coffee.cli} doctor --toolchains > noisy || true
    grep -q 'pnpm.*probe output exceeded' noisy
    if grep -q 'which matches pnpm' noisy; then exit 1; fi
    touch $out
  '';
}
