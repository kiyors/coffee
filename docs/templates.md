[← Back to README](../README.md) · [Template policy](template-policy.md)

# Templates & Overlay

Starter flakes live in [`templates/`](../templates) and are declared in [`templates.nix`](../templates.nix). `crucible init` and `crucible add` use the exact same template names with no second flake input.

## Starter templates

```sh
nix flake init -t github:kiyors/crucible            # Rust (the `default` template)
nix flake init -t github:kiyors/crucible#bun        # Bun
nix flake init -t github:kiyors/crucible#c-cpp      # C/C++
nix flake init -t github:kiyors/crucible#deno       # Deno
nix flake init -t github:kiyors/crucible#elixir     # Elixir
nix flake init -t github:kiyors/crucible#elm        # Elm
nix flake init -t github:kiyors/crucible#empty      # Empty
nix flake init -t github:kiyors/crucible#go         # Go
nix flake init -t github:kiyors/crucible#hash       # HashiCorp tools
nix flake init -t github:kiyors/crucible#java       # Java
nix flake init -t github:kiyors/crucible#jupyter    # Jupyter
nix flake init -t github:kiyors/crucible#kotlin     # Kotlin
nix flake init -t github:kiyors/crucible#laravel-go   # Laravel (Go stack)
nix flake init -t github:kiyors/crucible#laravel-php  # Laravel (PHP stack)
nix flake init -t github:kiyors/crucible#laravel-rust # Laravel (Rust stack)
nix flake init -t github:kiyors/crucible#nim        # Nim
nix flake init -t github:kiyors/crucible#node       # Node.js
nix flake init -t github:kiyors/crucible#nix        # Nix
nix flake init -t github:kiyors/crucible#odin       # Odin
nix flake init -t github:kiyors/crucible#php        # PHP
nix flake init -t github:kiyors/crucible#python     # Python + uv
nix flake init -t github:kiyors/crucible#rust       # Rust
nix flake init -t github:kiyors/crucible#scala      # Scala
nix flake init -t github:kiyors/crucible#shell      # Shell
nix flake init -t github:kiyors/crucible#swift      # Swift
nix flake init -t github:kiyors/crucible#uv         # Python (uv)
nix flake init -t github:kiyors/crucible#zig        # Zig
```

### Aliases

| Alias      | Target         |
| ---------- | -------------- |
| `#c`       | `#c-cpp`       |
| `#cpp`     | `#c-cpp`       |
| `#laravel` | `#laravel-php` |

- `default` ships a `devShell` + `packages.default` (`buildRustPackage`), `rust-toolchain.toml`, and `.envrc`. Every other template is dev-shell-only.
- **13 crucible-pinned templates:** `default`, `rust`, `node`, `bun`, `python`, `uv`, `go`, `zig`, `deno`, `elm`, `laravel-php` (`laravel`), `laravel-go`, and `laravel-rust`.
- **Nixpkgs-only templates:** all other templates use nixpkgs packages by explicit policy — see [Template policy](template-policy.md). In particular, `swift`, `elixir`, and `hashi` have no crucible pins, so `crucible update` / `pin` fail with an explanation and `crucible doctor` prints an info line only.

## `crucible init` and `crucible add`

### Detect files in an existing project

```sh
nix run github:kiyors/crucible -- init          # write flake.nix from detected project files
nix run github:kiyors/crucible -- init --force  # overwrite an existing flake.nix
```

`crucible init` scans the current directory (offline) and writes a `flake.nix` backed by `crucible.lib.${system}.toolchain { dir = ./.; }` (with `rust.manifest = rust-manifest` for unpinned Rust channels), which resolves every detected language file:

| Project file                            | Toolchain generated                                                                 |
| --------------------------------------- | ----------------------------------------------------------------------------------- |
| `rust-toolchain.toml`, `rust-toolchain` | `rust.fromToolchainFile` (adds `rust-manifest` input for unpinned channels)         |
| `package.json`                          | `node.fromPackageJson` (also reads `.node-version` / `.nvmrc`)                      |
| `deno.json`, `deno.jsonc`               | `deno.toolchain { }`                                                                |
| `elm.json`                              | `elm.fromElmJson` (reads `elm-version`)                                             |
| `pyproject.toml`                        | `python.fromPyprojectToml` (also reads `.python-version`)                           |
| `.python-version` alone                 | `python.fromPythonVersion`                                                          |
| `go.mod`                                | `go.fromGoMod` (requires a `go` directive)                                          |
| `build.zig.zon`                         | `zig.fromBuildZigZon`, or `zig.toolchain { }` when `.minimum_zig_version` is absent |

> [!TIP]
> In a git repo, remember to `git add` newly created files (like `flake.nix` or `.node-version`) so Nix flakes can see them. A `.nvmrc` or `.node-version` without `package.json` is skipped with a note because `fromPackageJson` requires `package.json`.

### Start from a template

```sh
crucible init my-project node   # create my-project/ using the node template
crucible add python             # apply the python template in the current directory
```

Both commands validate the template name locally and default to `empty`.

## Overlay (`overlays.default`)

```nix
pkgs = import nixpkgs {
  inherit system;
  overlays = [ crucible.overlays.default ];
};
```

Exposes everything under `pkgs.crucible`:

- `pkgs.crucible.cli`, `pkgs.crucible.cli-full`
- `pkgs.crucible.rust.{stable,nightly,cargo}`, `.toolchain { ... }`, `.fromToolchainFile { ... }`
- `pkgs.crucible.node.{lts,current}`, `.toolchain { ... }`, `.fromPackageJson { ... }`
- `pkgs.crucible.python.latest`, `.toolchain { ... }`, `.fromPythonVersion { ... }`, `.fromPyprojectToml { ... }`
- `pkgs.crucible.go.stable`, `.toolchain { ... }`, `.fromGoMod { ... }`
- `pkgs.crucible.zig.toolchain { ... }`, `.fromBuildZigZon { ... }`
- `pkgs.crucible.deno.toolchain { ... }`
- `pkgs.crucible.elm.toolchain { ... }`, `.fromElmJson { ... }`
- `pkgs.crucible.laravel.toolchain { ... }`
- `pkgs.crucible.llvm.toolchain { ... }`
- `pkgs.crucible.lean.toolchain { ... }`
- `pkgs.crucible.tsrs.toolchain { ... }`
- `pkgs.crucible.blaze.toolchain { ... }` (arm64 systems only)
