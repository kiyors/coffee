[← Back to README](../README.md) · [Templates](templates.md)

# Laravel CLI

[Laravel CLI](https://github.com/laravel/cli) (`laravel`) is a single native binary for scaffolding and running Laravel applications in **PHP**, **Go**, and **Rust** (`laravel new`, `laravel dev`, `laravel <command>`). Crucible pins prebuilt release archives from [laravel/cli-releases](https://github.com/laravel/cli-releases).

## Templates by stack

Crucible provides three starter templates matching the three `laravel/cli` stacks:

| Template        | Alias      | Included tools                                                                    | Usage                    |
| --------------- | ---------- | --------------------------------------------------------------------------------- | ------------------------ |
| `#laravel-php`  | `#laravel` | `laravel`, pinned `node`, `pkgs.php`, `pkgs.phpPackages.composer` (`mkShellNoCC`) | `laravel new app --php`  |
| `#laravel-go`   | —          | `laravel`, pinned `go`, pinned `node` (`mkShell`)                                 | `laravel new app --go`   |
| `#laravel-rust` | —          | `laravel`, pinned `rust`, pinned `node`, `openssl`, `pkg-config` (`mkShell`)      | `laravel new app --rust` |

Initialize any of them directly:

```sh
nix flake init -t github:kiyors/crucible#laravel-php   # or #laravel
nix flake init -t github:kiyors/crucible#laravel-go
nix flake init -t github:kiyors/crucible#laravel-rust
```

## API

```nix
crucible.lib.${system}.laravel.toolchain {
  version ? "latest";  # "latest", a line ("0.5"), or an exact release in the window
}
```

- `packages.${system}.laravel` exposes `laravel.toolchain { }` ready-made.
- The pin keeps a window of recent releases: `latest` and a line pick the newest, and any exact release still in the window resolves as written. Refresh it with `crucible update laravel` (included in `crucible update all`), or pin one explicitly with `--version`. A release that leaves the window fails at evaluation time with the ones that remain; see [Pinned versions](versions.md).

## Usage in `devShell`

### PHP stack

`laravel new --php` expects `php`, `composer`, and `node` on `PATH` (unless `--no-node` is passed):

```nix
devShells.default = pkgs.mkShellNoCC {
  packages = [
    (crucible.lib.${system}.laravel.toolchain { })
    (crucible.lib.${system}.node.toolchain { vitePlus = false; })
    pkgs.php
    pkgs.phpPackages.composer
  ];
};
```

### Go stack

```nix
devShells.default = pkgs.mkShell {
  packages = [
    (crucible.lib.${system}.laravel.toolchain { })
    (crucible.lib.${system}.go.toolchain { })
    (crucible.lib.${system}.node.toolchain { vitePlus = false; })
  ];
};
```

### Rust stack

```nix
devShells.default = pkgs.mkShell {
  packages = [
    (crucible.lib.${system}.laravel.toolchain { })
    (crucible.lib.${system}.rust.toolchain { })
    (crucible.lib.${system}.node.toolchain { vitePlus = false; })
    pkgs.openssl
    pkgs.pkg-config
  ]
  ++ pkgs.lib.optionals pkgs.stdenv.hostPlatform.isDarwin [ pkgs.libiconv ];
};
```

## Home Manager

```nix
programs.crucible.laravel = {
  enable = true;
  extraPackages = [ pkgs.php pkgs.phpPackages.composer ];
};
```

## How the package is built

1. `crates/pins/src/update/laravel.rs` fetches the latest release from `laravel/cli-releases`, verifies `sha256.sum` against the asset digest GitHub recorded, and merges it into the window in `data/laravel/laravel.json` (ordered by publish date, up to five kept).
2. `lib/laravel/laravel.nix` unpacks `laravel-cli-<triple>.tar.xz` and installs `bin/laravel`. On Linux, `autoPatchelf` points it at the store's `glibc` and `libgcc_s`.
