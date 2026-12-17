[← Back to README](../README.md) · [Templates](templates.md)

# Node.js

Crucible packages official `nodejs.org` builds with [Vite+](https://viteplus.dev) (`vp`) next to them — configured to use the shell's Node.js instead of downloading its own — plus optional pinned package managers (`pnpm`, `yarn`, `bun`) and `tsrs`.

## Toolchain attributes

| Attribute          | Value                                                               |
| ------------------ | ------------------------------------------------------------------- |
| `.node`            | Node.js alone (`node`, `npm`, `npx`, and `corepack` before Node 25) |
| `.vite-plus`       | `vp` wrapped for this Node.js, or `null` (`vitePlus = false`)       |
| `.packageManager`  | Included package manager derivation, or `null`                      |
| `.tsrs`            | Pinned `tsrs` (`bin/tsrs` and `bin/tsrs-lint`), or `null`           |
| `.buildNpmPackage` | nixpkgs' `buildNpmPackage` overridden onto this Node.js             |

## API

### `toolchain`

```nix
crucible.lib.${system}.node.toolchain {
  version ? "lts";        # "lts", "current", "lts/<codename>", a line ("24"), an npm range
                          # ("^22.12.0 || >=24") or an exact release, pinned in data/node/;
                          # any other exact release ("24.11.0") with `shasums` or `sha256`
  vitePlus ? true;        # include vp, set up for this Node.js
  packageManager ? null;  # "pnpm@12", range ("pnpm@^10"), exact pinned release, or derivation
  tsrs ? false;           # include the pinned tsrs (tsrs and tsrs-lint)
  shasums ? null;         # release SHASUMS256.txt as a file (a `flake = false` input)
  sha256 ? null;          # or that file's hash, fetched at evaluation time
}
```

- Pins hold the newest release of each line the Node.js release schedule still supports (22, 24 and 26 today). Ranges resolve offline to the newest matching pin.
- For an unpinned release, run `nix run github:kiyors/crucible#crucible-full -- pin node <version>` to print the GPG-verified `SHASUMS256.txt` flake input and `sha256`.

### `fromPackageJson`

```nix
crucible.lib.${system}.node.fromPackageJson {
  file = ./package.json;
  vitePlus ? true;
  packageManager ? null; # override package.json's spec, e.g. a derivation for an exact release
  tsrs ? false;
  shasums ? null;
  sha256 ? null;
}
```

**Version resolution order:**

1. `devEngines.runtime` (entry named `"node"`)
2. `.node-version` or `.nvmrc` next to `package.json` (in that order — explicit pins beat `engines.node`)
3. `engines.node`
4. Pinned LTS fallback

**Package manager resolution order:**

1. Explicit `packageManager` argument (overrides the file)
2. `packageManager` field in `package.json`
3. `devEngines.packageManager`

## Package managers

Pinned in `data/node/package-managers.json` and wrapped to run on the toolchain's Node.js:

| Manager | Pin policy & verification                                                                                     | Notes                                                                    |
| ------- | ------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------ |
| `pnpm`  | Every line upstream still releases (10, 11 and 12) is pinned (`pnpm@12.30.0` today); GitHub asset attestation | Also installs `pn`, `pnx`, and `pnpx` aliases (needed on Node 25+)       |
| `bun`   | Supported major (`bun@1`) from `oven-sh/bun`'s `SHASUMS256.txt`                                               | Needs no nixpkgs `bun`                                                   |
| `yarn`  | Verified against npm registry integrity hashes; falls back to nixpkgs (`yarn`, `yarn-berry_4`) for ranges     | Exact versions neither has fail at eval time (pass a derivation instead) |
| `npm`   | Ships inside Node.js                                                                                          | Needs no separate pin                                                    |

## `devShell`

```nix
devShells.default = pkgs.mkShell {
  packages = [
    (crucible.lib.${system}.node.fromPackageJson { file = ./package.json; })
  ];
};
```

Crucible's `vp` never downloads or manages Node.js:

- Sets `VP_ENV_FORBIDDEN=1` and unsets `VP_HOME` in the setup hook.
- Stores its own state in `~/.local/share/crucible/vite-plus` seeded with a `system_first` `config.json`.
- Marks `.vp-setup-complete` so no shims or shell profile edits happen.

## Package builds

Use `.buildNpmPackage` with `importNpmLock` so dependencies fetch by `package-lock.json` integrity hashes with no `npmDepsHash`:

```nix
(crucible.lib.${system}.node.toolchain { }).buildNpmPackage {
  pname = "my-app";
  version = "0.1.0";
  src = ./.;
  npmDeps = pkgs.importNpmLock { npmRoot = ./.; };
  npmConfigHook = pkgs.importNpmLock.npmConfigHook;
}
```

For pnpm projects, pass the toolchain's `.packageManager` as `pnpm` to nixpkgs' `fetchPnpmDeps` and `pnpmConfigHook`.

## Home Manager

```nix
programs.crucible.node = {
  enable = true;
  # package = inputs.crucible.lib.${pkgs.stdenv.hostPlatform.system}.node.toolchain { version = "24"; };
  extraPackages = [ pkgs.typescript ];
  npmPrefix = ".npm-global";       # NPM_CONFIG_PREFIX (avoids read-only store on npm install -g)
  pnpmHome = ".local/share/pnpm";  # PNPM_HOME, adding $PNPM_HOME/bin to PATH
};
```

## How a toolchain is built

1. `lib/node/toolchain.nix` resolves the Node.js release from `data/node/node.json` or a `SHASUMS256.txt`.
2. `lib/node/node.nix` unpacks the official tarball (`autoPatchelf` with `--no-sort` where supported on Linux; `dontStrip` preserves macOS signatures).
3. `lib/node/vite-plus.nix` lays out `vp` and its JS packages from its pnpm lockfile (`fetchurl` per package integrity hash), wrapped per Node.js.
4. `symlinkJoin` combines `node`, `vp`, the package manager, and optional `tsrs` with the setup hook.

## `tsrs`

[tsrs](https://github.com/oxc-project/tsrs) is a Rust drop-in replacement for the TypeScript 7 compiler (`tsc`) and language server (`tsrs --lsp`), packaged from its per-platform npm binaries (`@tsrs/linux-x64-gnu`, `@tsrs/linux-arm64-gnu`, `@tsrs/darwin-arm64`) with no Node.js runtime needed.

- `bin/tsrs`: compiler (`tsc` options + `--fast`, plus `tsrs --lsp`)
- `bin/tsrs-lint`: `tsrs --lint` backend for [Oxlint](https://oxc.rs) type-aware rules (`OXLINT_TSGOLINT_PATH`)
- `.version`: the selected release's version (by default `latest`, the newest in the window)

### Inside a Node.js toolchain vs. standalone

If your shell already uses `node.toolchain` or `node.fromPackageJson`, pass `tsrs = true`:

```nix
devShells.default = pkgs.mkShell {
  packages = [
    (crucible.lib.${system}.node.fromPackageJson {
      file = ./package.json;
      tsrs = true;
    })
  ];
};
```

For standalone `tsrs` without Node.js (or pinning its `version` explicitly):

```nix
crucible.lib.${system}.tsrs.toolchain {
  version ? "latest";  # "latest", a line such as "7.1", or an exact pinned release
}
```

The pin keeps a window of recent releases; `tsrs = true` in a Node.js toolchain follows `latest`. See [Pinned versions](versions.md) for staying on a specific release.

### Home Manager (`tsrs`)

```nix
programs.crucible.tsrs.enable = true;
```

### How `tsrs` is built

`lib/tsrs/tsrs.nix` unpacks the platform package into `$out/lib/tsrs` whole (so the binary finds bundled `lib.*.d.ts` files beside its real path) and symlinks `bin/tsrs`, patching `glibc` and `libgcc_s` on Linux.
