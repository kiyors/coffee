# Coffee and Co

Language toolchains for Nix (`github:kiyors/coffee`), built directly from upstream release archives rather than from source or third-party overlays, and pinned from the project files you already use.

- **Single flake input:** `nixpkgs` is the only input; pinned releases evaluate offline from `data/`.
- **Supported systems:** `x86_64-linux`, `aarch64-linux`, `aarch64-darwin` (`blaze` is arm64-only).
- **Automated pin refreshes:** `data/` is refreshed every 36 hours by CI.

## Supported toolchains

| Toolchain       | Upstream source                            | Companion tools included                                                             | Guide                              |
| --------------- | ------------------------------------------ | ------------------------------------------------------------------------------------ | ---------------------------------- |
| **Rust**        | `static.rust-lang.org` manifests           | `huacnlee/cargo` (`.stock` for upstream), `rust-analyzer`, optional `blaze`, `forge` | [docs/rust.md](docs/rust.md)       |
| **Node.js**     | `nodejs.org` tarballs                      | `vp` (Vite+), `pnpm` / `yarn` / `bun`, optional `tsrs`                               | [docs/node.md](docs/node.md)       |
| **Python**      | `python-build-standalone` (`install_only`) | `uv` / `uvx` (regular and `t` freethreaded builds)                                   | [docs/python.md](docs/python.md)   |
| **Go**          | `go.dev` official tarballs                 | `GOTOOLCHAIN=local`, `.buildGoModule`                                                | [docs/go.md](docs/go.md)           |
| **Zig**         | `ziglang.org` `index.json`                 | `.zig`, `fromBuildZigZon`                                                            | [docs/zig.md](docs/zig.md)         |
| **Deno**        | `denoland/deno` GitHub releases            | `.deno`                                                                              | [docs/deno.md](docs/deno.md)       |
| **Elm**         | Signed `@elm_binaries/*` npm tarballs      | `fromElmJson`                                                                        | [docs/elm.md](docs/elm.md)         |
| **Laravel CLI** | `laravel/cli-releases`                     | `laravel` for PHP, Go, and Rust stacks                                               | [docs/laravel.md](docs/laravel.md) |
| **LLVM**        | `llvm/llvm-project` GitHub releases        | `clang` / `clang++`, `lld`/`ld.lld`, `llvm-*` tools                                  | [docs/llvm.md](docs/llvm.md)       |
| **Lean 4**      | `leanprover/lean4` GitHub releases         | `lake`, `leanc`, bundled clang/LLVM tools, Lean library tree                         | [docs/lean.md](docs/lean.md)       |
| **Java**        | Adoptium API + `services.gradle.org`       | Eclipse Temurin LTS JDKs (`17`, `21`, `25`), pinned Gradle                           | [docs/android.md](docs/android.md) |
| **Kotlin**      | `JetBrains/kotlin` GitHub releases         | Universal `kotlin-compiler` wrapped onto pinned Temurin JDK                          | [docs/android.md](docs/android.md) |
| **Android SDK** | Google `repository2-3.xml`                 | `cmdline-tools`, `platform-tools`, `build-tools`, `platforms` (x86_64-linux, macOS)  | [docs/android.md](docs/android.md) |

## Quick start

### 1. Generate a `flake.nix` from existing project files

```sh
nix run github:kiyors/coffee -- init
nix run github:kiyors/coffee -- doctor
```

`coffee doctor` gives each external check five seconds and accepts up to 256 KiB each on stdout and stderr. If a tool exceeds either limit, Coffee skips its output and continues with the other checks.

`coffee agent-doctor` checks the shared agent runtime instead: agent PATH and GNU userland on macOS, open-file limits and `launchd` maxfiles, NixOS runtime prerequisites (`nix-ld`, envfs, bubblewrap, user namespaces, inotify limits and zram swap), writable `~/.cache/agent-tmp`, isolated `~/.cache/agent-worktrees` plus the `worktree-reaper` launch agent, and headless `agent-browser` / `agent-desktop` configuration. Pass `--strict` to exit non-zero on warnings and `--quiet` to print only warnings and failures.

Or initialize from a starter template (see [docs/templates.md](docs/templates.md)):

