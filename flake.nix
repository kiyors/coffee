{
  description = "Coffee and Co: language toolchains for Nix, straight from upstream releases: Rust with huacnlee/cargo, Node.js with Vite+, Deno, Elm, Python with uv, Go, Zig, tsrs, LLVM, Lean, the Laravel CLI and arm64-only blaze.";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
  };

  outputs =
    {
      self,
      nixpkgs,
    }:
    let
      forAllSystems = nixpkgs.lib.genAttrs (import ./lib/common/systems.nix);

      # The Nix systems upstream blaze publishes a release binary for
      # (lib/blaze/toolchain.nix `systems`); blaze outputs exist only there.
      blazeSystems = [
        "aarch64-linux"
        "aarch64-darwin"
      ];

      coffee = forAllSystems (system: import ./. { pkgs = nixpkgs.legacyPackages.${system}; });
    in
    {
      packages = forAllSystems (
        system:
        let
          inherit (nixpkgs) lib;
          inherit (coffee.${system})
            rust
            node
            elm
            python
            go
            zig
            tsrs
            laravel
            llvm
            lean
            java
            kotlin
            cli
            cli-full
            ;
        in
        {
          default = rust.stable;
          rust = rust.stable;
          rust-nightly = rust.nightly;
          inherit (rust) cargo;
          node = node.lts;
          node-current = node.current;
          vite-plus = node.lts.vite-plus;
          python = python.latest;
          inherit (python.latest) uv;
          go = go.stable;
          zig = zig.toolchain { };
          tsrs = tsrs.toolchain { };
          laravel = laravel.toolchain { };
          elm = elm.toolchain { };
          llvm = llvm.toolchain { };
          lean = lean.toolchain { };
          java = java.toolchain { };
          kotlin = kotlin.toolchain { };
          coffee = cli;
          coffee-full = cli-full;
        }
        // lib.optionalAttrs (lib.elem system blazeSystems) {
          # blaze, pinned; upstream ships arm64-only binaries.
          blaze = coffee.${system}.blaze.toolchain { };
        }
        // lib.optionalAttrs (rust.forgeSupports rust.stable) {
          # Forge, pinned, wrapped around the stable toolchain. A forge release
          # only backs the rustc releases its archive lists, so a stable bump
          # can leave the package out until forge catches up; `rust.forge`
          # itself throws a clear error for a toolchain the pin does not cover.
          forge = rust.forge { };
        }
      );

      # `nix run github:kiyors/coffee` is the user CLI: `init`, `add`,
      # `doctor`, and the maintenance commands (`clean`, `purge`, `uninstall`,
      # `reap-zombies`, `space`, `up`, `generate-completion`). The maintainer
      # commands `update` and `pin` (plus `up --pins` and the TLS stack) are
      # in `coffee-full`, which CI runs.
      apps = forAllSystems (system: {
        default = {
          type = "app";
          program = nixpkgs.lib.getExe coffee.${system}.cli;
          meta.description = "the coffee CLI: `init`, `add`, `doctor`, and maintenance commands";
        };
      });

      lib =
        (forAllSystems (system: {
          inherit (coffee.${system}) toolchain;
          # Evaluated Home Manager option tree for LSP tooling (for example,
          # nixd) without requiring a full Home Manager configuration.
          options =
            let
              eval = nixpkgs.lib.evalModules {
                modules = [
                  self.homeManagerModules.default
                  {
                    _module.args.pkgs = nixpkgs.legacyPackages.${system};
                    _module.check = false;
                    home.homeDirectory = "/tmp";
                    home.sessionVariables = { };
                  }
                ];
              };
            in
            eval.options;
          rust = {
            inherit (coffee.${system}.rust)
              toolchain
              fromToolchainFile
              defaultComponents
              forge
              forgeSupports
              ;
          };
          node = {
            inherit (coffee.${system}.node) toolchain fromPackageJson;
          };
          # Deno 2 is the line with a pin today, so `toolchain { }` and
          # `toolchain { version = "2"; }` give the same release.
          deno = {
            inherit (coffee.${system}.deno) toolchain;
          };
          python = {
            inherit (coffee.${system}.python) toolchain fromPythonVersion fromPyprojectToml;
          };
          go = {
            inherit (coffee.${system}.go) toolchain fromGoMod;
          };
          zig = {
            inherit (coffee.${system}.zig) toolchain fromBuildZigZon;
          };
          tsrs = {
            inherit (coffee.${system}.tsrs) toolchain;
          };
          laravel = {
            inherit (coffee.${system}.laravel) toolchain;
          };
          llvm = {
            inherit (coffee.${system}.llvm) toolchain;
          };
          lean = {
            inherit (coffee.${system}.lean) toolchain;
          };
          java = {
            inherit (coffee.${system}.java) toolchain;
          };
          kotlin = {
            inherit (coffee.${system}.kotlin) toolchain;
          };
          # Android SDK archives are pinned from Google's repository2-3.xml
          # (x86_64-linux and aarch64-darwin only; requires acceptLicense = true).
          android = {
            inherit (coffee.${system}.android) toolchain systems;
          };
          # blaze publishes arm64-only binaries; `toolchain` throws with a
          # clear message on other systems.
          blaze = {
            inherit (coffee.${system}.blaze) toolchain systems;
          };
          elm = {
            inherit (coffee.${system}.elm) toolchain fromElmJson;
          };
        }))
        // {
          systems = import ./lib/common/systems.nix;
          inherit forAllSystems;
        };

      checks = forAllSystems (
        system:
        import ./tests {
          pkgs = nixpkgs.legacyPackages.${system};
          coffee = coffee.${system};
          options = self.lib.${system}.options;
        }
      );

      overlays.default = import ./overlay.nix;

      homeManagerModules.default = import ./modules/home-manager.nix { inherit self; };

      templates = import ./templates.nix;
    };
}
