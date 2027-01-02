[← Back to README](../README.md) · [Templates](templates.md)

# Rust

Coffee builds Rust toolchains straight from official `static.rust-lang.org` channel manifests with [huacnlee/cargo](https://github.com/huacnlee/cargo) as `cargo` (a Cargo fork whose projects and git worktrees share one size-bounded build directory under `~/.cargo/targets`, with `CARGO_FORK_AUTO_UPDATE=0` inside the read-only store). The fork is pinned once in `data/rust/cargo.json` and is not a `version` argument; see [Pinned versions](versions.md).

## Toolchain attributes

| Attribute        | Value                                                                                 |
| ---------------- | ------------------------------------------------------------------------------------- |
| `.stock`         | Same components with the channel's own `cargo`                                        |
| `.rustPlatform`  | `makeRustPlatform` over `.stock`, for `buildRustPackage`                              |
| `.rust-analyzer` | Channel's `rust-analyzer` built for its `rustc` (`null` if missing or excluded)       |
| `.rustSrcPath`   | Path for `RUST_SRC_PATH` (`null` without `rust-src`); also exported by the setup hook |
| `.blaze`         | Pinned `blaze` when `blaze = true` on `aarch64-linux`/`aarch64-darwin`, or `null`     |
| `.forge`         | Pinned `forge` when `forge = true` and the window backs this `rustc`, or `null`       |
| `.tombi`         | `pkgs.tombi` when `tombi = true` (default), or `null`                                 |

> [!NOTE]
>
> - **Cross-compiling:** Request the native package set and pass `targets = [ "aarch64-unknown-linux-musl" ]`. Calling `pkgsCross.*` directly fails with a hint.
> - **Package builds vs. dev shells:** The fork ignores `CARGO_TARGET_DIR` and builds in `./target` and `~/.cargo/targets`, which does not fit the Nix sandbox. Use `toolchain.rustPlatform.buildRustPackage` (`.stock` cargo + same `rustc`). `.rustPlatform`'s `rustLibSrc`, `rustcSrc`, and `rustVendorSrc` helpers require source-built rustc and are unavailable.

## API

### `toolchain`

```nix
coffee.lib.${system}.rust.toolchain {
  channel ? "stable";   # "stable" | "beta" | "nightly", pinned in data/rust/;
                        # or any rustup channel ("1.99", "1.99.0", "nightly-2026-11-01")
                        # with `manifest` or `sha256`
  components ? [ "rustc" "rust-std" "rust-src" "clippy" "rustfmt" "llvm-tools" ];
  targets ? [ ];        # e.g. [ "wasm32-unknown-unknown" "aarch64-unknown-linux-musl" ]
  exclude ? [ ];        # components to leave out (see below)
  blaze ? false;        # include pinned blaze on arm64 systems (skipped on x86_64-linux)
  forge ? false;        # include pinned forge when a pinned release backs this rustc
  tombi ? true;         # include tombi (TOML formatter/linter/LSP from nixpkgs)
  manifest ? null;      # channel-rust-<channel>.toml as a file
  sha256 ? null;        # or that file's hash, fetched at evaluation time
}
```

- `components` uses rustup names (`clippy`, `rust-analyzer`, `rustc-codegen-cranelift`, ...) and **replaces** the default list.
- `"cargo"` is ignored (the fork's `cargo` is always added); `rust-analyzer` is added automatically whenever the channel ships it.

### `fromToolchainFile`

Reads `channel`, `profile`, `components`, and `targets` from `rust-toolchain.toml` (or legacy one-line `rust-toolchain`). Also accepts `exclude`, `blaze`, `forge`, and `tombi` (kept out of `.stock` and `.rustPlatform`).

For a numbered channel, lock its manifest as a `flake = false` input so `nix flake update` tracks patch releases in that series with no hash to paste:

```nix
{
  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    coffee = {
      url = "github:kiyors/coffee";
      inputs.nixpkgs.follows = "nixpkgs";
    };
    # Must match `channel` in rust-toolchain.toml.
    rust-manifest = {
      url = "https://static.rust-lang.org/dist/channel-rust-1.99.toml";
      flake = false;
    };
  };

  outputs =
    { nixpkgs, coffee, rust-manifest, ... }:
    let
      forAllSystems = nixpkgs.lib.genAttrs [ "x86_64-linux" "aarch64-linux" "aarch64-darwin" ];
      rustFor =
        system:
        coffee.lib.${system}.rust.fromToolchainFile {
          file = ./rust-toolchain.toml;
          manifest = rust-manifest;
        };
    in
    {
      devShells = forAllSystems (system: {
        default = nixpkgs.legacyPackages.${system}.mkShell { packages = [ (rustFor system) ]; };
      });

      packages = forAllSystems (system: {
        default = (rustFor system).rustPlatform.buildRustPackage {
          pname = "my-app";
          version = "0.1.0";
          src = ./.;
          cargoLock.lockFile = ./Cargo.lock;
        };
      });
    };
}
```

- `"stable"`, `"beta"`, and `"nightly"` need neither `manifest` nor `sha256`.
- For numbered channels, coffee checks the manifest version against the requested series at evaluation time so stale inputs fail early.

## Leaving components out

Every component except `rustc` and `rust-std` is optional:

- **`components`**: replaces the defaults (`components = [ "rustc" "rust-std" "rust-src" "rustfmt" ];`).
- **`profile = "minimal"`**: in `rust-toolchain.toml`, starts from `rustc`, `rust-std`, and `cargo` only.
- **`exclude`**: removes components after defaults or profiles resolve (matching either `clippy` or `clippy-preview`; missing components are ignored):

  ```nix
  coffee.lib.${system}.rust.fromToolchainFile {
    file = ./rust-toolchain.toml;
    exclude = [ "rust-docs" "rust-analyzer" ]; # drops ~75 MB rust-analyzer
  }
  ```

| Request                         | Result                                                 |
| ------------------------------- | ------------------------------------------------------ |
| Missing `rustc` or `rust-std`   | Evaluation error naming the missing component          |
| `exclude = [ "cargo" ]`         | Evaluation error (use `.stock` for upstream cargo)     |
| Missing `rust-src`              | Works; `.rustSrcPath` is `null` and no setup hook runs |
| `exclude = [ "rust-analyzer" ]` | Works; `.rust-analyzer` is `null`                      |

## `devShell`

```nix
devShells.default = pkgs.mkShell {
  packages = [
    (coffee.lib.${system}.rust.toolchain {
      targets = [ "wasm32-unknown-unknown" ];
    })
  ];
};
```

## Home Manager

```nix
{ inputs, pkgs, ... }:
{
  imports = [ inputs.coffee.homeManagerModules.default ];

  programs.coffee.rust = {
    enable = true;
    # package = inputs.coffee.lib.${pkgs.stdenv.hostPlatform.system}.rust.toolchain { ... };
    extraPackages = [ pkgs.cargo-edit pkgs.bacon ];
    gc = {
      max-size = "auto";
      shared-max-size = "50 GiB";
    };
    settings.net.git-fetch-with-cli = true;
  };
}
```

- Setting `gc` or `settings` makes Home Manager manage `~/.cargo/config.toml` (migrate existing entries into `settings` first).
- Warns if `CARGO_INCREMENTAL=0`, `CARGO_TARGET_DIR`, or `RUSTC_WRAPPER` (such as `sccache`/`kache`) is set in session variables.
- Leaves `RUST_SRC_PATH` unset globally so `rust-analyzer` resolves the standard library from each project's active `rustc`.

## How a toolchain is built

1. `lib/rust/toolchain.nix` resolves the channel to a manifest (`data/rust/*.json`, `manifest`, or `sha256`).
2. `lib/rust/components.nix` builds one derivation per component tarball (patching host binaries on Linux with `autoPatchelf` and routing `gcc-ld/ld.lld` through nixpkgs' ld wrapper).
3. A sysroot joins components with symlinks, keeping real copies of `bin/*` and `librustc_driver` so `rustc` and tools resolve their sysroot properly.
4. `huacnlee/cargo` (or the channel's `cargo` for `.stock`) is joined on top. Component derivations are keyed only by tarball, so multiple toolchains on the same release share one `rustc` copy.

## `blaze` (experimental, arm64-only)

[blaze](https://github.com/indexable-inc/blaze) is a young cargo replacement (`blaze build`, `check`, `run`, `test`, `clean`) that compiles crates and std directly with its own pinned Rust nightly. **Keep `cargo check` or CI as the final word.**

- **Platforms:** `aarch64-linux` and `aarch64-darwin` only (`lib.<system>.blaze.systems`; no `x86_64-linux`).
- **Requirements:** glibc ≥ 2.34 on Linux, a C compiler (`cc`/`clang`/`gcc`) on `PATH` for linking, and user namespaces or Landlock on Linux.
- **Not in default toolchains:** `blaze` is opt-in via `blaze = true` inside `rust.toolchain` / `rust.fromToolchainFile` (skipped cleanly on `x86_64-linux`, kept out of `.stock` and `.rustPlatform`), or standalone:

```nix
coffee.lib.${system}.blaze.toolchain {
  version ? "latest";  # "latest", a line such as "0.20261127", or an exact release in the window
}
# packages.${system}.blaze is the same package.
```

> [!NOTE]
> `nixpkgs.blaze` is an unrelated C++ math library; this is `indexable-inc/blaze`. The pin keeps a window of recent releases in `data/blaze/blaze.json`, refreshed on request with `coffee-full update blaze [--version <x.y.z>]` (not part of `update all`). On first run, `bin/blaze` seeds `$HOME/.blaze/v2/toolchain` from `$out/share/blaze/toolchain`.

### Home Manager (`blaze`)

```nix
programs.coffee.blaze = {
  enable = true;
  extraPackages = [ pkgs.clang ];  # a C compiler for linking, if not already on PATH
};
```

## `forge` (experimental, opt-in)

[forge](https://github.com/0xtlt/forge) is a drop-in `cargo` replacement that swaps rustc's LLVM codegen for its own backend and shares compiled crates through a content-addressed store (`~/.forge/store`). **It is not the default Rust builder: keep `cargo check` or CI as the final word.**

- **Platforms:** all coffee systems (`x86_64-linux`, `aarch64-linux`, `aarch64-darwin`).
- **One backend per rustc release:** forge's backend is a plugin for one exact `rustc`. `data/rust/forge.json` records the releases each forge release backs; the wrapper installs the matching backend and rejects any other toolchain at evaluation time.
- **Aliases:** installs both `forge` and `rforge` (matching upstream `v0.2.3+`, useful when Foundry's `forge` is on `PATH`).
- **Opt-in inside a toolchain:** pass `forge = true` to `rust.toolchain` or `rust.fromToolchainFile` (skipped cleanly as `null` when no pinned release backs the toolchain's `rustc`, and kept out of `.stock` and `.rustPlatform`).
- **Standalone:**

```nix
coffee.lib.${system}.rust.forge {
  toolchain ? coffee.lib.${system}.rust.stable;  # any coffee Rust toolchain
  version ? "latest";                              # "latest", a line ("0.2"), or an exact release
}
# packages.${system}.forge is forge over rust.stable. It exists only while the
# pinned forge release backs the pinned stable rustc; use the function above
# (or `rust.forgeSupports toolchain`) for anything else.
```

`forge` compiles with the toolchain's `.stock` cargo and rustc, passed as `FORGE_CARGO`, `FORGE_RUSTC`, and `FORGE_BACKEND`. The fork's `cargo` is not used, because it redirects target directories. `latest` and a line pick the newest window release that backs the toolchain's rustc, so a toolchain is not left without a backend as soon as the stable rustc pin moves; an exact version is taken as written and fails at evaluation if it does not cover the toolchain, listing the releases that do. `rust.forgeSupports toolchain` lets a flake leave the package out instead.

```sh
forge build        # cargo build through the forge backend (or `rforge build`)
forge check
forge test --fast  # parallel per-process test runner (or `forge nextest run`)
forge cache doctor # inspect workspace incremental storage and disk budgets
forge doctor       # verify the backend, rustc, and store
```

### Home Manager (`forge`)

```nix
programs.coffee.forge = {
  enable = true;
  turbo = true;              # sets FORGE_TURBO=1 (fast no-op, CGU cache, auto linker)
  store.maxSize = "20G";     # [store] max_size background GC threshold
  store.incrMaxSize = "512M"; # [store] incr_max_size incremental session LRU budget
  # settings.build.linker = "auto";
  # extraPackages = [ pkgs.mold ];
};
```

Because forge opens `$FORGE_HOME/config.toml` with `O_NOFOLLOW` and requires a regular `0600` file (`nlink == 1`) inside a `0700` directory, Home Manager writes it atomically during activation instead of symlinking it through `home.file`. When both `programs.coffee.rust.gc` and `programs.coffee.forge` are enabled, Home Manager warns that forge (wrapping `.stock` cargo) prints `warning: unused config key build.gc` and manages its own budget in `$FORGE_HOME/config.toml`.

> [!NOTE]
> `data/rust/forge.json` keeps a window of recent releases, each with the rustc releases its archive backs. `coffee-full update forge [--version <x.y.z>]` refreshes it (verifying `manifest.json.sig` and `SHA256SUMS.txt.sig` against the OpenSSH key vendored in `data/rust/forge-allowed-signers`), and it is part of `update all` so the window moves with the stable rustc. Forge keeps its store under `$HOME/.forge`, so a sandboxed build needs a writable `HOME`.
>
> **Observed trade-offs (v0.2.4, aarch64-darwin):** forge shines on multi-worktree dev and `opt-level = "s"` / optimized-dep builds (e.g. `Chromalayer` dev: 3.3× faster, −30% binary; release with `lto = "fat"` and `opt-level = "s"`: 2.5× faster, −3.4% binary; 0 LLVM fallbacks), whereas LLVM `-Oz` still produces smaller binaries for `opt-level = "z"` crates (`coffee-full`: 2.4× faster build, +18.9% binary size).