```sh
nix flake init -t github:kiyors/coffee#rust
nix flake init -t github:kiyors/coffee#node
nix flake init -t github:kiyors/coffee#laravel-php   # or #laravel-go, #laravel-rust
```

### 2. Wire toolchains in a `devShell`

```nix
outputs =
  { coffee, ... }:
  {
    devShells = coffee.lib.forAllSystems (system: {
      default = coffee.lib.${system}.toolchain {
        dir = ./.; # resolves rust-toolchain.toml, package.json, go.mod, pyproject.toml, ...
        rust.blaze = true;
        node.tsrs = true;
      };
    });
  };
```

Individual language builders (`coffee.lib.${system}.node.toolchain { ... }`,
`coffee.lib.${system}.rust.fromToolchainFile { ... }`, etc.) also work on their
own inside `pkgs.mkShell` or `packages`.

`coffee.lib.${system}.toolchain` wires `java`, `kotlin`, and `android` directly
from coffee's `data/` pins (with optional `maven`, `lombok`, `ktlint`, and
`scrcpy` from nixpkgs) — see [docs/android.md](docs/android.md):

```nix
coffee.lib.${system}.toolchain {
  java = {
    version = 17; # pinned Temurin, also supports gradle, maven, lombok, jdk
    gradle = true;
  };
  kotlin = {
    ktlint = true; # reuses java's JDK when both are enabled
  };
  android = {
    acceptLicense = true; # required unless pkgs.config already accepts Android SDK license
    buildToolsVersions = [ "36.0.0" ];
    platformVersions = [ "36" ];
    includeEmulator = false;
    scrcpy = true;
    preferLocal = true; # check $HOME/Library/Android/sdk and $HOME/Android/Sdk before Nix SDK
    localProperties = true; # create or repair local.properties sdk.dir
  };
  python.uv = false;
  packages = pkgs: [ pkgs.just ];
}
```

### 3. Install user-wide with Home Manager

```nix
{ inputs, ... }:
{
  imports = [ inputs.coffee.homeManagerModules.default ];

  programs.coffee = {
    cli.enable = true;
    rust = {
      enable = true;
      targets = [ "wasm32-unknown-unknown" ];
    };
    node = {
      enable = true;
      packageManager = "pnpm@12";
    };
    python.enable = true;
    laravel.enable = true;
  };
}
```

## Inspect disk usage

Run `coffee analyze` (`co analyze`, alias: `analyse`) for an interactive disk explorer with a 10–12 line live scanning view, filtering, sorting, dotfile toggling, and safety-checked Trash moves. Use `coffee analyze ~/dev --top 20` for a ranked apparent-size table, `coffee analyze --json [PATH...]` for allocated sizes with `scan_status`, `coffee analyze --top 0` for volume totals, or `coffee analyze --quiet` for low-space warnings.

## Preview cleanup

**`coffee clean` starts deleting immediately in a terminal.** It cleans each scope while scanning the next one. Use `--dry-run` for a read-only plan first. Privileged Nix cleanup and, on macOS, system cleanup may prompt for sudo. Unattended runs require `--yes`.

```sh
nix run .#coffee -- clean -n            # try this checkout without installing
co clean -n                             # preview the same cleanup with the installed CLI
co clean -n --skip nix,tools            # skip profile/store and package manager cleanup
coffee clean --only nix --no-gc -n      # preview generation and GC-root pruning
coffee clean system -n                  # macOS system caches, logs, diagnostics and installers
coffee purge ~/dev --target target -n   # preview unattended purge eligibility
co purge                                # select project artifacts by hand
coffee uninstall --list                 # macOS app inventory
```

