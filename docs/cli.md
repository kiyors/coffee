[← Back to README](../README.md) · [Templates](templates.md)

# CLI & Pin Updates

`coffee` is a Rust CLI workspace in `crates/`, built in two variants:

| Flake output                    | Commands included                       | Notes                                                      |
| ------------------------------- | --------------------------------------- | ---------------------------------------------------------- |
| `packages.<system>.coffee`      | `init`, `add`, `doctor` and maintenance | Default (`nix run github:kiyors/coffee`); no TLS stack     |
| `packages.<system>.coffee-full` | Above + `update`, `pin`                 | Built with Cargo `net` feature; used by CI and maintainers |

The built-in HTTP client limits each decoded metadata response to 64 MiB. An oversized response stops that request without retries. Toolchain archive downloads are handled separately by Nix.

## Quick commands

```sh
nix run github:kiyors/coffee                                     # list commands
nix run github:kiyors/coffee -- doctor                           # verify PATH and project alignment
nix run github:kiyors/coffee -- init                             # generate flake.nix from project files
nix run github:kiyors/coffee#coffee-full -- pin rust 1.99      # rust-manifest input + sha256
nix run github:kiyors/coffee#coffee-full -- pin node 24.11.0   # SHASUMS256.txt input + sha256
nix run github:kiyors/coffee#coffee-full -- pin go 1.25.3      # per-system hashes
nix run github:kiyors/coffee#coffee-full -- pin python 3.14.0  # SHA256SUMS input
nix run github:kiyors/coffee#coffee-full -- pin elm 0.19.3      # signed npm tarballs
```

## Machine maintenance

`coffee space [PATH]... --top N` lists the largest immediate children of the selected directories. The default is 20 rows across all roots, with a 1 MiB minimum. The figures are apparent file sizes, so sparse files can occupy less disk space. Each row counts a hard-linked file once, but separate rows can include the same data. The sum of the rows does not predict how much space deletion would reclaim. A file supplied as a scan root is an error.

`coffee space --top 0` reports writable volumes. `coffee space --quiet` prints only low-space warnings. Both validate explicit paths and skip recursive scanning.

The [cleanup guide](cleanup.md) documents `coffee clean` (scopes `all`, `caches`, `tmp`, `clutter`, `tools`, `nix`, `system`, `orphans`, `trash`, `external`, plus `clean whitelist`), `coffee purge` (and `purge roots`), macOS `coffee uninstall`, configuration (`~/.config/coffee/config.toml`), safety guardrails, JSON output, exit codes, and legacy migration. On macOS the default `coffee clean` includes privileged system cleanup; `--no-system` or `--user-only` skip it. Both variants (`coffee` and `coffee-full`) include these commands. `coffee clean` animates the active task and offers the `coffee purge` picker at the end of a full interactive run when artifacts qualify. Use `--no-purge` to skip it. Select with Space, Enter and Y. The picker starts empty and includes artifacts at least an hour old. `purge --yes` and `purge -n` default to seven days unless configured.

## `coffee doctor`

`doctor` inspects only the languages whose executables or project files exist in the working directory, exiting non-zero on any `error` (such as a non-fork `cargo` or mismatched project pin).

Each external probe has a five-second deadline and a 256 KiB limit per output stream. Coffee stops the probe's process group if it runs too long or exceeds either limit. It allows 200 ms for termination before sending `SIGKILL`. Coffee discards incomplete output and continues the remaining checks. These limits apply separately to each command, including version, environment, sysroot and launchd queries. Filesystem walks and Nix builds have separate behavior.

### Checks by language

- **Rust:** Verifies the first `cargo` on `PATH` is `huacnlee/cargo`, checks `rustc` against `rust-toolchain.toml`, and warns about shadowed `cargo`/rustup proxies, `CARGO_INCREMENTAL=0`, `RUSTC_WRAPPER`, `CARGO_TARGET_DIR`, or mismatched `RUST_SRC_PATH`.
- **Node.js:** Compares active `node` against `.node-version`/`.nvmrc`, warns on `VP_HOME`, `VP_ENV_FORBIDDEN != 1`, `NODE_PATH`, or read-only store `NPM_CONFIG_PREFIX`. Checks `packageManager` (then `devEngines.packageManager`) in `package.json`, warning on shadowed managers or managers wrapped around a different `node`.
- **Python & uv:** Compares `python3` against `.python-version` and `requires-python` (PEP 440 + freethreaded `t` check), warns on `PYTHONHOME`, mismatched `UV_PYTHON`, `UV_PYTHON_DOWNLOADS != never`, `UV_MANAGED_PYTHON`, or `UV_PYTHON_PREFERENCE` (ignoring OS `/usr/bin/python3` shadowing).
- **Go:** Compares `go version` against `go.mod`/`go.work` `go` (error if older) and `toolchain` (warning if older), warns on `GOROOT`, `GOTOOLCHAIN != local`, or missing `GOBIN`/`GOPATH/bin`. Runs `go` with `GOTOOLCHAIN=local`.
- **Zig:** Compares `zig version` against `build.zig.zon`'s `.minimum_zig_version` (error if older, warning if newer `0.x` line).
- **Deno:** Reports `deno --version` (`deno.json` has no version field to compare).
- **Elm:** Compares `elm --version` (stripping `-0`) against `elm.json`'s `elm-version`.
- **Swift, Elixir, HashiCorp:** Prints an `info` note pointing to [Template policy](template-policy.md) when `Package.swift`/`.swift-version`, `mix.exs`/BEAM `.tool-versions`, or `*.tf` files are present.

