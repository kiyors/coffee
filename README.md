# crucible

Language toolchains for Nix, built directly from upstream release archives rather than from source or third-party overlays, and pinned from the project files you already use.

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

## Quick start

### 1. Generate a `flake.nix` from existing project files

```sh
nix run github:kiyors/crucible -- init
nix run github:kiyors/crucible -- doctor
```

Or initialize from a starter template (see [docs/templates.md](docs/templates.md)):

```sh
nix flake init -t github:kiyors/crucible#rust
nix flake init -t github:kiyors/crucible#node
nix flake init -t github:kiyors/crucible#laravel-php   # or #laravel-go, #laravel-rust
```

### 2. Wire toolchains in a `devShell`

```nix
outputs =
  { crucible, ... }:
  {
    devShells = crucible.lib.forAllSystems (system: {
      default = crucible.lib.${system}.toolchain {
        dir = ./.; # resolves rust-toolchain.toml, package.json, go.mod, pyproject.toml, ...
        rust.blaze = true;
        node.tsrs = true;
      };
    });
  };
```

Individual language builders (`crucible.lib.${system}.node.toolchain { ... }`,
`crucible.lib.${system}.rust.fromToolchainFile { ... }`, etc.) also work on their
own inside `pkgs.mkShell` or `packages`.

### 3. Install user-wide with Home Manager

```nix
{ inputs, ... }:
{
  imports = [ inputs.crucible.homeManagerModules.default ];

  programs.crucible = {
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

## Flake outputs

### Packages (`packages.<system>.*`)

| Package                 | Description                                                      |
| ----------------------- | ---------------------------------------------------------------- |
| `rust` (`default`)      | Stable Rust + `huacnlee/cargo`                                   |
| `rust-nightly`          | Complete nightly Rust with Cranelift + `huacnlee/cargo`          |
| `cargo`                 | Patched `huacnlee/cargo` standalone                              |
| `node` / `node-current` | Node.js LTS / current + `npm` + `vp`                             |
| `vite-plus`             | `vp` alone on Node.js LTS                                        |
| `python` / `uv`         | Newest pinned CPython + `uv`, or `uv` alone                      |
| `go`                    | Newest pinned Go line                                            |
| `zig`                   | Newest pinned Zig release                                        |
| `elm`                   | Newest pinned Elm compiler                                       |
| `tsrs`                  | Native `tsrs` and `tsrs-lint`                                    |
| `laravel`               | Laravel CLI (`laravel/cli`)                                      |
| `llvm`                  | Newest official LLVM release with a build for the system         |
| `lean`                  | Newest pinned Lean 4 release                                     |
| `blaze`                 | Experimental `blaze` (`aarch64-linux` and `aarch64-darwin` only) |
| `forge`                 | Experimental Forge codegen backend and shared build cache        |
| `crucible`              | User CLI (`init`, `add`, `doctor`)                               |
| `crucible-full`         | Maintainer CLI (`init`, `add`, `doctor`, `update`, `pin`)        |

### Library & modules

| Output                                                                | Description                                                                             |
| --------------------------------------------------------------------- | --------------------------------------------------------------------------------------- |
| `lib.systems`, `lib.forAllSystems`                                    | Supported systems and helper for `devShells` / `packages`                               |
| `lib.<system>.toolchain`                                              | Composable devShell builder (auto-detects `dir`, supports per-language overrides)       |
| `lib.<system>.rust.{toolchain,fromToolchainFile}`                     | Rust toolchains                                                                         |
| `lib.<system>.node.{toolchain,fromPackageJson}`                       | Node.js toolchains (with optional `vitePlus`, `packageManager`, `tsrs`)                 |
| `lib.<system>.python.{toolchain,fromPythonVersion,fromPyprojectToml}` | Python toolchains (with optional `uv`)                                                  |
| `lib.<system>.go.{toolchain,fromGoMod}`                               | Go toolchains                                                                           |
| `lib.<system>.zig.{toolchain,fromBuildZigZon}`                        | Zig toolchains                                                                          |
| `lib.<system>.deno.toolchain`                                         | Deno toolchains                                                                         |
| `lib.<system>.elm.{toolchain,fromElmJson}`                            | Elm compilers                                                                           |
| `lib.<system>.laravel.toolchain`                                      | Laravel CLI                                                                             |
| `lib.<system>.llvm.toolchain`                                         | LLVM toolchains                                                                         |
| `lib.<system>.lean.toolchain`                                         | Lean 4 toolchains                                                                       |
| `lib.<system>.tsrs.toolchain`                                         | Standalone `tsrs`                                                                       |
| `lib.<system>.blaze.{toolchain,systems}`                              | Standalone `blaze` and supported systems                                                |
| `lib.<system>.rust.{forge,forgeSupports}`                             | Forge wrapped around a Rust toolchain, and backend coverage                             |
| `lib.<system>.options`                                                | Evaluated `programs.crucible.*` option tree for LSP tooling (for example, `nixd`)       |
| `overlays.default`                                                    | `pkgs.crucible.*` overlay                                                               |
| `homeManagerModules.default`                                          | `programs.crucible.{cli,rust,node,python,go,zig,deno,tsrs,laravel,blaze,elm,llvm,lean}` |
| `templates.<name>`                                                    | Starter flakes ([docs/templates.md](docs/templates.md))                                 |

To get `programs.crucible.*` completions in `nixd` without evaluating a full Home Manager config:

```nix
# In your editor's nixd settings:
settings.nixd.options.crucible.expr =
  "(builtins.getFlake \"git+file:///path/to/project\").inputs.crucible.lib.${system}.options";