`co clean` (or `coffee clean all`) covers caches, stale temporary files, project clutter, package manager cleanup, Nix, privileged macOS system caches/logs/diagnostics, Trash, reviewed macOS leftovers, and personal media/staging folders (`media`). **Safe scopes run immediately** without waiting on Trash/Media; when Trash or Media is non-empty, Coffee prompts separately for just those items (`[Enter/y]` confirms, `[n/Ctrl+C]` cancels). **The default prunes rollback generations** for system and user profiles, keeping the selected and newest generation of each. It also prunes dead GC roots and build-result registrations while preserving live direnv roots (pass `--direnv` to age-prune them, or `--keep 5 --keep-since 14d` for more generation history). To clean only specific scopes, pass them positionally (`coffee clean caches tmp clutter`) or with `--only` (`co clean --only nix,caches`). Use `--skip system` to skip macOS system cleanup, or `--user-only` to skip both system cleanup and privileged Nix changes. Applying the macOS system scope requires a root-owned Coffee executable (`nix run` or the installed package); previews fall back to a local readable scan.

`clean` and `purge` delete files permanently. The animated line shows the current task and elapsed time. The report lists the largest cache removals and names caches held open by running apps.

Full interactive cleans end with the `co purge` picker if eligible project artifacts exist. Use `--skip purge` to skip it. Scoped runs, `--yes`, `--quiet`, JSON and dry runs also skip it. Nothing starts selected. Press Space to toggle an artifact, Enter to review the count, then Y to delete. Q skips the purge and leaves earlier cleanup in effect. The picker includes artifacts at least an hour old. Both `purge -n` and `purge --yes` default to seven days. Use `purge --min-age` or configure `[purge].min_age` to change the artifact age. The age flag on `clean` applies only to temporary files.

On macOS, `uninstall` and `clean orphans` normally move items to Trash. Homebrew manages its own casks. See the [cleanup guide](docs/cleanup.md) for retention rules, safeguards and configuration.

## Flake outputs

### Packages (`packages.<system>.*`)

| Package                 | Description                                                                  |
| ----------------------- | ---------------------------------------------------------------------------- |
| `rust` (`default`)      | Stable Rust + `huacnlee/cargo`                                               |
| `rust-nightly`          | Complete nightly Rust with Cranelift + `huacnlee/cargo`                      |
| `cargo`                 | Patched `huacnlee/cargo` standalone                                          |
| `node` / `node-current` | Node.js LTS / current + `npm` + `vp`                                         |
| `vite-plus`             | `vp` alone on Node.js LTS                                                    |
| `python` / `uv`         | Newest pinned CPython + `uv`, or `uv` alone                                  |
| `go`                    | Newest pinned Go line                                                        |
| `zig`                   | Newest pinned Zig release                                                    |
| `elm`                   | Newest pinned Elm compiler                                                   |
| `tsrs`                  | Native `tsrs` and `tsrs-lint`                                                |
| `laravel`               | Laravel CLI (`laravel/cli`)                                                  |
| `llvm`                  | Newest official LLVM release with a build for the system                     |
| `lean`                  | Newest pinned Lean 4 release                                                 |
| `blaze`                 | Experimental `blaze` (`aarch64-linux` and `aarch64-darwin` only)             |
| `forge`                 | Experimental Forge codegen backend and shared build cache                    |
| `coffee`                | User CLI (`init`, `add`, `doctor`, `agent-doctor`, and maintenance commands) |
| `coffee-full`           | Maintainer CLI (`coffee` plus `update` and `pin`)                            |

### Library & modules

