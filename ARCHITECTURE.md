# Architecture

Coffee and Co (`coffee`) builds language toolchains for Nix from each language's own upstream release artifacts.
It never builds them from source or goes through another overlay. It covers Rust (with `forge` and `blaze`), Node.js
(with Vite+), Deno, Elm, Python (with uv), Go, Zig, Laravel CLI, LLVM, Lean 4 and the tsrs type checker, each in its own `lib/<lang>/`, `data/<lang>/` and
`tests/<lang>/`. This
file explains how the pieces fit together. The README covers how to use them.

## The big picture

```
upstream release metadata          coffee CLI (crates/)          Nix (lib/)
static.rust-lang.org manifests ─┐
huacnlee/cargo SHA256SUMS ──────┼─ coffee update ─► data/rust/*.json ─► components ─► sysroot ─► toolchain
                                │   (trim, hash, validate,                 (one drv per    (symlinks +   (+ fork cargo,
                                │    write atomically)                      tarball)        real copies)   or .stock)
project files ──────────────────┴────────────────────────────────────► fromToolchainFile (rust-toolchain.toml)

nodejs.org index + SHASUMS256 ──┐
Release schedule.json ──────────┼─ coffee update ─► data/node/node.json ──────► node (one drv per release)
vp-checksums.txt + lockfile ────┤   node               data/node/vite-plus.json ─► vp + node_modules ─┐
                                │                                                  (one fetch per pkg) ├► toolchain
project files ──────────────────┴────────────────────────────────────► fromPackageJson (package.json)  ┘

denoland/deno releases ──────────┐
denoland/deno GitHub digests ───┴─ coffee update ─► data/deno/deno.json ─► deno (one drv)
npm @elm_binaries tarballs ────┐
  npm signature on integrity ─┴─ coffee update ─► data/elm/elm.json ────► elm (one drv)
project files ─────────────────┴────────────────────────────────────────► fromElmJson (elm.json)
release-cycle.json ─────────────┐
python-build-standalone ────────┼─ coffee update ─► data/python/python.json ──► cpython (one drv per release)
  SHA256SUMS                    │   python             data/python/uv.json ──────► uv ─┐
uv sha256.sum ──────────────────┤                                                      ├► toolchain
project files ──────────────────┴──────────► fromPythonVersion / fromPyprojectToml ───┘
go.dev release index ───────────┬─ coffee update ─► data/go/go.json ─────────► go (one drv per release)
                                │   go
project files ──────────────────┴────────────────────────────────────► fromGoMod (go.mod, go.work)
ziglang.org index ──────────────┼─ coffee update ─► data/zig/zig.json ──────► zig (one drv per release)
project files ──────────────────┴────────────────────────────────────► fromBuildZigZon (build.zig.zon)
npm registry @tsrs/* integrity ──── coffee update ─► data/tsrs/tsrs.json ────► tsrs (one drv)
llvm/llvm-project GitHub releases ─┐
  GitHub asset digests             ┴─ coffee update ─► data/llvm/llvm.json ──► llvm (one drv, wrapped clang)
leanprover/lean4 GitHub releases ──┐
  GitHub asset digests             ┴─ coffee update ─► data/lean/lean.json ──► lean (one drv)
```

The design rests on two ideas:

1. **Upstream metadata is pinned as data, and Nix only reads it.** The CLI fetches and trims
   upstream metadata and converts its hashes to SRI. Evaluating pinned releases is offline and
   imports JSON only; `sha256` for an unpinned Rust channel or Node.js release is the exception,
   where `builtins.fetchurl` fetches the manifest or `SHASUMS256.txt` at evaluation time and
   checks it against that hash.
2. **One derivation per upstream artifact.** Toolchains are cheap joins over shared component
   derivations, so a second toolchain on the same release costs a symlink tree and a few copies
   instead of a second unpack.

## Code map

### Entry points

- `flake.nix`: the public surface. `packages`, `apps`, `lib`, `checks`, `overlays`,
  `homeManagerModules` and `templates`, for the systems in `lib/common/systems.nix`. It does no
  work of its own. Everything goes through `default.nix`.
- `default.nix`: `{ pkgs } -> { rust, node, deno, elm, python, go, zig, tsrs, laravel, llvm, lean, blaze, toolchain, cli, cli-full }`, everything coffee provides for one nixpkgs
  instance. The flake, the overlay (`overlay.nix` → `pkgs.coffee`) and non-flake users all
  call it, so there is exactly one place where the pieces are wired together. `lib/common/toolchain.nix`
  implements `coffee.lib.${system}.toolchain` (the composable devShell builder with `dir` auto-detection).
  `lib/java/`, `lib/kotlin/`, and `lib/android/` pin Eclipse Temurin LTS JDKs + Gradle
  (`data/java/`), universal `JetBrains/kotlin` releases (`data/kotlin/`), and Google Android SDK
  archives from `repository2-3.xml` (`data/android/`, `x86_64-linux` and `aarch64-darwin` only,
  SHA-1 SRI via `sri::sha1_from_hex`, no `androidenv` dependency).
- `lib/common/systems.nix`: the supported systems (`x86_64-linux`, `aarch64-linux`,
  `aarch64-darwin`), meaning the ones that both nixpkgs and the fork's releases support. The
  CLI's `HOSTS` in `crates/upstream/src/manifest.rs` must list the same systems in the same
  order.

### Rust (`lib/rust/`)

- `default.nix`: puts together the fork's cargo, the toolchain API, and the two ready-made
  toolchains (`stable`, and `nightly` with Cranelift).
- `cargo.nix`: the prebuilt huacnlee/cargo binary from `data/rust/cargo.json`. On Linux it runs
  `autoPatchelf`. It is wrapped with `CARGO_FORK_AUTO_UPDATE=0`, because the fork's self-update
  renames over its own binary, which the read-only store does not allow.
- `components.nix`: the low-level layer.
  - `component`: one tarball from the manifest, installed as a prefix, fetched by the manifest's
    hash. Host tools are patched on Linux. rust-std for other targets is left alone, because it
    holds that target's libraries.
  - **rust-lld wrapping (Linux):** rustc's bundled `gcc-ld/ld.lld` would bypass the nixpkgs ld
    wrapper, so binaries it links would get the FHS dynamic linker. It is routed through a copy
    of the nixpkgs bintools wrapper, with the libc and dynamic-linker `nix-support` files the
    wrapper reads.
  - `sysroot`: a `symlinkJoin` over the components, plus **real copies** of `bin/*` and
    `librustc_driver`. rustc derives its sysroot from where the driver library is loaded, and the
    tools find their libraries relative to their own path, so symlinks into a component would
    point them at the wrong tree. On Linux the copies get this tree's `lib/` first in their
    RUNPATH.
  - `canonical` / `hasComponent`: resolve the manifest's `renames` (`clippy` ↔
    `clippy-preview`), so callers can use either spelling.
