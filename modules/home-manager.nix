{ self }:
{
  config,
  lib,
  pkgs,
  ...
}:
let
  inherit (lib)
    literalExpression
    mkEnableOption
    mkIf
    mkMerge
    mkOption
    optional
    optionalAttrs
    types
    ;

  inherit (pkgs.stdenv.hostPlatform) system;
  coffeeLib = self.lib.${system};
  homeDir = config.home.homeDirectory;
  sessionVariables = config.home.sessionVariables;

  tomlFormat = pkgs.formats.toml { };
  yamlFormat = pkgs.formats.yaml { };

  # Accept both `$HOME`-relative strings (".cargo", ".local/share/pnpm") and
  # absolute paths ("${config.xdg.dataHome}/pnpm").
  resolveHomePath = p: if lib.hasPrefix "/" p then p else "${homeDir}/${p}";

  rustCfg = config.programs.coffee.rust;
  nodeCfg = config.programs.coffee.node;
  pythonCfg = config.programs.coffee.python;
  goCfg = config.programs.coffee.go;
  tsrsCfg = config.programs.coffee.tsrs;
  blazeCfg = config.programs.coffee.blaze;
  forgeCfg = config.programs.coffee.forge;
  cliCfg = config.programs.coffee.cli;

  cargoHome = resolveHomePath rustCfg.cargoHomeDir;
  forgeHome = resolveHomePath forgeCfg.homeDir;
  cargoHomeRel =
    if !lib.hasPrefix "/" rustCfg.cargoHomeDir then
      rustCfg.cargoHomeDir
    else if lib.hasPrefix "${homeDir}/" cargoHome then
      lib.removePrefix "${homeDir}/" cargoHome
    else
      null;

  # Toolchains that install `{ package } ++ extraPackages` onto PATH and
  # forward `version` to `coffee.lib.${system}.<name>.toolchain`.
  simpleTools = {
    zig = {
      enable = "a Zig toolchain from ziglang.org";
      versionExample = "0.15";
      example = ''coffee.lib.''${system}.zig.toolchain { version = "0.15"; }'';
      description = ''
        The toolchain to install: built from {option}`programs.coffee.zig.version`
        by default, or any package with a `zig` executable.
      '';
      extraExample = "[ pkgs.zls ]";
      extraDescription = ''
        Other tools installed next to the toolchain. nixpkgs' `zls`, the Zig
        Language Server, is built against nixpkgs' zig and does not track
        coffee's pins, so it is not wired in by the toolchain itself.
      '';
    };

    deno = {
      enable = "a Deno toolchain from denoland/deno";
      versionExample = "2";
      example = ''coffee.lib.''${system}.deno.toolchain { version = "2"; }'';
      description = ''
        The toolchain to install: built from {option}`programs.coffee.deno.version`
        by default, or any package with a `deno` executable.
      '';
      extraDescription = "Other tools installed next to the Deno toolchain.";
    };

    elm = {
      enable = "an Elm toolchain from the signed npm @elm_binaries packages";
      versionExample = "0.19.3";
      example = ''
        coffee.lib.''${system}.elm.toolchain {
          version = "0.19.3";
        }
      '';
      description = ''
        The toolchain to install: built from {option}`programs.coffee.elm.version`
        by default (the newest pinned compiler), or any package with a `bin/elm`. A
        project whose `elm.json` names another compiler gets its own dev shell built
        with `fromElmJson`; this one is for checks outside such projects and for editors.
      '';
      extraExample = "[ pkgs.elm2nix ]";
      extraDescription = ''
        Other tools installed next to the toolchain. nixpkgs' `elm2nix` belongs here;
        it is an app-level generator, not part of the pinned compiler.
      '';
    };

    laravel = {
      enable = "the Laravel CLI (laravel/cli) for PHP, Rust, and Go Laravel apps";
      versionExample = "0.5";
      example = "coffee.lib.\${system}.laravel.toolchain { }";
      description = ''
        The Laravel CLI to install (`laravel new`, `laravel dev`, and `laravel <command>`
        for PHP, Rust, and Go applications).
      '';
      extraExample = "[ pkgs.php pkgs.phpPackages.composer ]";
      extraDescription = ''
        Other tools installed next to the Laravel CLI, such as PHP and Composer
        for PHP Laravel applications.
      '';
    };

    llvm = {
      enable = "an official LLVM toolchain (clang, lld, lldb and the LLVM tools)";
      versionExample = "23.1";
      example = ''
        coffee.lib.''${system}.llvm.toolchain { version = "23.1"; }
      '';
      description = ''
        The toolchain to install: built from {option}`programs.coffee.llvm.version`
        by default (the newest pinned LLVM release with a build for this system), or
        any package with a `bin/clang`. `latest` and a line skip releases upstream did
        not build for the current system; an exact release that has no build fails at
        evaluation time.
      '';
      extraExample = "[ pkgs.cmake pkgs.ninja ]";
      extraDescription = ''
        Other tools installed next to the toolchain, such as CMake and Ninja for
        C/C++ projects. A second clang here shadows the toolchain's.
      '';
    };

    lean = {
      enable = "a Lean 4 toolchain from lean-lang.org";
      versionExample = "4.37";
      example = ''
        coffee.lib.''${system}.lean.toolchain { version = "4.37"; }
      '';
      description = ''
        The toolchain to install: built from {option}`programs.coffee.lean.version`
        by default (the newest pinned Lean release), or any package with a `bin/lean`.
        It includes `lake` and `leanc`, the bundled clang/LLVM tools and the Lean
        library tree. `latest` and a line skip releases upstream did not build for the
        current system; an exact release that has no build fails at evaluation time.
      '';
      extraDescription = ''
        Other tools installed next to the toolchain, such as a Lean language server
        built against this release. A second Lean here shadows the toolchain's.
      '';
    };
  };

  simpleOption =
    name: spec:
    let
      toolCfg = config.programs.coffee.${name};
      args = optionalAttrs (toolCfg.version != null) { inherit (toolCfg) version; };
    in
    {
      enable = mkEnableOption spec.enable;

      version = mkOption {
        type = types.nullOr types.str;
        default = null;
        example = spec.versionExample;
        description = ''
          Release version or line passed to `coffee.lib.''${system}.${name}.toolchain`.
          `null` selects the default pinned release. Ignored when `package` is set
          explicitly.
        '';
      };

      package = mkOption {
        type = types.package;
        default = coffeeLib.${name}.toolchain args;
        defaultText = literalExpression "coffee.packages.\${system}.${name}";
        example = literalExpression spec.example;
        inherit (spec) description;
      };

      extraPackages = mkOption (
        {
          type = types.listOf types.package;
          default = [ ];
          description = spec.extraDescription;
        }
        // optionalAttrs (spec ? extraExample) {
          example = literalExpression spec.extraExample;
        }
      );
    };

  ensureDirs =
    optional (nodeCfg.enable && nodeCfg.npmPrefix != null) ''
      $DRY_RUN_CMD mkdir -p ${lib.escapeShellArg "${resolveHomePath nodeCfg.npmPrefix}/bin"} \
        ${lib.escapeShellArg "${resolveHomePath nodeCfg.npmPrefix}/lib"}
    ''
    ++ optional (nodeCfg.enable && nodeCfg.pnpmHome != null) ''
      $DRY_RUN_CMD mkdir -p ${lib.escapeShellArg "${resolveHomePath nodeCfg.pnpmHome}/bin"}
    ''
    ++ optional (goCfg.enable && goCfg.goPath != null) ''
      $DRY_RUN_CMD mkdir -p ${lib.escapeShellArg "${resolveHomePath goCfg.goPath}/bin"}
    '';