| Output                                                                | Description                                                                                 |
| --------------------------------------------------------------------- | ------------------------------------------------------------------------------------------- |
| `lib.systems`, `lib.forAllSystems`                                    | Supported systems and helper for `devShells` / `packages`                                   |
| `lib.<system>.toolchain`                                              | Composable devShell builder (auto-detects `dir`, supports per-language overrides)           |
| `lib.<system>.rust.{toolchain,fromToolchainFile}`                     | Rust toolchains                                                                             |
| `lib.<system>.node.{toolchain,fromPackageJson}`                       | Node.js toolchains (with optional `vitePlus`, `packageManager`, `tsrs`)                     |
| `lib.<system>.python.{toolchain,fromPythonVersion,fromPyprojectToml}` | Python toolchains (with optional `uv`)                                                      |
| `lib.<system>.go.{toolchain,fromGoMod}`                               | Go toolchains                                                                               |
| `lib.<system>.zig.{toolchain,fromBuildZigZon}`                        | Zig toolchains                                                                              |
| `lib.<system>.deno.toolchain`                                         | Deno toolchains                                                                             |
| `lib.<system>.elm.{toolchain,fromElmJson}`                            | Elm compilers                                                                               |
| `lib.<system>.laravel.toolchain`                                      | Laravel CLI                                                                                 |
| `lib.<system>.llvm.toolchain`                                         | LLVM toolchains                                                                             |
| `lib.<system>.lean.toolchain`                                         | Lean 4 toolchains                                                                           |
| `lib.<system>.tsrs.toolchain`                                         | Standalone `tsrs`                                                                           |
| `lib.<system>.blaze.{toolchain,systems}`                              | Standalone `blaze` and supported systems                                                    |
| `lib.<system>.rust.{forge,forgeSupports}`                             | Forge wrapped around a Rust toolchain, and backend coverage                                 |
| `lib.<system>.options`                                                | Evaluated `programs.coffee.*` option tree for LSP tooling (for example, `nixd`)             |
| `overlays.default`                                                    | `pkgs.coffee.*` overlay                                                                     |
| `homeManagerModules.default`                                          | `programs.coffee.{cli,rust,node,python,go,zig,deno,tsrs,laravel,blaze,forge,elm,llvm,lean}` |
| `templates.<name>`                                                    | Starter flakes ([docs/templates.md](docs/templates.md))                                     |

To get `programs.coffee.*` completions in `nixd` without evaluating a full Home Manager config:

```nix
# In your editor's nixd settings:
settings.nixd.options.coffee.expr =
  "(builtins.getFlake \"git+file:///path/to/project\").inputs.coffee.lib.${system}.options";
```

## Documentation

| Guide                                              | Covers                                                                  |
| -------------------------------------------------- | ----------------------------------------------------------------------- |
| [docs/rust.md](docs/rust.md)                       | Rust toolchains, `fromToolchainFile`, components, `blaze`, `forge`      |
| [docs/node.md](docs/node.md)                       | Node.js, Vite+, `pnpm`/`yarn`/`bun`, `tsrs`                             |
| [docs/python.md](docs/python.md)                   | CPython, freethreaded builds, `uv`, `fromPyprojectToml`                 |
| [docs/go.md](docs/go.md)                           | Go toolchains, `fromGoMod`, `GOTOOLCHAIN=local`, `buildGoModule`        |
| [docs/zig.md](docs/zig.md)                         | Zig toolchains, `fromBuildZigZon`, `master` policy                      |
| [docs/deno.md](docs/deno.md)                       | Deno toolchains                                                         |
| [docs/elm.md](docs/elm.md)                         | Elm compilers, `fromElmJson`, npm signature verification                |
| [docs/laravel.md](docs/laravel.md)                 | Laravel CLI (`laravel/cli`) and PHP / Go / Rust templates               |
| [docs/llvm.md](docs/llvm.md)                       | LLVM toolchains, clang wrapping, release window                         |
| [docs/lean.md](docs/lean.md)                       | Lean 4 toolchains, Lake and the bundled toolchain                       |
| [docs/android.md](docs/android.md)                 | Pinned Java, Kotlin, and Android SDK dev-shell options                  |
| [docs/templates.md](docs/templates.md)             | All templates, `coffee init` / `add`, overlay                           |
| [docs/versions.md](docs/versions.md)               | Pinned releases, the update window, staying on one release              |
| [docs/template-policy.md](docs/template-policy.md) | Pinned vs. nixpkgs-only template policy                                 |
| [docs/cli.md](docs/cli.md)                         | `coffee` / `coffee-full`, `doctor`, `agent-doctor`, `pin`, `update`, CI |

## Development

```sh
direnv allow          # or: nix develop ./dev
nix flake check -L    # builds a test project with every toolchain
cd dev && nix fmt
nix shell .#rust.stock -c cargo test --workspace
nix shell .#rust.stock -c cargo clippy --workspace --all-targets
```

`nix flake check` also runs clippy (`checks.<system>.coffee-clippy`), so any warning fails CI. See [AGENTS.md](AGENTS.md) for repo rules and checks, [ARCHITECTURE.md](ARCHITECTURE.md) for internals, and [docs/agents/](docs/agents) for internal design plans and research notes.