```

## Documentation

| Guide                                              | Covers                                                             |
| -------------------------------------------------- | ------------------------------------------------------------------ |
| [docs/rust.md](docs/rust.md)                       | Rust toolchains, `fromToolchainFile`, components, `blaze`, `forge` |
| [docs/node.md](docs/node.md)                       | Node.js, Vite+, `pnpm`/`yarn`/`bun`, `tsrs`                        |
| [docs/python.md](docs/python.md)                   | CPython, freethreaded builds, `uv`, `fromPyprojectToml`            |
| [docs/go.md](docs/go.md)                           | Go toolchains, `fromGoMod`, `GOTOOLCHAIN=local`, `buildGoModule`   |
| [docs/zig.md](docs/zig.md)                         | Zig toolchains, `fromBuildZigZon`, `master` policy                 |
| [docs/deno.md](docs/deno.md)                       | Deno toolchains                                                    |
| [docs/elm.md](docs/elm.md)                         | Elm compilers, `fromElmJson`, npm signature verification           |
| [docs/laravel.md](docs/laravel.md)                 | Laravel CLI (`laravel/cli`) and PHP / Go / Rust templates          |
| [docs/llvm.md](docs/llvm.md)                       | LLVM toolchains, clang wrapping, release window                    |
| [docs/lean.md](docs/lean.md)                       | Lean 4 toolchains, Lake and the bundled toolchain                  |
| [docs/templates.md](docs/templates.md)             | All templates, `crucible init` / `add`, overlay                    |
| [docs/versions.md](docs/versions.md)               | Pinned releases, the update window, staying on one release         |
| [docs/template-policy.md](docs/template-policy.md) | Pinned vs. nixpkgs-only template policy                            |
| [docs/cli.md](docs/cli.md)                         | `crucible` / `crucible-full`, `doctor`, `pin`, `update`, CI        |

## Development

```sh
direnv allow          # or: nix develop ./dev
nix flake check -L    # builds a test project with every toolchain
cd dev && nix fmt
nix shell .#rust.stock -c cargo test --workspace
nix shell .#rust.stock -c cargo clippy --workspace --all-targets
```

`nix flake check` also runs clippy (`checks.<system>.crucible-clippy`), so any warning fails CI. See [AGENTS.md](AGENTS.md) for repo rules and checks, [ARCHITECTURE.md](ARCHITECTURE.md) for internals, and [docs/agents/](docs/agents) for internal design plans and research notes.