- `toolchain.nix`: the public API.
  - `toolchain { channel, components, targets, exclude, blaze, manifest, sha256 }`
  - `fromToolchainFile { file, exclude, blaze, manifest, sha256 }`, which reads `rust-toolchain(.toml)`
    the way rustup does, profiles included
  - `resolveManifest` picks a pinned `data/rust/*.json`, an explicit `manifest` file (usually a
    `flake = false` input), or a `builtins.fetchurl` checked against `sha256`.
  - `assemble` applies `exclude`, adds rust-analyzer whenever the channel ships it, and builds
    the sysroot. It asserts at evaluation time that `rustc` and `rust-std` are present and that
    `cargo` is not excluded.
  - Each toolchain carries `.stock`, `.rustPlatform`, `.rust-analyzer`, `.rustSrcPath`,
    `.blaze` (pinned `blaze` when `blaze = true` on arm64, `null` otherwise) and `.base`, plus
    a setup hook that exports `RUST_SRC_PATH`, overwriting any inherited value so a dev shell's
    own sources always win.

### Node.js (`lib/node/`)

- `default.nix`: the toolchain API for one nixpkgs instance.
- `node.nix`: one official release (an entry of `data/node/node.json`, or one read from a
  `SHASUMS256.txt`), installed as upstream ships it. On Linux `autoPatchelf` runs, with
  `--no-sort` only where patchelf knows it: 0.19 and later sort program headers, which crashes
  the official node, and older ones (nixpkgs' stdenv has 0.15) reject the flag. `dontStrip`,
  because stripping would break the macOS signature. npm's shebangs point at this node.
- `vite-plus.nix`: `unwrapped` is the `vp` release archive (binary plus its sidecars) next to
  `node_modules`, built from `data/node/vite-plus.json` the way pnpm's isolated linker lays it
  out: `.pnpm/<id>/node_modules/<name>` per package, dependencies as relative symlinks. Each
  tarball is a `fetchurl` by its registry integrity, so there is no fixed-output hash to learn by
  building. Shebangs are left as `/usr/bin/env node`, so scripts run on the shell's node.
  `.vp-setup-complete` beside the binary stops vp's first-run self-install (shims, shell
  profiles), and `create/bin.js` is patched so `vp create` leaves the copied templates writable.
  `withNode` wraps it per Node.js: `VP_ENV_FORBIDDEN=1` (no managed Node.js or package
  manager), a `VP_HOME` of its own under `~/.local/share/coffee/vite-plus` seeded with a
  `system_first` `config.json` (Vite+ 1.7 only takes Node.js from PATH with that config, and only
  reads it from `VP_HOME` or the user's config directory), and the node appended to PATH.
- `semver.nix`: npm range matching (`^`, `~`, x-ranges, hyphens, `||`), enough to pick the
  newest pinned release for `engines.node` offline.
- `toolchain.nix`: the public API.
  - `toolchain { version, vitePlus, packageManager, tsrs, shasums, sha256 }`
  - `fromPackageJson { file, vitePlus, packageManager, tsrs, shasums, sha256 }`: `devEngines.runtime`, then
    `.node-version`/`.nvmrc`, then `engines.node`; `packageManager`, then `devEngines.packageManager`.
  - `resolve` turns "lts", "current", "lts/<codename>", a line, a range or an exact release into
    a pinned release, or reads one from `shasums` or a `builtins.fetchurl` checked against
    `sha256`. `shasumsUrl` must match the URL `pin node` prints.
  - `packageManagerFor` uses the pinned release of that major from
    `data/node/package-managers.json` (built by `lib/node/package-manager.nix`; pnpm and bun from
    their GitHub releases, yarn from npm registry tarballs) when it satisfies the requested
    range, then nixpkgs' build of that major when it
    does, and otherwise rejects the spec instead of silently substituting another release. A
    package can be passed directly for a release coffee does not pin. npm ships with node.
  - `assemble` asserts that Vite+'s `engines.node` allows the node, joins node, vp, the
    package manager and (when `tsrs = true`) `tsrs`, and adds a setup hook that sets
    `VP_ENV_FORBIDDEN=1` and unsets `VP_HOME`. Each toolchain carries `.node`, `.vite-plus`,
    `.packageManager`, `.tsrs` and `.buildNpmPackage` (nixpkgs' builder overridden onto the node).

### Deno (`lib/deno/`)

- `default.nix`: the toolchain API for one nixpkgs instance.
- `deno.nix`: one Deno release from `data/deno/deno.json`, the `deno` executable from the release
  zip, installed as upstream ships it; on Linux `autoPatchelf` runs. Deno is a separate runtime,
  not an npm package manager, so it lives in its own language: `lib/deno/`, `data/deno/` and
  `tests/deno/`, with `lib.<system>.deno.toolchain`.
- `toolchain.nix`: the public API.
  - `toolchain { version }` - `"latest"` (the newest pinned release), a major line (`"2"`), or an
    exact pinned release; anything else is an error rather than a silent substitution, like the
    package-manager pins.

### Python (`lib/python/`)

**Why python-build-standalone.** CPython's own release artifacts are source tarballs plus
macOS and Windows installers; python.org publishes no Linux binaries and its macOS `.pkg`
installs into `/Library/Frameworks`, so neither unpacks into a store path. nixpkgs builds CPython
from source, which is the thing coffee does not do. python-build-standalone (maintained by
Astral) publishes relocatable `install_only` archives of every supported line for all three
systems in each dated build, with a `SHA256SUMS` for the build. They are what `uv python
install` downloads, so coffee's Python is the same binary a uv user elsewhere gets. They bundle
OpenSSL, SQLite, Tcl/Tk and the rest, linking only glibc, libgcc_s and (up to 3.12) libcrypt on
Linux and only system libraries on macOS, so `autoPatchelf` on Linux is the only patching the binaries need. Conda's
builds and the `python-build` tarballs from pyenv were the alternatives: the first pulls in a
separate package ecosystem, the second builds from source.

- `default.nix`: the toolchain API for one nixpkgs instance.
- `python.nix`: one release (an entry of `data/python/python.json`, or one read from a
  `SHA256SUMS`), installed from its `install_only` archive. On Linux `autoPatchelf` runs.
  sysconfig (`_sysconfigdata_*.py`, `_sysconfig_vars_*.json` from 3.14, the config `Makefile`)
  still describes the build machine, so its `/install` prefix becomes the store path and clang,
  clang++ and the build's llvm-ar become `cc`, `c++` and `ar`, as uv does when it installs these
  builds; C extensions then build with the dev shell's compiler. An `EXTERNALLY-MANAGED` file
  (PEP 668) makes pip and `uv pip install --system` refuse the store with a pointer to a venv.
  `dontStrip`, because stripping would break the macOS signatures. The freethreaded builds are
  the same, one "t" further along: `bin/python3.14t`, the stdlib under `lib/python3.14t` and
  `include/python3.14t` (`bin/python3` is there too), and `toolchain.nix`'s `fromSha256sums`
  reads their `-freethreaded-` archive names.
- `uv.nix`: `unwrapped` is the `uv` and `uvx` binaries from uv's GitHub release (the glibc
  build, `autoPatchelf`ed on Linux). `withPython` wraps both for one Python with defaults for
  `UV_PYTHON` (that python3), `UV_NO_MANAGED_PYTHON=1` and `UV_PYTHON_DOWNLOADS=never`, the
  current spellings: uv 0.13 hides `UV_PYTHON_PREFERENCE=only-system`, which they replace.
- `pep440.nix`: PEP 440 specifier matching (`==`, `!=`, `~=`, `>=`, `<=`, `>`, `<`, `===`,
  `.*`, zero padding) plus uv's bare requests ("3", "3.14"), enough to pick the newest pinned
  release for `requires-python` offline. Pre-release specifiers are rejected.
- `toolchain.nix`: the public API.
  - `toolchain { version, uv, sha256sums }`: a `version` ending in "t" is the freethreaded
    line, pinned next to the GIL line of the same versions in `data/python/python.json`.
  - `fromPythonVersion { file, uv, sha256sums }`: the first entry of `.python-version`, with
    uv's `cpython@`/`cpython-` prefixes; a `3.14t` entry picks the freethreaded line. Other
    implementations are rejected.
  - `fromPyprojectToml { file, uv, sha256sums }`: `.python-version` beside it, then
    `project.requires-python`, then "3"; a `.python-version` outside `requires-python` fails.
  - `resolve` picks the newest pinned release a spec allows, or the newest one a `SHA256SUMS`
    has an archive of for every system. A spec ending in "t" looks only at the freethreaded
    releases and the others only at the GIL ones, since the two share versions. `releaseUrl` must match `release_url` in
    `crates/pins/src/update/python.rs`.
  - `assemble` joins python and uv, and adds a setup hook that exports `UV_PYTHON`,
    `UV_NO_MANAGED_PYTHON=1` and `UV_PYTHON_DOWNLOADS=never` and unsets `UV_MANAGED_PYTHON` and
    `UV_PYTHON_PREFERENCE`. Each toolchain carries `.python`, `.uv`, `.pythonVersion` and
    `.sitePackages`.

### Go (`lib/go/`)

- `default.nix`: the toolchain API for one nixpkgs instance.
- `go.nix`: one official release (an entry of `data/go/go.json`, or one built from `hashes`),
  unpacked into `share/go`, which is its GOROOT, with `bin/go` and `bin/gofmt` symlinked into
  it; go finds GOROOT from its resolved path. `dontFixup`: the tools are static Go binaries,
  stripping would break the macOS signatures, and `src/` holds ELF and Mach-O testdata that
  patchelf must not touch. `go.env` gets `GOTOOLCHAIN=local` instead of upstream's `auto`, so
  the default holds wherever the toolchain is installed. The setup hook sets `GOTOOLCHAIN=local`
  (the environment beats both `go.env` and `go env -w`) and unsets `GOROOT`. The official
  linker's default ELF interpreter is the FHS one, but cgo builds link externally through the
  nixpkgs cc wrapper, which sets the store's; `go-cgo` checks that.
- `toolchain.nix`: the public API.
  - `toolchain { version, hashes }` and `fromGoMod { file, hashes }`, which reads `toolchain`,
    then `go`, ignoring `toolchain default` and comments.
  - `resolve` turns "stable", a line or an exact release into a pinned release, or builds one
    from per-system `hashes` with URLs from `downloadUrl`, which must match `DL` in
    `crates/pins/src/update/go.rs`. For go.mod it reads a line or release as a minimum, as the go
    command does: the oldest pinned release that is the same or newer satisfies it, on a newer
    line when the one asked for is no longer pinned.
  - Each toolchain carries `.goroot` and `.buildGoModule` (nixpkgs' builder overridden onto
    it, with `CGO_ENABLED` in passthru for the builder's default). There is no gopls: Go
    releases do not ship one, and it does not have to match the Go it runs.

### Zig (`lib/zig/`)

- `default.nix`: the toolchain API for one nixpkgs instance.
- `zig.nix`: one official release (an entry of `data/zig/zig.json`), installed as upstream
  ships it: the executable and `lib/` side by side under `bin/`. No patching, no cross
  handling: zig runs where the build machine is, and a cross package set is rejected in
  `assemble`.
- `toolchain.nix`: the public API.
  - `toolchain { version }`: "stable" (the default, the line of the newest pinned release),
    a pinned line ("0.15") or a pinned exact release ("0.15.2"). Anything else is an
    evaluation error; `coffee update zig` pins the newest patch of every minor line in
    ziglang.org's `index.json`.
  - `fromBuildZigZon { file }`: reads `.minimum_zig_version` from `build.zig.zon` (the
    string form Zig writes since 0.13, or the tuple form before it) as a minimum: the pinned
    release of its line satisfies it when it is the same or newer. It never moves to another
    line, since Zig changes its language between 0.x lines.
  - `assemble` returns `zigFor release` directly, carrying `.version` and `.zig`.

### tsrs (`lib/tsrs/`)

- `default.nix`: the toolchain API for one nixpkgs instance.
- `tsrs.nix`: the selected release from `data/tsrs/tsrs.json`, from the per-platform npm package
  (`@tsrs/linux-x64-gnu` and so on), not the `tsrs` package, whose bin is a Node.js launcher
  for the same executable. The package goes into `lib/tsrs` whole, because the executable reads
  the bundled `lib.*.d.ts` files from beside its real path; `bin/tsrs` links to it and
  `bin/tsrs-lint` wraps `tsrs --lint` with `makeBinaryWrapper`. On Linux `autoPatchelf` runs. tsrs is a TypeScript tool
  but needs no Node.js, so it is a tool of its own rather than part of the Node.js toolchain,
  with `lib.<system>.tsrs.toolchain`.
- `toolchain.nix`: `toolchain { version }`: "latest" (the default), a line ("7.1") or any exact
  release in the window. Every tsrs version is a prerelease against one TypeScript release, so
  the line is always the same one; the window still keeps the recent releases.

### LLVM (`lib/llvm/`)

- `default.nix`: the toolchain API for one nixpkgs instance.
- `llvm.nix`: one official `llvm/llvm-project` release from `data/llvm/llvm.json`, installed from
  its `LLVM-<version>-<platform>.tar.zst` archive. On Linux `autoPatchelfHook` resolves glibc and
  the other system libraries the release links; on macOS the bundled `libc++`, `libc++abi` and
  `libunwind` are removed so the wrapper uses the system libc++ stubs instead of mixing ABI tags.
  `clang` and `clang++` are wrapped with `wrapCCWith` (`isClang`, Darwin libc++ stubs), and the
  result is a `symlinkJoin` of the wrapper over the raw release, so Nix builds find the store's
  libc while `lld`, `llvm-*` and the rest of the release stay as shipped. Nothing is stripped or
  shebang-patched (macOS signatures and upstream scripts). Carries `.version` and `.llvm`
  (itself).
- `toolchain.nix`: `toolchain { version ? "latest" }`: "latest", a line ("23.1") or an exact
  pinned release. `lib/common/releases.nix` resolves the window, skipping releases upstream did
  not build for the current system; an exact release with no archive fails naming the systems
  upstream ships. Rejects a cross package set through `lib/common/cross.nix`.

### Lean 4 (`lib/lean/`)

- `default.nix`: the toolchain API for one nixpkgs instance.
- `lean.nix`: one stable `leanprover/lean4` release from `data/lean/lean.json`, installed from
  its `lean-<version>-<platform>.tar.zst` archive (the version without the upstream `v`). The
  archive is streamed whole into the store: `lean`, `lake`, `leanc`, the bundled clang/LLVM tools,
  `lib/lean` and `lib`. On Linux `patchelf` points the ELF executables at Nix's loader, the
  bundled static C/C++ and system libraries are linked into `lib/lean` where Lean's flags find
  them, `leanc` and `lake` are wrapped to use Nix's wrapped gcc, `llvm-ar` points at Nix's `ar`,
  `leanmake`'s shebang is patched and the unused bundled glibc is removed. The macOS binaries are
  not stripped, preserving their signatures.
- `toolchain.nix`: `toolchain { version ? "latest" }`: "latest", a line ("4.37") or an exact
  pinned release, resolved by `lib/common/releases.nix`; "latest" and lines skip releases without
  an archive for the current system, and an exact missing platform fails naming what upstream
  ships. Rejects a cross package set through `lib/common/cross.nix`.

### Data (`data/rust/`, `data/node/`, `data/deno/`, `data/python/`, `data/go/`, `data/zig/`, `data/tsrs/`, `data/llvm/`, `data/lean/`)

Generated by `coffee update`. Do not edit by hand, and do not format.

- `stable.json`, `beta.json`, `nightly.json`: trimmed channel manifests. They keep the packages,
  targets, profiles and renames, and put `version` at the top level. Package order is kept from
  upstream so that update diffs stay readable.
- `cargo.json`: the fork's version and a per-system `{ url, hash }`. One release is kept: the
  toolchain always uses the newest fork, so a second pin would have no selector.
- `forge.json`: `latest` and a window of recent releases, each with `version`, `date`, the
  `rustc_toolchain` whose plugin sits at the archive root, every `rustc_toolchain` it backs,
  and a per-system `{ url, hash }`. See [Release windows](#release-windows) below.
- `node/node.json`: `lts` and `current` (line numbers), and per supported line its newest
  release: version, date, LTS codename, end of support, npm, ABI (`modules`) and a per-system
  `{ url, hash }` from `SHASUMS256.txt`. A line is supported from its `start` to its `end` in the
  Release working group's `schedule.json`.
- `node/vite-plus.json`: the Vite+ version, a per-system `{ url, hash }` for the `vp` archive
  from `vp-checksums.txt`, Vite+'s `engines`, and the dependency graph of the release's
  `vp-install-lock.yaml`: per snapshot (`id`) its name, tarball URL, sha512 integrity,
  dependency links and, when not every system installs it, `systems`. Sorted by id.
- `node/package-managers.json`: the newest pnpm (10, 11, 12), yarn (1 and 4) and bun release of each supported
  major, with per-system `{ url, hash }` and SRI hashes: pnpm from pnpm's GitHub release assets
  (each checked against GitHub's artifact attestation), bun from oven-sh/bun's `SHASUMS256.txt`,
  yarn from the npm registry's signature-checked integrity. pnpm's `layout` says whether the
  asset is one binary (10, static on Linux so patchelf cannot corrupt its `pkg` snapshot)
  or a tarball with `dist/` (11, 12); yarn's single JS file is
  system-independent. pnpm's attestation is a metadata lookup over authenticated HTTPS (type,
  repository, tag and subject digest); its Sigstore signature is not verified locally. Bun's
  `SHASUMS256.txt` has no signature and is trusted over HTTPS only, unlike Node's GPG-verified
  one. Neither is an independent trust anchor; these are documented tradeoffs, not the same
  guarantee as the Node and npm checks.
- `deno/deno.json`: major -> the newest stable release of that major from denoland/deno's
  GitHub releases: version, and per-system `{ url, hash }` for the `deno` executable from the
  release zips. The newest major is refreshed on every run; the previous one is carried over
  unchanged for one cycle after a new major appears, so a project on the older line survives
  the scheduled update. Deno 1 predates the retention.
- `go/go.json`: `stable` (a line), and per supported line its newest release: version and a
  per-system `{ url, hash }` for the `.tar.gz` archive, from go.dev's release index. A line is
  supported while it is one of the two newest with a stable release.
- `node/release-keys.asc`: the active Node.js release keys, vendored so `SHASUMS256.txt.sig` can
  be checked without a system keyring. Replaced deliberately when nodejs rotates signers.
- `python/python.json`: the python-build-standalone `build` (its date tag) and per supported line
  (`bugfix` or `security` in python.org's `release-cycle.json`) its newest release in that
  build: version, status, end of life and a per-system `{ url, hash }` from the build's
  `SHA256SUMS`. The freethreaded lines of the same versions come next to the regular ones,
  marked `"freethreaded": true`.
- `python/uv.json`: the uv version and a per-system `{ url, hash }` from its `sha256.sum`.
- `zig/zig.json`: `stable` (the line of the newest pinned release) and `releases`: minor line
  ("0.15") -> its newest patch release, with the per-system `{ url, hash }` entries from
  `index.json`. A minor whose newest patch has no build for a supported system is not pinned
  (0.1.1 has only a Windows build).
- `tsrs/tsrs.json`: `latest` (the release npm's `latest` tag named when it was pinned) and a
  window of recent releases, each with `version`, `date` (the registry's publish time) and
  per-system `{ url, hash }` for its platform packages' tarballs, with the registry's sha512
  integrity.
- `laravel/laravel.json`: `latest` and a window of recent `laravel/cli-releases`, each with
  `version`, `date` and a per-system `{ url, hash }` from the release's `sha256.sum`.
- `blaze/blaze.json`: `latest` and a window of recent `indexable-inc/blaze` releases, each with
  `version`, `date` and the arm64 `{ url, hash }` entries from its `SHA256SUMS`.
- `llvm/llvm.json`: `latest` and a window of recent `llvm/llvm-project` GitHub releases, each with
  `version`, `date` and the per-system `{ url, hash }` entries from GitHub's asset sha256 digests
  for `LLVM-<version>-<platform>.tar.zst`; a release lists only the platforms it shipped.
- `lean/lean.json`: `latest` and a window of recent stable `leanprover/lean4` GitHub releases,
  each with `version` (no leading `v`), `date` and the per-system `{ url, hash }` entries from
  GitHub's digests for `lean-<version>-<platform>.tar.zst`; release candidates and drafts are
  skipped, and a release lists only the platforms it shipped.

### Release windows

A package that ships one archive per release has no version range to satisfy, so pinning only
its newest release broke any project that named an older one as soon as the scheduled update
ran. tsrs, the Laravel CLI, LLVM, Lean, blaze and forge therefore pin
`{ latest, releases.<version> = { version, date, platforms } }`, and
`lib/common/releases.nix` resolves a `version` argument against it: "latest", a line ("0.5"),
or any exact release still in the window. `crates/pins/src/update/history.rs` appends the
release a run pinned, orders the window by publish date (versions are not comparable:
`beta.tsrs9` sorts below `beta.tsrs10`) and drops the oldest past five. `update --check`
re-verifies every retained release. Forge narrows the window to the releases that back a
toolchain's rustc, so `latest` keeps working when the stable pin moves ahead of forge.

The pinned nightly is the newest one that ships every required component (Cranelift included) on
**every** supported host, not simply the newest nightly.

### CLI (`crates/`)

A Cargo workspace whose root manifest and `Cargo.lock` sit at the repo root (`publish = false`
throughout). Every dependency version is declared once, in the root `[workspace.dependencies]`.
`crates/coffee/package.nix` builds the binary with coffee's own `rust.stable.rustPlatform`,
so every CI run also proves that the toolchain packages a real crate. Its source is the repo root
cut down to the Cargo manifests, `crates/` without Nix or Markdown, and
`data/node/release-keys.asc`, so editing docs or Nix does not rebuild the CLI.

The workspace contains fifteen crates split by capability:

- `crates/coffee`: the `coffee` binary, purely clap and dispatch (plus `generate-completion`).
  Its only feature flag is `net` (enabled by default):
  - `net` enables `pins` (`update`, `pin`), `up/http` (`upstream::http`), and the TLS/GPG/hashing
    stack (`upstream`). The user build (`cli`, `packages.coffee`, `apps.default`) builds with
    `--no-default-features`, leaving out `pins` and `upstream`.
  - All machine maintenance commands (`reap-zombies`, `clean`, `purge`, `uninstall`, `analyze`, `up`,
    `generate-completion`, and the system checks in unified `doctor`) are always included in both
    variants.
- `crates/doctor`: project toolchain checks (`doctor` / `doctor --toolchains`).
  Its default build may not reach the network and depends only on `anyhow`, `common` (default
  features off, with `libc` for Unix process control), `serde_json`, and `toml`. With the optional `system` feature (always enabled
  by `coffee`), it also exposes `doctor::system` (`doctor --system`) for machine maintenance checks.
- `crates/init`: `init [--force]`, `init <dir> [template]`, and `add [template]` (`templates.rs`),
  writing a `flake.nix` using `coffee.lib.forAllSystems`
  and `coffee.lib.${system}.toolchain { dir = ./.; }` (plus `rust.manifest = rust-manifest` for
  numbered Rust channels), letting `lib/common/toolchain.nix` resolve `rust-toolchain(.toml)`,
  `package.json`, `deno.json(c)`, `pyproject.toml`, `.python-version`, `go.mod`, `build.zig.zon`,
  and `elm.json` offline at evaluation time. Its text matches `crates/init/tests/fixtures/init/`
  golden flakes, nixfmt-formatted, and its `SYSTEMS` match `lib/common/systems.nix`. It needs no
  network, so it is in the user build. Its `channel.rs` holds the rustup channel rules:
  `manifest_url` mirrors `manifestUrl` in `toolchain.nix` and `pins`' `pin` uses it too, so there
  is one copy.
- `crates/upstream`: downloading, verifying and parsing upstream release metadata. Its modules
  depend on nothing else in the workspace, and they hold the TLS and GPG stack. The HTTP reader bounds decoded metadata before parsing.
- `crates/pins`: `update` and `pin`, the two commands that turn that metadata into pins (in
  `data/`, or printed for a project). They share helpers, so they stay one crate. Its root
  re-exports `upstream`'s modules, so `crate::http` and the rest read as they do in one crate.
  Adding a language means a step in `pins/src/update/` and, when it needs a new upstream
  format, a model in `upstream`.
- Maintenance crates (always included in `coffee`):
  - `crates/common`: shared helpers (`cmd`, `log`, `tool`, `notify`), a Unix subprocess runner (`proc_exec`) plus optional pure-Rust `sri` for hex ↔ SRI.
  - `crates/ui`: terminal output helpers (`Printer`, box tables, `human_bytes`, `strip_ansi`) and re-exported `colored` styling. The pure progress and report models also work without the optional `live` terminal driver. The maintenance build uses the driver on stderr.
  - `crates/analyze` powers `coffee analyze` (alias: `analyse`): an interactive disk explorer with a 10–12 line live scanning view, JSON/JSONL reports with `scan_status` and allocated bytes, and safety-checked Trash moves, plus apparent-size ranked tables. A single walk contributes to nested scan roots. A heap holds at most the requested number of rows. Hard-link identities are tracked separately for each subtree and merged into its parent. Cleanup has its own allocated-byte accounting in `clean-core`.
  - `crates/reap`: `coffee reap-zombies`, `ReapArgs` (including `background_agent_policy()`), and `any_process_matches`.
  - `crates/clean-core`: shared cleanup safety primitives (`safety`, including fd-relative traversal, denylist, whitelist, process probe, Trash sink, bounded subprocess execution, and Git protection), sealed `plan` model, `accounting`, `config`, `report`, `notify`, `fs_util`, and macOS app metadata (`apps`, including `plist` and `launchd`).
  - `crates/clean-nix`: Nix generation/GC-root cleanup scope (`scope`), safe owner command runner (`nix`), and the privileged `__nix-helper` protocol/client/handler (`privilege`).
  - `crates/clean` builds and executes sealed plans for `coffee clean` (`caches`, `clutter`, `tmp`, `tools`, `trash`, `orphans`, `external`, and re-exported `nix`), re-exporting `clean-core` and `clean-nix` modules so callers use a single facade. Normal runs use a scanner and a single executor. A bounded channel hands off validated batches so the scanner can inspect the next scope while the executor prunes Nix links and runs GC. Shared files stay together for hardlink accounting. Dry runs collect the entire plan without mutation. The `tools` scope delegates store pruning to pnpm, uv and Homebrew. Discovery records target identities, evidence and dependencies. Execution rechecks configured protections and uses descriptor-relative traversal for direct deletion. Human and JSON reports share the same outcomes and accounting. See [cleanup](docs/cleanup.md).
  - `crates/purge` implements `coffee purge` (and `coffee purge roots`) on top of `clean-core`'s sealed plan, safety/git guards, LaunchAgent snapshot, and fd-relative deletion (via `clean`). The CLI dispatches full interactive cleans through this crate so that the optional picker runs after regular cleanup and retains its own confirmation and age policy. Its terminal picker groups verified artifacts by project and maps selections back to original action indices before sealing. Discovery and execution use the same age policy and guards.
  - `crates/uninstall` implements `coffee uninstall` and `co uninstall` on top of `clean-core`'s sealed plan, safety guards, Trash/fd-relative deletion, and `apps` metadata (via `clean`).
  - `crates/up` keeps Nix tokenization and byte spans in `lexer.rs`, release ordering in `version.rs`, `flake.lock` input discovery/checking/updating in `flake.rs`, and the full-screen interactive picker in `selector.rs` (behind `live`). `coffee up` updates flake inputs (`flake.lock`), `pkgs/`, and `overlays/` using `serde_json` and `common::sri`. With the optional `http` feature (`net`), it uses `upstream::http` for the HTTP fallback. Pin updates live solely in `coffee update`.

The cleanup crates and doctor share `crates/common/src/proc_exec.rs` through
`common`, so a minimal doctor build stays independent of cleanup. Short probes
reject incomplete output and stop the group at the first overflow. Cleanup
commands can continue draining output after their capture buffers fill, since
stopping a mutation midway can leave partial changes. Keep command-specific
argument, environment, and output validation in the calling adapter. The shared
runner owns the deadline, nonblocking pipes, output caps, and process group.
The leader stays unreaped until the pipes close or the runner terminates the
group, keeping the group ID reserved during timeout handling.

The cleanup executor returns outcomes, status and accounting. The command
selects `ReportMode` before building rows. The human renderer and JSON document
share one summary calculation and take dry-run state from the sealed plan.
Quiet mode skips both renderers unless JSON was requested.

The cleanup dependency review covers the additions to `Cargo.lock`. `crossterm`
0.29.0 and `redox_syscall` 0.5.18 use MIT. `document-features` 0.2.12, `litrs` 1.1.0,
`lock_api` 0.4.14, `parking_lot` 0.12.5, `parking_lot_core` 0.9.12, `scopeguard` 1.2.0
and `unicode-width` 0.2.3 offer MIT or Apache-2.0. The existing `libc` and
`unicode-segmentation` dependencies offer the same choice. The purge picker enables crossterm events through `mio` and the `signal-hook` crates. The CLI has no runtime
dependency on nh, Mole, dix or rom.

Everything is a library, so the trimming and parsing rules are tested without a network or a
process.

`upstream`:

- `pnpm_lock.rs`: the pnpm v9 lockfile model and `graph()`, the shape of the graph in
  `data/node/vite-plus.json`. It walks the graph once per system from the root, following
  optional dependencies only where npm's `os`/`cpu`/`libc` rules allow them. Its `PLATFORMS`
  follow `lib/common/systems.nix`, like `PLATFORMS` in `pins`' `update/node.rs` and
  `update/vite_plus.rs`.
- `manifest.rs`: the upstream manifest model and `trim()`, the exact shape of
  `data/rust/*.json`. `tests/trim.rs` compares it against `tests/fixtures/`.
- `gpg.rs`: verifies each `SHASUMS256.txt` against its `.sig` using the active Node.js release
  keys from `data/node/release-keys.asc`. Pure Rust, so `cargo test` needs no system `gpgv`; the
  vendored keyring is the allow-list, not a key someone happened to install locally.
- `http.rs`: the single path for every download. It retries transient failures and never retries
  a 404.
- `sri.rs`: hex/bytes → `sha256-<base64>`, so the CLI never has to shell out to `nix`.

`pins`:

- `update/`: `update [all|cargo|rust|node|deno|elm|python|go|zig|tsrs|laravel|llvm|lean|blaze|forge|swift|elixir|hashi]`.
  The last three are nixpkgs-only names: clap accepts them so `run` and `check` can return the shared
  `pin::unsupported` error instead of a silent no-op. Windowed GitHub release updaters share
  `update/github_window.rs` (`AssetDigestSpec` for LLVM and Lean 4; `ChecksumSpec` for Laravel CLI
  and blaze), `source.rs` release/date helpers, and `update/history.rs` retention. The real families fetch and validate **every** pin before writing
  anything, then replaces each file atomically in a fixed order, under a
  `.coffee-update.lock` in the repo root. A half-written pin is worse than a stale one,
  because the flake would fail to evaluate. The nightly search fetches up to a month of dated
  manifests in parallel. Only a 404 counts as "no such nightly". Any other failure newer than
  the pick fails the run, so the pin never silently moves backwards. `node` pins the newest
  release of every supported line, then Vite+, whose lockfile is downloaded and checked against
  `vp-checksums.txt` before it is trimmed, then the package managers: pnpm from its GitHub release
  assets (each sha256 checked against GitHub's artifact attestation metadata, whose Sigstore
  signature is not verified locally), bun from oven-sh/bun's `SHASUMS256.txt` (HTTPS-only, not
  signed), yarn from npm registry metadata. `update deno` pins the newest stable Deno
  releases from denoland/deno's GitHub API assets. Node.js's `SHASUMS256.txt` files are
  GPG-verified before their hashes are used; bun's is not. `python` pins the newest release of
  every supported line from
  the latest python-build-standalone build — and the freethreaded lines of the same versions —
  then the latest uv. Neither project signs its
  checksum file, so each is checked against the sha256 digest GitHub records for the release
  asset before its hashes are used. `go` pins the newest release of the two newest Go lines from
  go.dev's release index, which carries every archive's sha256 (Go publishes no signed checksum
  file); `update/go.rs` also holds `pin go`. `zig` pins the newest tagged release of every minor line, from
  ziglang.org's `index.json`, which carries every archive's sha256. `tsrs` pins the release
  npm's `latest` tag names (not the highest version: SemVer sorts `tsrs10` before `tsrs9`),
  after checking that the launcher's optional dependencies name that same release for every
  platform package, with the registry's sha512 integrity for each tarball.
- `pin.rs`: `pin rust <channel>` prints the `flake = false` input and the SRI hash for a
  channel, from `init`'s `channel::manifest_url`.
  `pin node <x.y.z>` does the same for a release's `SHASUMS256.txt`, after checking its GPG
  signature and that it lists a tarball for every system. `pin go <version>` (in
  `update/go.rs`) prints a `toolchain` call with the release's per-system `hashes`.
  `pin python <x.y.z>` (in `pin.rs`) walks the repo's release list from the newest until a build
  carries the release's `install_only` archives for every system, checks the build's
  `SHA256SUMS` against the digest GitHub recorded for it, and prints the `sha256sums` input and
  the file's hash. `pin.rs` also owns `unsupported(language)`, the one `coffee:` error used by
  `pin swift|elixir|hashi` and by `update`/`update --check` for the same names: it says the tool
  is nixpkgs-only, gives the short reason and points at `docs/template-policy.md`.

`doctor` checks the user's environment. Is `cargo` the fork? It also looks for rustup
proxies, `CARGO_INCREMENTAL=0`, `CARGO_TARGET_DIR`, `RUSTC_WRAPPER` caches, a stale
`RUST_SRC_PATH`, a `rust-toolchain.toml` that disagrees with `rustc`, variables the current
`hm-session-vars.sh` no longer sets (a shell older than the last switch), and on macOS a GCC
`cc`. For Node.js it compares the active node with the nearest `.node-version`/`.nvmrc` and the
active package manager with `package.json`'s `packageManager` (or `devEngines.packageManager`,
in `fromPackageJson`'s order), and warns about `VP_HOME`, `VP_ENV_FORBIDDEN`, `NODE_PATH` and an
npm prefix in the read-only store. Versions go through `version_matches`, a Rust copy of the
subset of npm ranges `lib/node/semver.nix` reads; it returns `None` for what it cannot decide, so
an alias is never reported as a mismatch. Copies of the package manager further down PATH are
warned about like extra cargos. Which node a package manager runs on is read from its file alone
(an `env node` shebang, an explicit `.../bin/node` in a small shell wrapper, makeWrapper's
`.<name>-wrapped` target), never from scanning a bundled script, whose strings mention node paths
that say nothing about how it runs.

The other languages live in their own modules (`python.rs`, `go.rs`, `zig.rs`, `deno.rs`,
`elm.rs`), each silent when neither its executable nor its project file is found. They read PATH and variables
through `Env`, which the tests replace with their own so they never touch the process
environment, and share `find_nearest_file`, `shadowed`, `stdout_of` and `at_least` (a minimum,
through `version_matches`). Python compares `python3` with `.python-version` and
`requires-python` through `pep440_matches`, the clauses `lib/python/pep440.nix` reads (and
asks `python3` for `Py_GIL_DISABLED` when the entry ends in "t"), and
checks the `UV_*` variables uv's setup hook overwrites, reading the default `UV_PYTHON` from
coffee's makeWrapper script when the variable is unset. Go compares `go version` with the
`go` and `toolchain` directives as minimums, resolves `GOTOOLCHAIN` the way go does
(environment, `GOENV` file, the GOROOT's `go.env`), and runs every go command with
`GOTOOLCHAIN=local` so none of them downloads a toolchain. Zig compares `zig version` with
`.minimum_zig_version`. Deno only reports the version: `deno.json` pins none.

`swift.rs`, `elixir.rs` and `hashi.rs` are deliberately info-only. They speak up when a
`Package.swift`/`.swift-version`, a `mix.exs`/a BEAM `.tool-versions`, or a `*.tf` file is
present, saying the stack is nixpkgs-only and pointing at the template policy. They add no
errors and leave every other diagnostic untouched, because coffee has no pin to compare
against.

### Integration

- `modules/home-manager.nix`: `programs.coffee.{cli,rust,node,python,go,zig,deno,elm,laravel,llvm,lean,tsrs,blaze}`.
  Each language option exposes its `toolchain` arguments directly (`version`, `channel`, `targets`,
  `exclude`, `blaze`, `packageManager`, `vitePlus`, `tsrs`, `uv`), while keeping `package` and
  `extraPackages` overrides. `rust` sets `CARGO_HOME`, writes `$CARGO_HOME/config.toml` from
  `settings` and `gc`, and warns about `CARGO_INCREMENTAL=0`, `CARGO_TARGET_DIR`, `RUSTC_WRAPPER`,
  and global `RUST_SRC_PATH`. `node` configures `npmPrefix`, `pnpmHome`, and `pnpmSettings`
  (`$XDG_CONFIG_HOME/pnpm/config.yaml`), creates writable bin directories on activation, and warns
  on `VP_HOME`, `VP_ENV_FORBIDDEN != 1`, and `NODE_PATH`. `python` adds `~/.local/bin` (`uvBinPath`),
  writes `uvSettings` (`$XDG_CONFIG_HOME/uv/uv.toml`), and warns on `PYTHONHOME`/`UV_*`. `go`
  configures `GOPATH` (creating `$GOPATH/bin` on activation) and warns on `GOROOT`/`GOTOOLCHAIN`.
- `templates/default`: a Rust project whose toolchain comes from `rust-toolchain.toml` via
  `coffee.lib.${system}.toolchain`, with a `buildRustPackage` package. It is the only template
  with a package output; all templates are otherwise dev-shell-only.
- `templates/node`, `templates/python`, `templates/go`, `templates/zig`, `templates/deno`,
  `templates/rust`, `templates/bun`, `templates/uv`, `templates/elm`, `templates/jupyter`,
  `templates/laravel-php`, `templates/laravel-go`, `templates/laravel-rust`: dev shells built with
  `coffee.lib.forAllSystems` and `coffee.lib.${system}.toolchain` (including `python.venv` on
  `uv` and standalone `bun` on `bun`).
- The other templates take packages straight from nixpkgs by policy, not as a temporary stand-in:
  C/C++, the JVM family, PHP/Laravel, Nim, Odin, Nix tooling, shell, `empty`, HashiCorp, Jupyter,
  Swift and Elixir have no per-system release index, no project version file or no complete
  pin pipeline, and forcing one would add no value. They declare no `coffee` input. Phase 4.4
  made the last three explicit: Swift has no release checksum and its macOS artifact is an
  unverifiable Apple Developer-ID `.pkg` needing Xcode/Apple SDK setup; Elixir's OTP is
  source-only, so a two-axis pin would need per-system source builds and `mix.exs` cannot name
  OTP; HashiCorp has no project version file, damon no assets, bespoke tflint/terragrunt handling
  and four unfree tools. `crates/init/tests/sync.rs` guards both the CLI messages and the
  absence of a `coffee` input from those templates. See
  [`docs/template-policy.md`](docs/template-policy.md) for the full list, each reason and the
  checklist for promoting a template. This flake is the single template source: the CLI's
  `init`/`add` use `github:kiyors/coffee#<name>`, so no second flake input is needed.

### Verification

- `tests/default.nix` → `checks.<system>`, one set per language (`tests/rust/`, `tests/node/`,
  `tests/zig/`) plus the CLI
  build and `coffee-clippy`, which runs clippy on the workspace with every warning denied
  (`[workspace.lints]` in `Cargo.toml` sets the same levels for local runs). The Rust checks build `tests/rust/hello` with each kind of toolchain: stable (clippy,
  fmt, llvm-tools, rust-analyzer, `RUST_SRC_PATH`, which must beat an inherited one), stock
  cargo, nightly, wasm32 (a real link), `fromToolchainFile`, a numbered channel through
  `manifest`, `exclude` and its evaluation-time errors, `rustPlatform.buildRustPackage`, and on
  Linux a rust-lld link whose interpreter must be in the store. The Node.js checks run node and
  npm on every pinned line, take `tests/node/app` through `vp fmt`, `lint`, `build` and `test` in
  the sandbox (no network, so a download attempt fails) and check vp set nothing up for itself,
  check the setup hook beats inherited values, the Deno checks run `deno` from each pinned
  major and check `toolchain` resolution, resolve `fromPackageJson` (devEngines,
  `.node-version`/`.nvmrc`, engines, packageManager with pnpm on the toolchain's node, bun's
  new pins from oven-sh/bun's GitHub zips), build from
  a `SHASUMS256.txt`, reject misuse at evaluation time, and build `tests/node/hello` with
  `.buildNpmPackage` and `importNpmLock`. `tests/init.nix` evaluates the golden flakes in
  `crates/init/tests/fixtures/init/` (which `init`'s cargo tests must reproduce byte for byte) against
  coffee's lib, runs the user build's `init` in the numbered-channel and the all-languages
  fixtures. Its `templates` check compares every `templates.nix` attr (including `hash` → `hashi`
  and the `c`/`cpp` aliases) with the template directories and evaluates each flake's outputs for
  every supported system with stub inputs; it does not build template packages. The nixpkgs-only
  templates are checked for output structure, while the ones that use `coffee.lib` also have
  their dev shells forced. `tests/default.nix` evaluates the Node template's dev shell with a stub
  toolchain to prove it asks for a pinned pnpm, and checks that the user binary carries the Node,
  Python, Go, Zig and Deno checks. The Python checks run python,
  pip and a stdlib venv on the newest line and every pinned line, take `tests/python/app` through
  `uv sync` and `uv run` offline (uv must find the toolchain's python and refuse to download
  another), check the setup hook beats inherited values, build and import a C extension from
  sysconfig's own compiler settings, resolve `.python-version`, `requires-python` and
  specifiers, build from a trimmed `SHA256SUMS`, and reject misuse at evaluation time.
  The Go checks build, vet,
  test and run `tests/go/hello` (gofmt included) and run every pinned line, check that a module
  needing a newer Go fails with `GOTOOLCHAIN=local` and that the setup hook beats inherited
  values, build a cgo program (on Linux its interpreter must be in the store), resolve
  `fromGoMod` from go.mod files generated from the pins, build a release from `hashes`, reject
  misuse at evaluation time, and build `tests/go/hello` with `.buildGoModule`.
  The Zig checks run `zig version` and build and run `tests/zig/hello` with the default
  toolchain, check every pinned line resolves, resolve `fromBuildZigZon` on the zon fixtures,
  and reject misuse at evaluation time. The LLVM checks build and run a C and C++ hello with
  `clang`/`clang++`, resolve the pinned window and reject missing-platform and unpinned requests;
  the Lean checks run `lean` and `lake`, build and run a Lean program and a Lake project, and
  check the same resolution and error paths.
  `crates/init/tests/sync.rs` also enforces the policy: the three nixpkgs-only languages must
  appear in the shared unsupported error and CLI dispatch, and their template flakes must not
  declare a `coffee` input.
- `dev/flake.nix`: a separate flake for treefmt (nixfmt, deadnix, statix, typos, oxfmt,
  rustfmt, taplo) and git hooks (treefmt, gitleaks), kept separate so consumers never pay for
  those inputs. It also owns the Home Manager module check, since the main flake must keep
  nixpkgs as its only input.
- `.github/workflows/`: `check.yaml` (format and hooks, then a build matrix on x86_64-linux,
  aarch64-linux and macOS), `update.yaml` (36-hour `coffee update`, running `checks` and
  `provenance` before committing straight to `main`; windowed `{ latest, releases }` pins are
  auto-discovered), and `hestia-gc.yaml` (cache GC). Nix setup is in `.github/actions/setup-nix`.

## Adding a new language or pin

For a new windowed GitHub-release toolchain:

1. **Pin updater (`crates/pins`)**: add `crates/pins/src/update/<lang>.rs` using
   `github_window::AssetDigestSpec` (or `ChecksumSpec`), register it in `for_each_real_scope!` and
   `SCOPES` in `crates/pins/src/update/mod.rs`, add `PLATFORMS` to
   `crates/pins/src/lib.rs::every_system_table_agrees`, and mirror the scope string in
   `crates/coffee/tests/cli.rs` (plus `crates/coffee/src/main.rs` `--version` doc if it accepts
   `--version`).
2. **Data & sync tests**: run `coffee-full update <lang>` to generate `data/<lang>/<lang>.json`
   (never hand-edit `data/`), and add an entry in `crates/init/tests/sync.rs` (using
   `assert_github_asset_window` or `window_entries`).
3. **Nix toolchain (`lib/<lang>/`)**: wire `default.nix` and `toolchain.nix` via
   `releases.windowToolchain` in `lib/common/releases.nix`, and build the derivation using
   `releases.platformSource` (and `lib/common/unpack.nix` for `.tar.zst` archives).
4. **Flake, Home Manager, tests & docs**: expose it in `default.nix`, `flake.nix`, `modules/home-manager.nix`
   (`simpleTools` if it only needs `package` + `extraPackages`), `dev/flake.nix` (`home-manager-module`),
   `tests/<lang>/default.nix` (reusing `tests/lib.nix`) + `tests/default.nix`, and `README.md` /
   `docs/<lang>.md`. `.github/workflows/update.yaml` picks up `{ latest, releases }` files automatically.

## Invariants

- **nixpkgs is the only flake input** of the main flake. Development tooling goes in `dev/`.
- **Evaluation is offline** for pinned releases. The only Nix-side fetch is `builtins.fetchurl`
  for an explicit `sha256` (a Rust manifest or Node.js `SHASUMS256`), checked against that hash;
  anything else that needs the network belongs in the CLI and ends up in `data/`.
- **uv never manages Python.** It runs the toolchain's python, never one it installed or
  downloaded itself.
- **go never switches toolchains.** `GOTOOLCHAIN=local` in `go.env` and in the setup hook;
  a go.mod that needs a newer Go is an error, not a download.
- **vp never manages Node.js.** It runs on the toolchain's (or the shell's) node, from the
  store copy, without self-setup. Projects' `.node-version` files do not make it download one.
- **The toolchain's cargo is always the fork.** Sandboxed package builds use `.stock` through
  `.rustPlatform`, because the fork keeps its build directory under `~/.cargo/targets`, which
  the sandbox does not have.
- **Toolchains are built for the machine that runs them.** A cross package set is rejected.
  Cross targets go in `targets`.
- **Misuse fails at evaluation time** with a `coffee: ...` message. It must never produce a
  toolchain that builds but cannot compile.
- **Components are shared.** Anything keyed on more than the tarball (the toolchain's component
  list, for example) would break sharing between toolchains.

## Cleanup and UI dependency licences

Coffee is licensed under the MIT License ([LICENSE](LICENSE)). The native
cleanup engine (`crates/clean`) and live UI driver (`crates/ui`) add only
permissive MIT or Apache-2.0 dependencies:

| Crate                         | Licence           | Used by                          |
| ----------------------------- | ----------------- | -------------------------------- |
| `crossterm 0.29.0`            | MIT               | `ui`, `purge` (live only)        |
| `document-features 0.2.12`    | MIT OR Apache-2.0 | transitive (`crossterm`)         |
| `libc 0.2.191`                | MIT OR Apache-2.0 | `clean` (POSIX fd-relative ops)  |
| `litrs 1.1.0`                 | MIT OR Apache-2.0 | transitive (`document-features`) |
| `lock_api 0.4.14`             | MIT OR Apache-2.0 | transitive (`parking_lot`)       |
| `mio 1.2.6`                   | MIT               | transitive (`crossterm`)         |
| `signal-hook 0.3.18`          | MIT OR Apache-2.0 | transitive (`crossterm`)         |
| `signal-hook-mio 0.2.5`       | MIT OR Apache-2.0 | transitive (`crossterm`)         |
| `signal-hook-registry 1.4.9`  | MIT OR Apache-2.0 | transitive (`signal-hook`)       |
| `parking_lot 0.12.5`          | MIT OR Apache-2.0 | transitive (`crossterm`)         |
| `parking_lot_core 0.9.12`     | MIT OR Apache-2.0 | transitive (`parking_lot`)       |
| `redox_syscall 0.5.18`        | MIT               | transitive (`parking_lot_core`)  |
| `scopeguard 1.2.0`            | MIT OR Apache-2.0 | transitive (`lock_api`)          |
| `unicode-segmentation 1.13.3` | MIT OR Apache-2.0 | `ui` (grapheme width)            |
| `unicode-width 0.2.3`         | MIT OR Apache-2.0 | `ui` (column width)              |

## Not in the repo

`fenix/` and `nix-vite-plus/` are gitignored local clones kept for reference; `nix-templates/`,
the old external template repo, is not part of this checkout at all. None is a dependency or a
template source any more. `docs/` holds the user guides and template policy, and `docs/agents/`
holds internal research notes, plans and decision logs.
