{
  description = "Development environment for Coffee and Co";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    flake-parts.url = "github:hercules-ci/flake-parts";

    git-hooks = {
      url = "github:cachix/git-hooks.nix";
      inputs.nixpkgs.follows = "nixpkgs";
    };

    treefmt-nix = {
      url = "github:numtide/treefmt-nix";
      inputs.nixpkgs.follows = "nixpkgs";
    };

    # The main flake deliberately has no Home Manager input. Its module still
    # needs a check, so this dev flake owns the only one that evaluates it.
    coffee = {
      url = "path:..";
      inputs.nixpkgs.follows = "nixpkgs";
    };

    home-manager = {
      url = "github:nix-community/home-manager";
      inputs.nixpkgs.follows = "nixpkgs";
    };
  };

  outputs =
    inputs@{ flake-parts, ... }:
    flake-parts.lib.mkFlake { inherit inputs; } {
      imports = [
        inputs.treefmt-nix.flakeModule
        inputs.git-hooks.flakeModule
      ];

      # nixpkgs 26.11 dropped x86_64-darwin, so this flake cannot evaluate
      # checks for it. Keep this list in step with lib/common/systems.nix.
      systems = [
        "x86_64-linux"
        "aarch64-linux"
        "aarch64-darwin"
      ];

      perSystem =
        {
          config,
          pkgs,
          lib,
          system,
          ...
        }:
        {
          treefmt = {
            # treefmt's own detection asks git for the top level. The default,
            # `.git/config`, only exists in the main checkout: from a linked
            # worktree, where `.git` is a file, it resolved to the main checkout
            # and formatted that tree instead of the one treefmt ran in.
            projectRootFile = null;
            programs = {
              nixfmt.enable = true;
              deadnix.enable = true;
              statix.enable = true;
              typos.enable = true;
              oxfmt.enable = true;
              rustfmt.enable = true;
            };
            # treefmt-nix does not ship a tombi module yet; run it offline so
            # sandboxed checks never fetch schemastore, and supply the repo's
            # tombi.toml for isolated checks where dev/ is the git root.
            settings.formatter.tombi = {
              command = pkgs.writeShellApplication {
                name = "tombi-format";
                runtimeInputs = [ pkgs.tombi ];
                text = ''
                  export XDG_CONFIG_HOME="${
                    pkgs.linkFarm "tombi-config" [
                      {
                        name = "tombi/config.toml";
                        path = ../tombi.toml;
                      }
                    ]
                  }"
                  exec tombi format --offline "$@"
                '';
              };
              options = [ ];
              includes = [ "*.toml" ];
              excludes = [
                "crates/*/tests/fixtures/*.toml"
                "crates/*/tests/fixtures/**/*.toml"
                "tests/python/**/*.toml"
                "tests/rust/channel-*.toml"
                "tests/rust/rust-toolchain*.toml"
              ];
            };
            # treefmt-nix defaults rustfmt to edition 2024, but the CLI workspace
            # is 2021: the two editions sort imports differently, so `nix fmt`
            # and `cargo fmt` would keep undoing each other.
            programs.rustfmt.edition = "2021";
            # Written by `coffee update`; reformatting them would churn every update.
            settings.global.excludes = [
              "data/**/*.json"
              # Armored key data is base64: a "typo fix" silently corrupts it.
              "data/node/release-keys.asc"
              "data/rust/forge-allowed-signers"
              # Exact expected output of the trimmer, and a GPG signature.
              "crates/*/tests/fixtures/*.json"
              "crates/*/tests/fixtures/*.sig"
              "crates/*/tests/fixtures/shasums-*.txt"
            ];
          };

          pre-commit.settings = {
            src = ./..;
            package = pkgs.prek;
            hooks = {
              treefmt = {
                enable = true;
                package = config.treefmt.build.wrapper;
              };
              gitleaks = {
                enable = true;
                name = "gitleaks";
                entry = "${pkgs.gitleaks}/bin/gitleaks git --pre-commit --staged --redact --config ${./..}/.gitleaks.toml";
                language = "system";
                pass_filenames = false;
              };
            };
          };

          checks = {
            # The main flake must keep nixpkgs as its only input, so this is
            # where the Home Manager module's user-visible options are checked.
            home-manager-module =
              let
                # Home Manager installs whatever toolchain `package` names.
                # Give it a pinned pnpm so the check below also proves the
                # short pnpm aliases reach a Home Manager session.
                nodeWithPnpm = inputs.coffee.lib.${system}.node.toolchain {
                  vitePlus = false;
                  packageManager = "pnpm@12";
                };
                hm = inputs.home-manager.lib.homeManagerConfiguration {
                  inherit pkgs;
                  modules = [
                    inputs.coffee.homeManagerModules.default
                    {
                      home.username = "tester";
                      home.homeDirectory = "/home/tester";
                      home.stateVersion = "25.11";
                      home.sessionVariables = {
                        VP_HOME = "/home/tester/.local/share/vite-plus";
                        VP_ENV_FORBIDDEN = "0";
                        NODE_PATH = "/opt/node";
                        RUST_SRC_PATH = "/opt/rust-src";
                        UV_PYTHON_DOWNLOADS = "automatic";
                        GOTOOLCHAIN = "auto";
                      };
                      programs.coffee.cli.enable = true;
                      programs.coffee.rust = {
                        enable = true;
                        settings.net.git-fetch-with-cli = true;
                        gc.max-size = "auto";
                      };
                      programs.coffee.node = {
                        enable = true;
                        vitePlus = false;
                        packageManager = "pnpm@12";
                        npmPrefix = ".npm-global";
                        pnpmHome = ".local/share/pnpm";
                        pnpmSettings.storeDir = "/home/tester/.local/share/pnpm/store";
                      };
                      programs.coffee.python = {
                        enable = true;
                        extraPackages = [ pkgs.hello ];
                        uvSettings.link-mode = "copy";
                      };
                      programs.coffee.go = {
                        enable = true;
                        extraPackages = [ pkgs.gopls ];
                      };
                      programs.coffee.zig = {
                        enable = true;
                      };
                      programs.coffee.deno = {
                        enable = true;
                      };
                      programs.coffee.tsrs = {
                        enable = true;
                        extraPackages = [ pkgs.jq ];
                      };
                      programs.coffee.blaze = {
                        # blaze ships arm64-only binaries.
                        enable = lib.elem system inputs.coffee.lib.${system}.blaze.systems;
                        extraPackages = [ pkgs.clang ];
                      };
                      programs.coffee.forge = {
                        enable = inputs.coffee.lib.${system}.rust.forgeSupports inputs.coffee.packages.${system}.rust;
                        turbo = true;
                        store.maxSize = "20G";
                        store.incrMaxSize = "512M";
                      };
                      programs.coffee.elm = {
                        enable = true;
                        extraPackages = [ pkgs.elm2nix ];
                      };
                      programs.coffee.llvm = {
                        enable = true;
                        extraPackages = [ pkgs.cmake ];
                      };
                      programs.coffee.lean = {
                        enable = true;
                        extraPackages = [ pkgs.jq ];
                      };
                    }
                  ];
                };
              in
              assert hm.config.home.sessionVariables.CARGO_HOME == "/home/tester/.cargo";
              assert hm.config.home.sessionVariables.NPM_CONFIG_PREFIX == "/home/tester/.npm-global";
              assert hm.config.home.sessionVariables.PNPM_HOME == "/home/tester/.local/share/pnpm";
              assert lib.elem "/home/tester/.local/share/pnpm/bin" hm.config.home.sessionPath;
              assert lib.any (
                package: package == inputs.coffee.packages.${system}.coffee
              ) hm.config.home.packages;
              assert lib.any (package: package == inputs.coffee.packages.${system}.rust) hm.config.home.packages;
              assert lib.any (package: package == nodeWithPnpm) hm.config.home.packages;
              assert lib.any (
                package: package == inputs.coffee.packages.${system}.python
              ) hm.config.home.packages;
              assert lib.elem pkgs.hello hm.config.home.packages;
              assert lib.elem "/home/tester/.local/bin" hm.config.home.sessionPath;
              assert hm.config.home.sessionVariables.GOPATH == "/home/tester/go";
              assert lib.elem "/home/tester/go/bin" hm.config.home.sessionPath;
              assert lib.any (package: package == inputs.coffee.packages.${system}.go) hm.config.home.packages;
              assert lib.elem pkgs.gopls hm.config.home.packages;
              assert lib.any (warning: builtins.match ".*GOTOOLCHAIN=auto.*" warning != null) hm.config.warnings;
              assert lib.any (package: package == inputs.coffee.packages.${system}.zig) hm.config.home.packages;
              assert lib.any (
                package: package == inputs.coffee.lib.${system}.deno.toolchain { }
              ) hm.config.home.packages;
              assert lib.any (package: package == inputs.coffee.packages.${system}.tsrs) hm.config.home.packages;
              assert lib.elem pkgs.jq hm.config.home.packages;
              assert (
                system == "x86_64-linux"
                || lib.any (package: package == inputs.coffee.packages.${system}.blaze) hm.config.home.packages
              );
              assert (system == "x86_64-linux" || lib.elem pkgs.clang hm.config.home.packages);
              assert (
                !(inputs.coffee.lib.${system}.rust.forgeSupports inputs.coffee.packages.${system}.rust)
                || (
                  lib.any (package: package == inputs.coffee.packages.${system}.forge) hm.config.home.packages
                  && hm.config.home.sessionVariables.FORGE_HOME == "/home/tester/.forge"
                  && hm.config.home.sessionVariables.FORGE_TURBO == "1"
                  && hm.config.programs.coffee.forge.settings.store.max_size == "20G"
                  && hm.config.programs.coffee.forge.settings.store.incr_max_size == "512M"
                  && hm.config.home.activation ? coffeeForgeConfig
                  && lib.any (warning: builtins.match ".*build\\.gc.*" warning != null) hm.config.warnings
                )
              );
              assert lib.any (package: package == inputs.coffee.packages.${system}.elm) hm.config.home.packages;
              assert lib.elem pkgs.elm2nix hm.config.home.packages;
              assert lib.any (package: package == inputs.coffee.packages.${system}.llvm) hm.config.home.packages;
              assert lib.elem pkgs.cmake hm.config.home.packages;
              assert lib.any (package: package == inputs.coffee.packages.${system}.lean) hm.config.home.packages;
              assert lib.elem pkgs.jq hm.config.home.packages;
              assert hm.config.home.file.".cargo/config.toml".source != null;
              assert hm.config.programs.coffee.rust.tombi;
              assert hm.config.programs.coffee.rust.package.tombi != null;
              assert hm.config.xdg.configFile."pnpm/config.yaml".source != null;
              assert hm.config.xdg.configFile."uv/uv.toml".source != null;
              assert hm.config.home.activation ? coffeeDirs;
              assert lib.any (warning: builtins.match ".*VP_HOME.*" warning != null) hm.config.warnings;
              assert lib.any (warning: builtins.match ".*VP_ENV_FORBIDDEN.*" warning != null) hm.config.warnings;
              assert lib.any (warning: builtins.match ".*NODE_PATH.*" warning != null) hm.config.warnings;
              assert lib.any (warning: builtins.match ".*RUST_SRC_PATH.*" warning != null) hm.config.warnings;
              assert lib.any (warning: builtins.match ".*UV_PYTHON.*" warning != null) hm.config.warnings;
              pkgs.runCommand "coffee-home-manager-check" { } ''
                export PATH=${nodeWithPnpm}/bin:$PATH
                export HOME=$TMPDIR
                test "$(pn --version)" = "$(pnpm --version)"
                pnx --help | grep -q 'Usage: pnpm dlx'
                pnpx --help | grep -q 'Usage: pnpm dlx'
                touch $out
              '';
          };

          packages = {
            inherit (pkgs) tombi typos typos-lsp;
          };

          devShells.default = pkgs.mkShellNoCC {
            inherit (config.pre-commit) shellHook;
            packages = [
              config.packages.tombi
              config.packages.typos
              config.packages.typos-lsp
              # Validate the workflows and the Linux-from-macOS script.
              pkgs.actionlint
              pkgs.gitleaks
              pkgs.shellcheck
            ];
          };
        };
    };
}