in
{
  options.programs.coffee = (lib.mapAttrs simpleOption simpleTools) // {
    cli = {
      enable = mkEnableOption "the coffee CLI with init, add, doctor and machine maintenance";

      package = mkOption {
        type = types.package;
        default = self.packages.${system}.coffee;
        defaultText = literalExpression "coffee.packages.\${system}.coffee";
        description = ''
          The coffee CLI package to install. The default includes `coffee clean`,
          `coffee purge`, macOS `coffee uninstall`, and `coffee analyze` (alias: `analyse`).
          `co clean` starts cleaning safe scopes immediately without a review prompt.
          Preview with `co clean -n`. By default it prunes Nix generations
          (keeping the selected and newest), GC roots and the store, cleans caches,
          stale temporary files and project clutter, runs eligible package manager
          cleanup, cleans privileged macOS system caches, logs, diagnostics and old
          installers (using sudo; previews fall back to a local read-only scan),
          empties Trash, cleans personal media/staging folders (`media`), and moves
          reviewed macOS leftovers to Trash. Trash and Media prompt separately for
          typed `yes` when non-empty. Use `--only <SCOPE>` (or positional scopes) to
          run specific scopes, `--skip <SCOPE>` (e.g. `nix`, `system`, `tools`,
          `trash`, `media`, `purge`) to omit defaults, or `--user-only` to skip
          system cleanup and privileged Nix changes. The animated line shows the
          current task. A full interactive clean ends with the `co purge` picker
          when artifacts qualify. Skip it with `--skip purge`. Scoped, unattended,
          quiet, JSON and dry runs skip the picker. Nothing starts selected. Choose
          artifacts with Space, press Enter, then Y to delete permanently. The picker
          defaults to a minimum age of one hour. The default for `purge --yes` and
          `purge -n` is seven days. Set `--min-age` or `[purge].min_age` to override
          either. `coffee analyze` opens an interactive disk explorer with a 10–12
          line live scanning view; use `coffee analyze --quiet` for low-space
          warnings without a directory scan. `coffee doctor` limits each external
          probe to five seconds and 256 KiB per output stream. Enabling this option
          installs the commands without scheduling or running cleanup.
        '';
      };
    };

    rust = {
      enable = mkEnableOption "a Rust toolchain whose cargo is huacnlee/cargo";

      channel = mkOption {
        type = types.enum [
          "stable"
          "beta"
          "nightly"
        ];
        default = "stable";
        example = "nightly";
        description = ''
          Pinned Rust channel ("stable", "beta", or "nightly") passed to
          `coffee.lib.''${system}.rust.toolchain`. Ignored when `package` is
          set explicitly.
        '';
      };

      components = mkOption {
        type = types.nullOr (types.listOf types.str);
        default = null;
        example = [
          "rustc"
          "rust-std"
          "rust-src"
          "rustfmt"
        ];
        description = ''
          Rustup component names to install instead of `defaultComponents`. `null`
          uses coffee's default component set. Ignored when `package` is set
          explicitly.
        '';
      };

      targets = mkOption {
        type = types.listOf types.str;
        default = [ ];
        example = [ "wasm32-unknown-unknown" ];
        description = ''
          Extra `rust-std` target triples to include alongside the host target.
          Ignored when `package` is set explicitly.
        '';
      };

      exclude = mkOption {
        type = types.listOf types.str;
        default = [ ];
        example = [ "rust-analyzer" ];
        description = ''
          Optional components to drop from the resolved component set. Ignored
          when `package` is set explicitly.
        '';
      };

      blaze = mkEnableOption "pinned blaze alongside the Rust toolchain on arm64 systems (skipped cleanly on x86_64-linux)";

      forge = mkEnableOption "pinned forge alongside the Rust toolchain when a pinned release backs its rustc";

      tombi = mkOption {
        type = types.bool;
        default = true;
        description = ''
          Include `tombi` (TOML formatter, linter, and language server from
          nixpkgs) alongside the Rust toolchain. Ignored when `package` is set
          explicitly.
        '';
      };

      package = mkOption {
        type = types.package;
        default = coffeeLib.rust.toolchain (
          {
            inherit (rustCfg)
              channel
              targets
              exclude
              blaze
              forge
              tombi
              ;
          }
          // optionalAttrs (rustCfg.components != null) { inherit (rustCfg) components; }
        );
        defaultText = literalExpression "coffee.packages.\${system}.rust";
        example = literalExpression ''
          coffee.lib.''${system}.rust.toolchain {
            targets = [ "wasm32-unknown-unknown" ];
          }
        '';
        description = ''
          The toolchain to install: built from the options above by default,
          or any package with a `bin/cargo`. To leave components out, pass
          `exclude` or `components`; a toolchain built with
          `exclude = [ "rust-analyzer" ]` installs no rust-analyzer. Pass `blaze = true`
          to include `blaze` on arm64 systems (or enable {option}`programs.coffee.blaze`),
          or `forge = true` to include `forge` when the pin backs this rustc (or enable
          {option}`programs.coffee.forge`). `tombi` is included by default; set
          `tombi = false` to leave it out.
          The module does not set `RUST_SRC_PATH`: rust-analyzer finds the
          standard library in the sysroot of whichever `rustc` a project uses.
        '';
      };

      rust-analyzer = mkOption {
        type = types.nullOr types.package;
        default = null;
        example = literalExpression "pkgs.rust-analyzer";
        description = ''
          A rust-analyzer to install next to the toolchain. coffee's toolchains
          already include the one built for their rustc, so this is only for a
          `package` that lacks it.
        '';
      };

      extraPackages = mkOption {
        type = types.listOf types.package;
        default = [ ];
        example = literalExpression "[ pkgs.cargo-edit pkgs.bacon ]";
        description = "Cargo subcommands and other tools installed next to the toolchain.";
      };

      cargoHomeDir = mkOption {
        type = types.str;
        default = ".cargo";
        description = ''
          CARGO_HOME, relative to the home directory or as an absolute path.
          When relative or inside `$HOME`, {option}`programs.coffee.rust.settings`
          is written to `config.toml` there.
        '';
      };

      gc = mkOption {
        inherit (tomlFormat) type;
        default = { };
        example = {
          max-size = "auto";
          shared-max-size = "50 GiB";
          max-unused = "1 day";
          frequency = "1 hour";
        };
        description = ''
          The fork's `[build.gc]` settings for its shared build directory, see
          <https://github.com/huacnlee/cargo#what-changes>.
        '';
      };

      settings = mkOption {
        inherit (tomlFormat) type;
        default = { };
        example = {
          net.git-fetch-with-cli = true;
        };
        description = ''
          Cargo configuration written to {file}`$CARGO_HOME/config.toml`, merged
          with {option}`programs.coffee.rust.gc`.
        '';
      };
    };

    node = {
      enable = mkEnableOption "a Node.js toolchain from nodejs.org, with Vite+ (vp)";

      version = mkOption {
        type = types.str;
        default = "lts";
        example = "24";
        description = ''
          Node.js version spec ("lts", "current", line, or range) passed to
          `coffee.lib.''${system}.node.toolchain`. Ignored when `package` is
          set explicitly.
        '';
      };

      vitePlus = mkOption {
        type = types.bool;
        default = true;
        description = ''
          Whether to include Vite+ (`vp`) wrapped for this Node.js. Ignored when
          `package` is set explicitly.
        '';
      };

      packageManager = mkOption {
        type = types.nullOr (types.either types.str types.package);
        default = null;
        example = "pnpm@12";
        description = ''
          Package manager spec (such as `"pnpm@12"`, `"bun@1"`, `"yarn@4"`) or
          derivation passed to `coffee.lib.''${system}.node.toolchain`. Ignored
          when `package` is set explicitly.
        '';
      };

      tsrs = mkEnableOption "pinned `tsrs` and `tsrs-lint` alongside the Node.js toolchain";

      package = mkOption {
        type = types.package;
        default = coffeeLib.node.toolchain {
          inherit (nodeCfg)
            version
            vitePlus
            packageManager
            tsrs
            ;
        };
        defaultText = literalExpression "coffee.packages.\${system}.node";
        example = literalExpression ''
          coffee.lib.''${system}.node.toolchain {
            version = "24";
            packageManager = "pnpm@12";
          }
        '';
        description = ''
          The toolchain to install: built from the options above by default
          (node, npm and vp on the pinned LTS), or any package with a `bin/node`.
          Its vp uses this Node.js and never downloads one of its own. If it includes a pinned
          pnpm, `pn` and `pnx`/`pnpx` are on PATH too, running on that Node.js. Pass
          `tsrs = true` (or enable {option}`programs.coffee.tsrs`) to include
          `tsrs` and `tsrs-lint`.
        '';
      };

      extraPackages = mkOption {
        type = types.listOf types.package;
        default = [ ];
        example = literalExpression "[ pkgs.typescript ]";
        description = ''
          Package managers and other tools installed next to the toolchain. A second
          Node.js or package manager here shadows the toolchain's.
        '';
      };

      npmPrefix = mkOption {
        type = types.nullOr types.str;
        default = null;
        example = ".npm-global";
        description = ''
          Where `npm install --global` puts packages, relative to the home directory
          or as an absolute path, set as `NPM_CONFIG_PREFIX` with its {file}`bin` on
          PATH and its directories created during activation. By default npm installs
          next to node, which is the read-only store, so global installs fail.
        '';
      };

      pnpmHome = mkOption {
        type = types.nullOr types.str;
        default = null;
        example = ".local/share/pnpm";
        description = ''
          Where pnpm keeps its global packages, relative to the home directory or
          as an absolute path, set as `PNPM_HOME` with its {file}`bin` on PATH and
          its directory created during activation. pnpm 12 puts globally installed
          binaries in `$PNPM_HOME/bin`, so that directory is added, not `$PNPM_HOME`
          itself.
        '';
      };

      pnpmSettings = mkOption {
        inherit (yamlFormat) type;
        default = { };
        example = {
          storeDir = "/home/user/.local/share/pnpm/store";
        };
        description = ''
          pnpm configuration written to {file}`$XDG_CONFIG_HOME/pnpm/config.yaml`.
        '';
      };
    };

    python = {
      enable = mkEnableOption "a CPython toolchain from python-build-standalone, with uv";

      version = mkOption {
        type = types.str;
        default = "3";
        example = "3.14";
        description = ''
          Python version spec ("3", "3.14", "3.14t", or PEP 440 specifier) passed
          to `coffee.lib.''${system}.python.toolchain`. Ignored when `package` is
          set explicitly.
        '';
      };

      uv = mkOption {
        type = types.bool;
        default = true;
        description = ''
          Whether to include `uv` and `uvx` wrapped for this Python. Ignored when
          `package` is set explicitly.
        '';
      };

      package = mkOption {
        type = types.package;
        default = coffeeLib.python.toolchain {
          inherit (pythonCfg) version uv;
        };
        defaultText = literalExpression "coffee.packages.\${system}.python";
        example = literalExpression ''
          coffee.lib.''${system}.python.toolchain {
            version = "3.13";
          }
        '';
        description = ''
          The toolchain to install: built from the options above by default
          (python3, pip and uv, the newest pinned CPython), or any package with a
          `bin/python3`. Its uv uses this Python for every project, whatever the project's
          `.python-version` says, and never downloads one of its own; a project that needs
          another release gets it from a dev shell built with `fromPythonVersion` or
          `fromPyprojectToml`, whose setup hook takes over.
        '';
      };

      extraPackages = mkOption {
        type = types.listOf types.package;
        default = [ ];
        example = literalExpression "[ pkgs.ruff pkgs.basedpyright ]";
        description = ''
          Linters, language servers and other tools installed next to the toolchain. A
          second Python here shadows the toolchain's. Python libraries do not belong here:
          install them into a virtual environment, or command-line tools with
          `uv tool install`.
        '';
      };

      uvBinPath = mkOption {
        type = types.bool;
        default = true;
        description = ''
          Whether to add {file}`~/.local/bin` (where `uv tool install` puts
          executables) to `PATH`.
        '';
      };

      uvSettings = mkOption {
        inherit (tomlFormat) type;
        default = { };
        example = {
          link-mode = "copy";
        };
        description = ''
          uv configuration written to {file}`$XDG_CONFIG_HOME/uv/uv.toml`.
        '';
      };
    };

    go = {
      enable = mkEnableOption "a Go toolchain from go.dev";

      version = mkOption {
        type = types.str;
        default = "stable";
        example = "1.26";
        description = ''
          Go version spec ("stable", line, or exact pinned release) passed to
          `coffee.lib.''${system}.go.toolchain`. Ignored when `package` is set
          explicitly.
        '';
      };

      package = mkOption {
        type = types.package;
        default = coffeeLib.go.toolchain {
          inherit (goCfg) version;
        };
        defaultText = literalExpression "coffee.packages.\${system}.go";
        example = literalExpression ''
          coffee.lib.''${system}.go.toolchain { version = "1.26"; }
        '';
        description = ''
          The toolchain to install: built from {option}`programs.coffee.go.version`
          by default (the newest pinned release), or any package with a `bin/go`.
          coffee's toolchains default to `GOTOOLCHAIN=local` in their own
          {file}`go.env`, so `go` never downloads the toolchain a module asks for.
          gopls is not included; add it to {option}`programs.coffee.go.extraPackages`.
        '';
      };

      extraPackages = mkOption {
        type = types.listOf types.package;
        default = [ ];
        example = literalExpression "[ pkgs.gopls pkgs.golangci-lint ]";
        description = ''
          gopls and other tools installed next to the toolchain. A second Go here
          shadows the toolchain's.
        '';
      };

      goPath = mkOption {
        type = types.nullOr types.str;
        default = "go";
        example = ".local/share/go";
        description = ''
          GOPATH, relative to the home directory or as an absolute path, with its
          {file}`bin` (where `go install` puts programs) on PATH and created during
          activation. The default is Go's own default, {file}`~/go`. `null` leaves
          GOPATH and PATH alone.
        '';
      };
    };

    tsrs = {
      enable = mkEnableOption "tsrs, the Rust port of the TypeScript 7 compiler and language server";

      version = mkOption {
        type = types.nullOr types.str;
        default = null;
        example = "7.1";
        description = ''
          Release version or line passed to `coffee.lib.''${system}.tsrs.toolchain`.
          `null` selects the default pinned release. Ignored when `package` is set
          explicitly.
        '';
      };

      package = mkOption {
        type = types.package;
        default = coffeeLib.tsrs.toolchain (
          optionalAttrs (tsrsCfg.version != null) { inherit (tsrsCfg) version; }
        );
        defaultText = literalExpression "coffee.packages.\${system}.tsrs";
        description = ''
          The tsrs to install: `tsrs` (a drop-in for `tsc`, and `tsrs --lsp` for editors)
          and `tsrs-lint`, the backend Oxlint uses for its type-aware rules. It is the
          native executable alone and needs no Node.js. A project that lists `tsrs` in its
          own `devDependencies` runs that release through `pnpm exec` or `npx`; this one is
          for checking outside such projects and for editors.
        '';
      };

      extraPackages = mkOption {
        type = types.listOf types.package;
        default = [ ];
        example = literalExpression "[ pkgs.oxlint ]";
        description = "Other tools installed next to tsrs, such as `oxlint`.";
      };
    };

    blaze = {
      enable = mkEnableOption "blaze, a young cargo replacement that rebuilds Rust in milliseconds";

      version = mkOption {
        type = types.nullOr types.str;
        default = null;
        example = "0.20261127";
        description = ''
          Release version or line passed to `coffee.lib.''${system}.blaze.toolchain`.
          `null` selects the default pinned release. Ignored when `package` is set
          explicitly.
        '';
      };

      package = mkOption {
        type = types.package;
        default =
          if lib.elem system coffeeLib.blaze.systems then
            coffeeLib.blaze.toolchain (optionalAttrs (blazeCfg.version != null) { inherit (blazeCfg) version; })
          else
            throw ''
              coffee: blaze has no package for ${system}.
              Upstream blaze publishes arm64-only binaries (aarch64-linux, aarch64-darwin);
              there is nothing to install on this system.
            '';
        defaultText = literalExpression "coffee.packages.\${system}.blaze";
        example = literalExpression ''
          coffee.lib.''${system}.blaze.toolchain { }
        '';
        description = ''
          The blaze to install: one from coffee's `packages` or `lib.<system>.blaze`.
          `blaze` needs a C compiler for linking on PATH (`cc`, `clang` or `gcc`,
          or Apple's command line tools on macOS); it is not wrapped in one.
          blaze itself is experimental: `blaze build`, `check`, `run`, `test` and
          `clean` are supported, other cargo commands are not yet; keep
          `cargo check` or CI as the final word. Only arm64 systems have a package.
        '';
      };

      extraPackages = mkOption {
        type = types.listOf types.package;
        default = [ ];
        example = literalExpression "[ pkgs.clang ]";
        description = ''
          Other tools installed next to blaze. A C compiler for linking goes
          here if the session does not already provide one (`pkgs.clang` or
          `pkgs.gcc`).
        '';
      };
    };

    forge = {
      enable = mkEnableOption "forge, an experimental Rust codegen backend and shared CoW build cache (also installs the `rforge` alias)";

      version = mkOption {
        type = types.nullOr types.str;
        default = null;
        example = "0.2";
        description = ''
          Release version or line passed to `coffee.lib.''${system}.rust.forge`.
          `null` selects the newest pinned release that backs `rust.stable`.
          Ignored when `package` is set explicitly.
        '';
      };

      package = mkOption {
        type = types.package;
        default = coffeeLib.rust.forge (
          optionalAttrs (forgeCfg.version != null) { inherit (forgeCfg) version; }
        );
        defaultText = literalExpression "coffee.packages.\${system}.forge";
        example = literalExpression ''
          coffee.lib.''${system}.rust.forge { toolchain = coffee.lib.''${system}.rust.stable; }
        '';
        description = ''
          The forge to install: one from coffee's `packages` or `lib.<system>.rust.forge`.
          Installs both `forge` and `rforge`, wrapped around the toolchain's `.stock`
          cargo and rustc. Keep `cargo check` or CI as the final word.
        '';
      };

      homeDir = mkOption {
        type = types.str;
        default = ".forge";
        example = ".local/share/forge";
        description = ''
          Directory for `FORGE_HOME` (store, plugins, and `config.toml`), relative to
          `home.homeDirectory` unless it starts with `/`.
        '';
      };

      turbo = mkEnableOption "`FORGE_TURBO=1` (`FORGE_FAST_NOOP=1`, `FORGE_CGU_CACHE=1`, and `FORGE_LINKER=auto`)";

      store = {
        maxSize = mkOption {
          type = types.nullOr types.str;
          default = null;
          example = "20G";
          description = ''
            Value for `[store] max_size` in `$FORGE_HOME/config.toml`: background GC
            threshold for the shared store (e.g. `"10G"`, `"20G"`).
          '';
        };

        incrMaxSize = mkOption {
          type = types.nullOr types.str;
          default = null;
          example = "512M";
          description = ''
            Value for `[store] incr_max_size` in `$FORGE_HOME/config.toml`: LRU budget
            for portable incremental session packs (upstream default is 384 MiB; `"0"`
            disables them).
          '';
        };
      };

      settings = mkOption {
        inherit (tomlFormat) type;
        default = { };
        example = literalExpression ''
          {
            build.linker = "auto";
            store.max_size = "20G";
          }
        '';
        description = ''
          Settings written to `$FORGE_HOME/config.toml` as a regular `0600` file
          (not a symlink: forge opens `config.toml` with `O_NOFOLLOW` and requires
          `nlink == 1`, owned by the current user). Values under
          {option}`programs.coffee.forge.store` merge into `settings.store`.
        '';
      };

      extraPackages = mkOption {
        type = types.listOf types.package;
        default = [ ];
        example = literalExpression "[ pkgs.mold ]";
        description = "Other tools installed next to forge (for example `pkgs.mold` for `FORGE_LINKER=auto`).";
      };
    };
  };

  config = mkMerge (
    [
      (mkIf cliCfg.enable {
        home.packages = [ cliCfg.package ];
      })

      (mkIf (ensureDirs != [ ]) {
        home.activation.coffeeDirs = lib.hm.dag.entryAfter [ "writeBoundary" ] (
          lib.concatStrings ensureDirs
        );
      })

      (mkIf rustCfg.enable {
        warnings =
          optional ((sessionVariables.CARGO_INCREMENTAL or null) == "0") ''
            programs.coffee.rust: CARGO_INCREMENTAL=0 turns off the incremental caches
            huacnlee/cargo shares between worktrees, so undoing an edit or switching
            back to a branch rebuilds from scratch.
          ''
          ++ optional (sessionVariables ? CARGO_TARGET_DIR) ''
            programs.coffee.rust: huacnlee/cargo ignores CARGO_TARGET_DIR and always
            builds in ./target and ~/.cargo/targets.
          ''
          ++ optional (sessionVariables ? RUSTC_WRAPPER) ''
            programs.coffee.rust: RUSTC_WRAPPER is set. huacnlee/cargo already shares
            compiled dependencies between projects, so a compiler cache such as
            sccache or kache stores everything a second time.
          ''
          ++ optional (sessionVariables ? RUST_SRC_PATH) ''
            programs.coffee.rust: RUST_SRC_PATH is set globally. rust-analyzer finds the
            standard library through `rustc --print sysroot`, and a global value points it
            at one release inside projects that use another.
          '';

        programs.coffee.rust.settings = mkIf (rustCfg.gc != { }) { build.gc = rustCfg.gc; };

        home = {
          packages = [
            rustCfg.package
          ]
          ++ optional (rustCfg.rust-analyzer != null) rustCfg.rust-analyzer
          ++ rustCfg.extraPackages;

          # No RUST_SRC_PATH: rust-analyzer finds the sources through `rustc
          # --print sysroot`, and a global value would point rust-analyzer at this
          # release in projects that use another one (rustup, a pinned dev shell).
          sessionVariables.CARGO_HOME = cargoHome;

          sessionPath = [ "${cargoHome}/bin" ];

          file = mkIf (rustCfg.settings != { } && cargoHomeRel != null) {
            "${cargoHomeRel}/config.toml".source = tomlFormat.generate "cargo-config.toml" rustCfg.settings;
          };
        };
      })

      (mkIf nodeCfg.enable {
        warnings =
          optional (sessionVariables ? VP_HOME) ''
            programs.coffee.node: VP_HOME is set, so coffee's vp shares that root (and its
            config.json) with any other vp. If that config manages Node.js itself, vp stops
            with "VP_ENV_FORBIDDEN=1: Vite+ does not manage Node.js"; run `vp env off` there.
          ''
          ++ optional ((sessionVariables.VP_ENV_FORBIDDEN or "1") != "1") ''
            programs.coffee.node: VP_ENV_FORBIDDEN=${toString sessionVariables.VP_ENV_FORBIDDEN}
            allows Vite+ to manage its own Node.js instead of using the toolchain's Node.js on PATH.
          ''
          ++ optional (sessionVariables ? NODE_PATH) ''
            programs.coffee.node: NODE_PATH is set, injecting external modules across projects
            instead of resolving from each project's own node_modules.
          '';

        home = {
          packages = [ nodeCfg.package ] ++ nodeCfg.extraPackages;
          sessionVariables = mkMerge [
            (mkIf (nodeCfg.npmPrefix != null) {
              NPM_CONFIG_PREFIX = resolveHomePath nodeCfg.npmPrefix;
            })
            (mkIf (nodeCfg.pnpmHome != null) {
              PNPM_HOME = resolveHomePath nodeCfg.pnpmHome;
            })
          ];
          sessionPath =
            optional (nodeCfg.npmPrefix != null) "${resolveHomePath nodeCfg.npmPrefix}/bin"
            ++ optional (nodeCfg.pnpmHome != null) "${resolveHomePath nodeCfg.pnpmHome}/bin";
        };

        xdg.configFile."pnpm/config.yaml" = mkIf (nodeCfg.pnpmSettings != { }) {
          source = yamlFormat.generate "pnpm-config.yaml" nodeCfg.pnpmSettings;
        };
      })

      (mkIf pythonCfg.enable {
        warnings =
          optional (sessionVariables ? PYTHONHOME) ''
            programs.coffee.python: PYTHONHOME is set, so python3 looks for its standard
            library there instead of next to itself, and fails to start or runs another
            release's modules.
          ''
          ++
            optional
              (lib.any (name: sessionVariables ? ${name}) [
                "UV_PYTHON"
                "UV_PYTHON_DOWNLOADS"
                "UV_MANAGED_PYTHON"
                "UV_PYTHON_PREFERENCE"
              ])
              ''
                programs.coffee.python: a UV_PYTHON* or UV_MANAGED_PYTHON session variable
                overrides what coffee's uv sets, so uv may use or download another Python
                than the toolchain's.
              '';

        # `uv tool install` puts its commands here.
        home.packages = [ pythonCfg.package ] ++ pythonCfg.extraPackages;
        home.sessionPath = optional pythonCfg.uvBinPath "${homeDir}/.local/bin";

        xdg.configFile."uv/uv.toml" = mkIf (pythonCfg.uvSettings != { }) {
          source = tomlFormat.generate "uv.toml" pythonCfg.uvSettings;
        };
      })

      (mkIf goCfg.enable {
        warnings =
          optional (sessionVariables ? GOROOT) ''
            programs.coffee.go: GOROOT is set, so the toolchain's go uses the standard library
            and tools under it instead of its own. Go finds its GOROOT by itself; remove it.
          ''
          ++ optional ((sessionVariables.GOTOOLCHAIN or "local") != "local") ''
            programs.coffee.go: GOTOOLCHAIN=${toString sessionVariables.GOTOOLCHAIN} lets go
            download and run the toolchain a module asks for instead of this one.
          '';

        home = {
          packages = [ goCfg.package ] ++ goCfg.extraPackages;
          sessionVariables = mkIf (goCfg.goPath != null) {
            GOPATH = resolveHomePath goCfg.goPath;
          };
          sessionPath = optional (goCfg.goPath != null) "${resolveHomePath goCfg.goPath}/bin";
        };
      })

      (mkIf tsrsCfg.enable {
        home.packages = [ tsrsCfg.package ] ++ tsrsCfg.extraPackages;
      })

      (mkIf blazeCfg.enable {
        home.packages = [ blazeCfg.package ] ++ blazeCfg.extraPackages;
      })

      (mkIf forgeCfg.enable {
        warnings = optional (rustCfg.enable && rustCfg.gc != { }) ''
          programs.coffee.forge: programs.coffee.rust.gc writes [build.gc] to
          ${cargoHome}/config.toml, which forge (wrapping stock cargo) ignores with
          an "unused config key `build.gc`" warning. Configure forge's own budget via
          programs.coffee.forge.store.{maxSize,incrMaxSize} or `forge cache doctor`.
        '';

        programs.coffee.forge.settings =
          mkIf (forgeCfg.store.maxSize != null || forgeCfg.store.incrMaxSize != null)
            {
              store =
                optionalAttrs (forgeCfg.store.maxSize != null) { max_size = forgeCfg.store.maxSize; }
                // optionalAttrs (forgeCfg.store.incrMaxSize != null) {
                  incr_max_size = forgeCfg.store.incrMaxSize;
                };
            };

        home = {
          packages = [ forgeCfg.package ] ++ forgeCfg.extraPackages;
          sessionVariables = mkMerge [
            { FORGE_HOME = forgeHome; }
            (mkIf forgeCfg.turbo { FORGE_TURBO = "1"; })
          ];
          # Forge opens `$FORGE_HOME/config.toml` with O_NOFOLLOW and requires a
          # regular 0600 file with nlink == 1 inside a 0700 directory, so copy
          # atomically instead of linking through home.file.
          activation.coffeeForgeConfig = lib.hm.dag.entryAfter [ "writeBoundary" ] (
            let
              configFile = tomlFormat.generate "forge-config.toml" forgeCfg.settings;
            in
            ''
              run install -d -m 0700 ${lib.escapeShellArg forgeHome}
              ${lib.optionalString (forgeCfg.settings != { }) ''
                if [ -z "''${DRY_RUN:-}" ]; then
                  tmp_forge_cfg=$(mktemp ${lib.escapeShellArg "${forgeHome}/.config.toml.XXXXXX"})
                  install -m 0600 ${configFile} "$tmp_forge_cfg"
                  mv -f "$tmp_forge_cfg" ${lib.escapeShellArg "${forgeHome}/config.toml"}
                else
                  echo "Would install 0600 ${forgeHome}/config.toml"
                fi
              ''}
            ''
          );
        };
      })
    ]
    ++ lib.mapAttrsToList (
      name: _:
      let
        toolCfg = config.programs.coffee.${name};
      in
      mkIf toolCfg.enable {
        home.packages = [ toolCfg.package ] ++ toolCfg.extraPackages;
      }
    ) simpleTools
  );
}
