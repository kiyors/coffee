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
nix run github:kiyors/coffee -- agent-doctor                     # verify agent runtime setup
nix run github:kiyors/coffee -- init                             # generate flake.nix from project files
nix run github:kiyors/coffee#coffee-full -- pin rust 1.99      # rust-manifest input + sha256
nix run github:kiyors/coffee#coffee-full -- pin node 24.11.0   # SHASUMS256.txt input + sha256
nix run github:kiyors/coffee#coffee-full -- pin go 1.25.3      # per-system hashes
nix run github:kiyors/coffee#coffee-full -- pin python 3.14.0  # SHA256SUMS input
nix run github:kiyors/coffee#coffee-full -- pin elm 0.19.3      # signed npm tarballs
```

## Machine maintenance

`coffee analyze [PATH...]` (visible alias: `analyse`) opens an interactive terminal disk explorer on a TTY with a zero-flicker live scanning view (up to 12 lines showing active directories, measured bytes, and item counts). After scanning, it displays usage bars, share percentages, allocated sizes, and relative last-access ages, with Vim/arrow navigation (`j`/`k`/`l`/`h`, `Enter`, `Backspace`), live filtering (`/`), sort cycling (`s`: size, name, dirs-first, oldest access), dotfile toggle (`.`), multi-selection (`Space`/`a`, `c` clear), Finder reveal (`o` on macOS), rescanning (`r`), help overlay (`?`), scan cancellation (`Esc` on nested scans), and confirmed Trash-only moves (`d`). Every Trash move is pre-checked before confirmation and re-verified before execution against Coffee's denylist, cloud/dataless checks, `[clean].whitelist`, ownership, symlinks, key material, VCS repositories (`.git`/`.hg`/`.svn`), and active process holders (failing closed if inspection is incomplete). Without `PATH`, it shows a machine-wide overview skipping mounted external drives (pass `/Volumes` explicitly to inspect them).

`coffee analyze [PATH]... --top N` prints a ranked static table of the largest immediate children of the selected directories (default 20 rows, 1 MiB minimum, apparent sizes with hardlinks counted once per row; rows can overlap when scanning a directory and its parent together). `coffee analyze --top 0` reports writable volumes and `coffee analyze --quiet` prints only low-space warnings; both validate explicit paths and skip recursive scanning.

`coffee analyze --json [PATH...]` outputs allocated and apparent sizes with `scan_status` (`complete`, `partial`, or `unavailable`), `total_size`, `total_files`, `duration_ms`, and file `last_access` timestamps (JSONL for multiple paths). Partial scans still exit `0`, so automation should inspect `scan_status`. Pass `--no-progress` to disable the 10–12 line live stderr scanning animation.

The [cleanup guide](cleanup.md) documents `coffee clean` (default full run, `--only`/`--skip`, scopes `all`, `caches`, `tmp`, `clutter`, `tools`, `nix`, `system`, `orphans`, `trash`, `media`, `external`, plus `clean whitelist`), `coffee purge` (and `purge roots`), macOS `coffee uninstall`, configuration (`~/.config/coffee/config.toml`), safety guardrails, JSON output, and exit codes. On macOS the default `coffee clean` includes privileged system cleanup; `--skip system` or `--user-only` skip it. Safe scopes run immediately while non-empty Trash and Media prompt separately (`[Enter/y]` confirms, `[n/Ctrl+C]` cancels). Both variants (`coffee` and `coffee-full`) include these commands. `coffee clean` animates the active task and offers the `coffee purge` picker at the end of a full interactive run when artifacts qualify. Use `--skip purge` to skip it. Select with Space, Enter and Y. The picker starts empty and includes artifacts at least an hour old. `purge --yes` and `purge -n` default to seven days unless configured.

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

### Maintenance checks

`coffee doctor --system` (included in the default run) also inspects the machine preservation setup: free space on writable volumes, `nix`/`nh`/`mo`/`brew`/`launchctl` availability, Mole configuration and patches, stale `/tmp` items, and registration of `org.nixos.zombie-reaper`, `org.nixos.worktree-reaper`, and `org.nixos.system-cleanup`. Use `--reap-candidates` to list processes matching the background reaper policy, `--strict` to fail on warnings, and `--quiet` for problems only.

## `coffee agent-doctor`

`agent-doctor` checks the environment agents rely on before they start editing, exiting non-zero on any `fail` (or on any `warn` with `--strict`). Use `--quiet` / `-q` to print only warnings and failures. It reports:

- **PATH (macOS):** `~/.local/agent-bin` exists and is on `PATH`.
- **Tools:** baseline utilities are on `PATH`: `git`, `rg`, `fd`, `jq`, `yq`, `gh`, `sqlite3`, `rsync`, `zstd`, `ffmpeg`, `hyperfine`, `socat`, `lsof`, `uv`, `bun`, `pnpm`, `tmux`, `cargo`, and `node`.
- **GNU userland (macOS):** in agent shells the unprefixed `sed`, `grep`, `find`, `tar`, `awk`, `diff`, `patch`, and `time` resolve to GNU implementations; in human shells the `~/.local/agent-bin` shims are verified instead, since human shells keep system tools first.
- **File limits:** the open-file hard limit is at least 65536 (or unlimited) and the soft limit reaches 65536 (`.zshenv` raises it).
- **NixOS runtime:** on NixOS, checks that the `nix-ld` loader is present (`programs.nix-ld.enable`), envfs resolves hardcoded `/usr/bin` shebangs (`services.envfs.enable`), `bwrap` is on `PATH`, unprivileged user namespaces are enabled (`user.max_user_namespaces` is non-zero), inotify limits reach at least 1048576 watches / 2048 instances / 65536 queued events, and zram swap is active (`zramSwap`).
- **launchd maxfiles (macOS):** `launchctl limit maxfiles` reports soft and hard limits of at least 65536 (or unlimited).
- **Cache & TMPDIR:** `~/.cache/agent-tmp` is a writable directory. `TMPDIR` under it passes; in an agent shell (`AGENT_ENV=1`, `CLAUDECODE`, `CODEX_SANDBOX`, `OPENCODE`, `T3_AGENT`, or `TERM=dumb`) a different or unset `TMPDIR` warns, while human shells get an info note.
- **Worktrees:** `~/.cache/agent-worktrees` is a real directory (never a symlink); on macOS, `agent-worktree` is on `PATH` and `~/Library/LaunchAgents/org.nixos.worktree-reaper.plist` exists.
- **Browser & desktop:** `agent-browser` and `agent-desktop` are on `PATH`, `~/.agent-browser/config.json` is valid JSON with `"headed": false`, and `AGENT_BROWSER_HEADED` is not enabled.

## `coffee up`

`coffee up` (or `co up`) updates your dotfiles repository's `flake.lock` inputs alongside self-maintained packages (`pkgs/`) and overlays (`overlays/`). It resolves the repository from `--repo <PATH>`, `$DOTFILES_DIR`, an ancestor directory containing `flake.nix` and `pkgs/`/`overlays/`, or `~/dotfiles`.

```sh
co up                     # check flake.lock, pkgs/, and overlays/, then pick updates interactively
co up -n                  # dry run: list available updates without editing files
co up -y                  # apply all outdated updates without prompting
co up coffee              # check and update only `coffee` (matches flake inputs, pkgs/, and overlays/)
co up zuse                # check and update only `pkgs/zuse.nix`
co up flake               # check and update all `flake.lock` inputs
co up flake/coffee        # target strictly the `coffee` flake input (`pkgs/` and `overlay/` work too)
co up --flake-only        # limit checks to `flake.lock` inputs (`--pkgs-only` / `--overlays-only` also available)
co up --active-only       # skip entries commented out in `pkgs/default.nix` or `overlays/default.nix`
co up --build             # run `nix build --no-link` on each updated package or overlay
```

- **Interactive picker:** On a terminal (unless `TERM=dumb`), `co up` opens a full-screen selector (`↑↓`/`jk` move, `Space` toggle, `A` toggle all visible, `I` invert, `/` live search, `S` sort by `Section`/`Name`, `Enter` apply selected, `Q`/`Esc`/`Ctrl+C` cancel). It falls back to a line prompt on dumb terminals.
- **Batched flake updates:** Selected `flake.lock` inputs are applied in a single `nix flake update <inputs...>` call inside the repository root. GitHub inputs are checked via the commits API (respecting explicit `rev` pins) and Git inputs via `git ls-remote`; local `path` inputs and `follows` references are skipped.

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