### Environment hints

- **Stale Home Manager shell:** Warns if a session variable no longer present in `hm-session-vars.sh` is still exported (restart login shell / tmux / zellij).
- **GCC as `cc` on macOS:** Reminds that `aws-lc-sys` and Objective-C build scripts require Apple clang (`/usr/bin/cc`).

## `coffee update`

```sh
nix run .#coffee-full -- update                          # everything except blaze
nix run .#coffee-full -- update cargo                    # latest huacnlee/cargo
nix run .#coffee-full -- update cargo --version 0.103.0-1
nix run .#coffee-full -- update rust                     # stable, beta, complete nightly
nix run .#coffee-full -- update node                     # Node.js lines, Vite+, pnpm/yarn/bun
nix run .#coffee-full -- update deno                     # newest stable Deno
nix run .#coffee-full -- update elm                      # newest Elm compiler
nix run .#coffee-full -- update python                   # CPython lines (+ freethreaded) and uv
nix run .#coffee-full -- update go                       # supported Go lines
nix run .#coffee-full -- update zig                      # tagged Zig minor lines
nix run .#coffee-full -- update tsrs                     # npm latest tsrs tag
nix run .#coffee-full -- update tsrs --version 7.1.0-rc.3
nix run .#coffee-full -- update laravel                  # latest laravel/cli release
nix run .#coffee-full -- update laravel --version 0.5.3
nix run .#coffee-full -- update llvm                     # newest LLVM release and window
nix run .#coffee-full -- update llvm --version 23.1.5
nix run .#coffee-full -- update lean                     # newest Lean release and window
nix run .#coffee-full -- update lean --version 4.37.0
nix run .#coffee-full -- update blaze                    # latest blaze (arm64-only; excluded from `all`)
nix run .#coffee-full -- update blaze --version 0.20261127.0
nix run .#coffee-full -- update forge                    # latest forge backend and cache
nix run .#coffee-full -- update forge --version 0.2.1
```

- tsrs, the Laravel CLI, LLVM, Lean, blaze and forge keep a window of recent releases, so a project that named one keeps building after the pins move (see [Pinned versions](versions.md)). `update <scope> --version <release>` names one release explicitly for cargo, tsrs, laravel, llvm, lean, blaze and forge; the other scopes refresh every pinned line.
- A project that names an exact release no longer in a window can pass its own checksums (`shasums`, `hashes`, `sha256sums`, `manifest`) or keep the coffee revision it has; [Pinned versions](versions.md) has the recipes.
- `swift`, `elixir`, and `hashi` fail `update`, `update --check`, and `pin` intentionally, pointing to [Template policy](template-policy.md).

## Trust anchors

| Ecosystem       | Metadata source                                            | Verification anchor                                                 |
| --------------- | ---------------------------------------------------------- | ------------------------------------------------------------------- |
| Rust            | `static.rust-lang.org` channel manifests                   | Manifest SHA-256 hashes over HTTPS                                  |
| huacnlee/cargo  | Release `SHA256SUMS`                                       | Checked against GitHub release asset SHA-256 digest                 |
| Node.js         | `nodejs.org` `SHASUMS256.txt` + `schedule.json`            | GPG-verified against vendored `data/node/release-keys.asc`          |
| Vite+           | `vp-checksums.txt` + pnpm lockfile                         | Asset SHA-256 digest + npm registry integrity hashes                |
| pnpm            | GitHub release assets                                      | GitHub artifact attestation API (no local Sigstore verify)          |
| bun             | `oven-sh/bun` `SHASUMS256.txt`                             | Checked against GitHub release asset SHA-256 digest                 |
| yarn, tsrs, Elm | npm registry packument                                     | `dist.integrity` (Elm also verified against npm ECDSA registry sig) |
| Deno            | `denoland/deno` GitHub release assets                      | GitHub release asset SHA-256 digest                                 |
| Laravel CLI     | `laravel/cli-releases` `sha256.sum`                        | Checked against GitHub release asset SHA-256 digest                 |
| LLVM            | `llvm/llvm-project` GitHub release assets                  | GitHub release asset SHA-256 digest                                 |
| Lean 4          | `leanprover/lean4` GitHub release assets                   | GitHub release asset SHA-256 digest                                 |
| Forge           | `0xtlt/forge` `manifest.json` + `SHA256SUMS.txt`           | Checked against GitHub release asset SHA-256 digests                |
| Python & uv     | `python-build-standalone` `SHA256SUMS` + `uv` `sha256.sum` | Checked against GitHub release asset SHA-256 digests                |
| Go & Zig        | `go.dev` JSON index / `ziglang.org` `index.json`           | HTTPS transport (neither publishes signed indices)                  |

## CI update workflow

- Runs every **36 hours** (checked on a 12-hour cron at **00:17** and **12:17 UTC**, running one out of every three slots).
- Downloads the latest released CLI (or the rolling `ci-latest` prerelease published by `cli-binary.yaml` whenever `Cargo.toml`/`Cargo.lock`/`crates/`/`data/node/release-keys.asc` change on `main`), verified against `SHA256SUMS` and `gh attestation verify`. It runs `update` and, when `data/` changes, re-verifies provenance with `update --check` in the same job (falling back to `nix run .#coffee-full` when no prebuilt binary matches `HEAD`).
- When `data/` changes, runs the toolchain checks (`scope: data`, skipping redundant CLI builds) across `x86_64-linux`, `aarch64-linux`, and `aarch64-darwin` before committing and pushing directly to `main`.
