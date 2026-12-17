{
  description = "Development environment for crucible";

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
    crucible = {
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
              taplo.enable = true;
            };
            # treefmt-nix defaults rustfmt to edition 2024, but the CLI workspace
            # is 2021: the two editions sort imports differently, so `nix fmt`
            # and `cargo fmt` would keep undoing each other.
            programs.rustfmt.edition = "2021";
            # Written by `crucible update`; reformatting them would churn every update.
            settings.global.excludes = [
              "data/**/*.json"
              # Armored key data is base64: a "typo fix" silently corrupts it.
              "data/node/release-keys.asc"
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
                nodeWithPnpm = inputs.crucible.lib.${system}.node.toolchain {
                  vitePlus = false;
                  packageManager = "pnpm@12";
                };
                hm = inputs.home-manager.lib.homeManagerConfiguration {
                  inherit pkgs;
                  modules = [
                    inputs.crucible.homeManagerModules.default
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
                      programs.crucible.cli.enable = true;
                      programs.crucible.rust = {
                        enable = true;
                        settings.net.git-fetch-with-cli = true;
                        gc.max-size = "auto";
                      };
                      programs.crucible.node = {
                        enable = true;
                        vitePlus = false;
                        packageManager = "pnpm@12";
                        npmPrefix = ".npm-global";
                        pnpmHome = ".local/share/pnpm";
                        pnpmSettings.storeDir = "/home/tester/.local/share/pnpm/store";
                      };
                      programs.crucible.python = {
                        enable = true;
                        extraPackages = [ pkgs.hello ];
                        uvSettings.link-mode = "copy";
                      };
                      programs.crucible.go = {
                        enable = true;
                        extraPackages = [ pkgs.gopls ];
                      };
                      programs.crucible.zig = {
                        enable = true;
                      };
                      programs.crucible.deno = {
                        enable = true;
                      };
                      programs.crucible.tsrs = {
                        enable = true;
                        extraPackages = [ pkgs.jq ];
                      };
                      programs.crucible.blaze = {
                        # blaze ships arm64-only binaries.
                        enable = lib.elem system inputs.crucible.lib.${system}.blaze.systems;
                        extraPackages = [ pkgs.clang ];
                      };
                      programs.crucible.elm = {
                        enable = true;
                        extraPackages = [ pkgs.elm2nix ];
                      };
                      programs.crucible.llvm = {
                        enable = true;
                        extraPackages = [ pkgs.cmake ];
                      };
                      programs.crucible.lean = {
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
                package: package == inputs.crucible.packages.${system}.crucible
              ) hm.config.home.packages;
              assert lib.any (
                package: package == inputs.crucible.packages.${system}.rust
              ) hm.config.home.packages;
              assert lib.any (package: package == nodeWithPnpm) hm.config.home.packages;
              assert lib.any (
                package: package == inputs.crucible.packages.${system}.python
              ) hm.config.home.packages;
              assert lib.elem pkgs.hello hm.config.home.packages;
              assert lib.elem "/home/tester/.local/bin" hm.config.home.sessionPath;
              assert hm.config.home.sessionVariables.GOPATH == "/home/tester/go";
              assert lib.elem "/home/tester/go/bin" hm.config.home.sessionPath;
              assert lib.any (package: package == inputs.crucible.packages.${system}.go) hm.config.home.packages;
              assert lib.elem pkgs.gopls hm.config.home.packages;
              assert lib.any (warning: builtins.match ".*GOTOOLCHAIN=auto.*" warning != null) hm.config.warnings;
              assert lib.any (package: package == inputs.crucible.packages.${system}.zig) hm.config.home.packages;
              assert lib.any (
                package: package == inputs.crucible.lib.${system}.deno.toolchain { }
              ) hm.config.home.packages;
              assert lib.any (
                package: package == inputs.crucible.packages.${system}.tsrs
              ) hm.config.home.packages;
              assert lib.elem pkgs.jq hm.config.home.packages;
              assert (
                system == "x86_64-linux"
                || lib.any (package: package == inputs.crucible.packages.${system}.blaze) hm.config.home.packages
              );
              assert (system == "x86_64-linux" || lib.elem pkgs.clang hm.config.home.packages);
              assert lib.any (package: package == inputs.crucible.packages.${system}.elm) hm.config.home.packages;
              assert lib.elem pkgs.elm2nix hm.config.home.packages;
              assert lib.any (
                package: package == inputs.crucible.packages.${system}.llvm
              ) hm.config.home.packages;
              assert lib.elem pkgs.cmake hm.config.home.packages;
              assert lib.any (
                package: package == inputs.crucible.packages.${system}.lean
              ) hm.config.home.packages;
              assert lib.elem pkgs.jq hm.config.home.packages;
              assert hm.config.home.file.".cargo/config.toml".source != null;
              assert hm.config.xdg.configFile."pnpm/config.yaml".source != null;
              assert hm.config.xdg.configFile."uv/uv.toml".source != null;
              assert hm.config.home.activation ? crucibleDirs;
              assert lib.any (warning: builtins.match ".*VP_HOME.*" warning != null) hm.config.warnings;
              assert lib.any (warning: builtins.match ".*VP_ENV_FORBIDDEN.*" warning != null) hm.config.warnings;
              assert lib.any (warning: builtins.match ".*NODE_PATH.*" warning != null) hm.config.warnings;
              assert lib.any (warning: builtins.match ".*RUST_SRC_PATH.*" warning != null) hm.config.warnings;
              assert lib.any (warning: builtins.match ".*UV_PYTHON.*" warning != null) hm.config.warnings;
              pkgs.runCommand "crucible-home-manager-check" { } ''
                export PATH=${nodeWithPnpm}/bin:$PATH
                export HOME=$TMPDIR
                test "$(pn --version)" = "$(pnpm --version)"
                pnx --help | grep -q 'Usage: pnpm dlx'
                pnpx --help | grep -q 'Usage: pnpm dlx'
                touch $out
              '';
          };

          packages = {
            inherit (pkgs) taplo typos typos-lsp;
          };

          devShells.default = pkgs.mkShellNoCC {
            inherit (config.pre-commit) shellHook;
            packages = [
              config.packages.taplo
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
