[← Back to README](../README.md) · [Template policy](template-policy.md)

# Templates & Overlay

Starter flakes live in [`templates/`](../templates) and are declared in [`templates.nix`](../templates.nix). `coffee init` and `coffee add` use the exact same template names with no second flake input.

## Starter templates

```sh
nix flake init -t github:kiyors/coffee            # Rust (the `default` template)
nix flake init -t github:kiyors/coffee#bun        # Bun
nix flake init -t github:kiyors/coffee#c-cpp      # C/C++
nix flake init -t github:kiyors/coffee#deno       # Deno
nix flake init -t github:kiyors/coffee#elixir     # Elixir
nix flake init -t github:kiyors/coffee#elm        # Elm
nix flake init -t github:kiyors/coffee#empty      # Empty
nix flake init -t github:kiyors/coffee#go         # Go
nix flake init -t github:kiyors/coffee#hash       # HashiCorp tools
nix flake init -t github:kiyors/coffee#java       # Java
nix flake init -t github:kiyors/coffee#jupyter    # Jupyter
nix flake init -t github:kiyors/coffee#kotlin     # Kotlin
nix flake init -t github:kiyors/coffee#laravel-go   # Laravel (Go stack)
nix flake init -t github:kiyors/coffee#laravel-php  # Laravel (PHP stack)
nix flake init -t github:kiyors/coffee#laravel-rust # Laravel (Rust stack)
nix flake init -t github:kiyors/coffee#nim        # Nim
nix flake init -t github:kiyors/coffee#node       # Node.js
nix flake init -t github:kiyors/coffee#nix        # Nix
nix flake init -t github:kiyors/coffee#odin       # Odin
nix flake init -t github:kiyors/coffee#php        # PHP
nix flake init -t github:kiyors/coffee#python     # Python + uv
nix flake init -t github:kiyors/coffee#rust       # Rust
nix flake init -t github:kiyors/coffee#scala      # Scala
nix flake init -t github:kiyors/coffee#shell      # Shell
nix flake init -t github:kiyors/coffee#swift      # Swift
nix flake init -t github:kiyors/coffee#uv         # Python (uv)
nix flake init -t github:kiyors/coffee#zig        # Zig
```

### Aliases

| Alias      | Target         |
| ---------- | -------------- |
| `#c`       | `#c-cpp`       |
| `#cpp`     | `#c-cpp`       |
| `#laravel` | `#laravel-php` |

- `default` ships a `devShell` + `packages.default` (`buildRustPackage`), `rust-toolchain.toml`, and `.envrc`. Every other template is dev-shell-only.
- **13 coffee-pinned templates:** `default`, `rust`, `node`, `bun`, `python`, `uv`, `go`, `zig`, `deno`, `elm`, `laravel-php` (`laravel`), `laravel-go`, and `laravel-rust`.
- **Nixpkgs-only templates:** all other templates use nixpkgs packages by explicit policy — see [Template policy](template-policy.md). In particular, `swift`, `elixir`, and `hashi` have no coffee pins, so `coffee update` / `pin` fail with an explanation and `coffee doctor` prints an info line only.

## `coffee init` and `coffee add`

### Detect files in an existing project

```sh
nix run github:kiyors/coffee -- init          # write flake.nix from detected project files
nix run github:kiyors/coffee -- init --force  # overwrite an existing flake.nix
```

`coffee init` scans the current directory (offline) and writes a `flake.nix` backed by `coffee.lib.${system}.toolchain { dir = ./.; }` (with `rust.manifest = rust-manifest` for unpinned Rust channels), which resolves every detected language file:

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
coffee init my-project node   # create my-project/ using the node template
coffee add python             # apply the python template in the current directory
```

Both commands validate the template name locally and default to `empty`.

## Overlay (`overlays.default`)

```nix
pkgs = import nixpkgs {
  inherit system;
  overlays = [ coffee.overlays.default ];
};
```

Exposes everything under `pkgs.coffee`:

- `pkgs.coffee.cli`, `pkgs.coffee.cli-full`
- `pkgs.coffee.rust.{stable,nightly,cargo}`, `.toolchain { ... }`, `.fromToolchainFile { ... }`
- `pkgs.coffee.node.{lts,current}`, `.toolchain { ... }`, `.fromPackageJson { ... }`
- `pkgs.coffee.python.latest`, `.toolchain { ... }`, `.fromPythonVersion { ... }`, `.fromPyprojectToml { ... }`
- `pkgs.coffee.go.stable`, `.toolchain { ... }`, `.fromGoMod { ... }`
- `pkgs.coffee.zig.toolchain { ... }`, `.fromBuildZigZon { ... }`
- `pkgs.coffee.deno.toolchain { ... }`
- `pkgs.coffee.elm.toolchain { ... }`, `.fromElmJson { ... }`
- `pkgs.coffee.laravel.toolchain { ... }`
- `pkgs.coffee.llvm.toolchain { ... }`
- `pkgs.coffee.lean.toolchain { ... }`
- `pkgs.coffee.tsrs.toolchain { ... }`
- `pkgs.coffee.blaze.toolchain { ... }` (arm64 systems only)
