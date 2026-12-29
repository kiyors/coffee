[← CLI](cli.md) · [Back to README](../README.md)

# Cleaning a machine with Coffee

Coffee provides three native maintenance commands — **`coffee clean`**, **`coffee purge`**, and **`coffee uninstall`** — implemented entirely in Rust. They do not call `nh` or `mo` (`Mole`), never read or write `~/.config/mole/*`, and always build a single immutable **sealed plan** shared by preview (`--dry-run`) and execution.

> **Start with a preview.** Every mutating command supports `-n` / `--dry-run`. Run a preview and check the exact paths, exclusions, and warnings before running without `--dry-run`. A later invocation builds a fresh plan from current disk state.

## Quick start

```sh
# 1. Preview default low-risk cleanup (caches, tmp, clutter)
coffee clean -n

# 2. Preview specific scopes with extra diagnostics
coffee clean caches tmp --min-age 48h -n --verbose

# 3. Preview Nix generation and GC-root pruning (no store GC)
coffee clean nix --keep 8 --keep-since 30d --no-gc -n

# 4. Preview Nix store GC (includes live unreachable-path count when no --max is set)
coffee clean nix -n

# 5. Preview stale project build/dependency directories
coffee purge ~/dev --target node_modules --target target --min-age 14d -n

# 6. Inspect installed macOS apps and preview uninstalling one
coffee uninstall --list
coffee uninstall com.example.Editor -n
coffee uninstall com.example.Editor --keep-data -n

# 7. Machine-readable JSON report (disables live progress)
coffee clean caches -n --json
```

---

## Command tree and scopes

Both packaged variants (`coffee` and `coffee-full`) include these commands (also aliased as `co`). A raw Cargo build with `--no-default-features` omits them unless you enable `--features maint`.

| Command                                           | Purpose                                                                                          | Effect                                                                                | Platforms     |
| ------------------------------------------------- | ------------------------------------------------------------------------------------------------ | ------------------------------------------------------------------------------------- | ------------- |
| `coffee clean [SCOPE]... [OPTIONS]`               | Clean explicit scopes. With no scope, defaults to **`caches tmp clutter`**.                      | See scope table below                                                                 | macOS & Linux |
| `coffee clean whitelist <list\|add\|remove>`      | Manage additive protection globs in `[clean].whitelist` inside `config.toml`.                    | Updates `config.toml` atomically                                                      | macOS & Linux |
| `coffee purge [ROOT]... [OPTIONS]`                | Remove stale, proven project build and dependency directories.                                   | Direct deletion                                                                       | macOS & Linux |
| `coffee purge roots <list\|add\|remove>`          | Manage configured scan roots in `[projects].roots` inside `config.toml` (shared with `clutter`). | Updates `config.toml` atomically                                                      | macOS & Linux |
| `coffee uninstall [APP]... [OPTIONS]`             | Uninstall macOS applications and owned data. With no `APP` on a TTY, opens a numbered selector.  | Moves to Trash by default (`--permanent` opt-in); verified casks use `brew uninstall` | macOS         |
| `coffee clean-tmp` _(hidden alias)_               | Deprecated alias for `coffee clean tmp`.                                                         | Same as `clean tmp`                                                                   | macOS & Linux |
| `coffee clean-clutter` / `clean-files` _(hidden)_ | Deprecated aliases for `coffee clean clutter` (`--paths` is rejected).                           | Same as `clean clutter`                                                               | macOS & Linux |
| `coffee system-cleanup` _(removed)_               | Fails with exit code `2` and migration instructions.                                             | None                                                                                  | macOS & Linux |

### `coffee clean` scopes

Scopes are deduplicated and executed in a fixed deterministic order. Passing one or more scopes **replaces** the default (`caches tmp clutter`).

| Scope      | What it targets                                                                                                             | Removal method                                  | Default | Exclusivity & confirmation                                                                        |
| ---------- | --------------------------------------------------------------------------------------------------------------------------- | ----------------------------------------------- | ------- | ------------------------------------------------------------------------------------------------- |
| `caches`   | Compiled registry of exact cache paths (no wildcards, no stores, no DBs).                                                   | Direct deletion                                 | Yes     | Normal `[y/N]` prompt on TTY; `--yes` non-TTY.                                                    |
| `tmp`      | Known junk in shared `/tmp` and stale current-user entries in private `$TMPDIR`.                                            | Direct deletion / symlink unlink                | Yes     | Normal `[y/N]` prompt on TTY; `--yes` non-TTY.                                                    |
| `clutter`  | Named loose clutter files and Nix `result`/`result-*` symlinks under project roots. Never deletes directories.              | Direct file deletion / symlink unlink           | Yes     | Normal `[y/N]` prompt on TTY; `--yes` non-TTY.                                                    |
| `nix`      | Old profile generations, eligible GC roots, `nix store gc`, and optional `nix-store --optimise`.                            | Symlink unlink + Nix owner commands             | No      | Normal `[y/N]` prompt on TTY; `--system`/`--all-users` invoke the hidden root `__nix-helper`.     |
| `orphans`  | macOS `~/Library` entries for reviewed GUI-only apps whose owner is provably absent.                                        | Moves to Trash (`--permanent` deletes directly) | No      | Cannot combine with `trash`. `--permanent` requires typing `yes` on a TTY.                        |
| `trash`    | Direct children of the user's Trash (on Linux, pairs `files/` entries with `info/*.trashinfo`).                             | Permanent deletion                              | No      | Cannot combine with `orphans`. Irreversible: requires typing `yes` on a TTY (or `--yes` non-TTY). |
| `external` | Only `.DS_Store`, AppleDouble `._*`, and `.TemporaryItems` on a verified writable external mount (`.Trashes` stays intact). | Direct deletion                                 | No      | **Exclusive** (cannot combine with any other scope). Requires `--path <VOLUME>`. macOS only.      |

---

## `coffee clean` reference

```sh
coffee clean [SCOPE]... [OPTIONS]
coffee clean whitelist list
coffee clean whitelist add <PATTERN>
coffee clean whitelist remove <PATTERN>
```

Note: positional scopes/options cannot be mixed with the `whitelist` subcommand.

### Common output & control flags

| Flag              | Default | Behaviour                                                                        |
| ----------------- | ------- | -------------------------------------------------------------------------------- |
| `-n`, `--dry-run` | `false` | Build and print the sealed plan without deleting anything.                       |
| `-y`, `--yes`     | `false` | Skip the interactive confirmation prompt. **Never** bypasses any safety guard.   |
| `--json`          | `false` | Emit one versioned JSON document to stdout and disable live stderr progress.     |
| `-q`, `--quiet`   | `false` | Suppress routine human output and progress (errors and `--json` are unaffected). |
| `--no-progress`   | `false` | Disable live stderr progress even on a TTY.                                      |
| `--no-color`      | `false` | Disable ANSI colors (also honours non-empty `NO_COLOR`).                         |
| `--no-notify`     | `false` | Suppress the macOS completion notification.                                      |
| `--verbose`       | `false` | Print extra diagnostics including exclusions, proofs, and guard counts.          |

### Scope-specific non-Nix flags

| Flag                | Scope      | Default | Constraints & notes                                                                                              |
| ------------------- | ---------- | ------- | ---------------------------------------------------------------------------------------------------------------- |
| `--path <VOLUME>`   | `external` | —       | **Required** with `external`; rejected with any other scope. Must be a writable non-internal, non-network mount. |
| `--min-age <DUR>`   | `tmp`      | `24h`   | Rejected without `tmp`. Minimum is `1h`; `0` is rejected. Accepts durations like `90m`, `12h`, `2d`.             |
| `--tmp-min-age <V>` | `tmp`      | —       | _Hidden deprecated alias_ for `--min-age` (also accepts bare integer seconds). Conflicts with `--min-age`.       |
| `--permanent`       | `orphans`  | `false` | Delete directly instead of moving to Trash. Rejected without `orphans` (`trash` is already permanent).           |

### Nix flags (valid only when `nix` scope is selected)

| Flag                           | Default | Constraints & notes                                                                                    |
| ------------------------------ | ------- | ------------------------------------------------------------------------------------------------------ |
| `--keep <N>`                   | `5`     | Keep the newest `N` generations per profile. Minimum is **`1`** (`0` is rejected).                     |
| `--keep-generations <N>`       | —       | _Hidden deprecated alias_ for `--keep`. Conflicts with `--keep`.                                       |
| `--keep-since <DURATION>`      | `14d`   | Keep generations newer than this duration. `0h` disables age-based retention.                          |
| `--profile <PATH>`             | —       | Clean only one user-owned profile; skips GC-root cleanup. Conflicts with `--system` and `--all-users`. |
| `--system`                     | `false` | Include root-owned system profile and root GC roots via the privileged `__nix-helper`.                 |
| `--all-users`                  | `false` | Include per-user profiles under `/nix/var/nix/profiles/per-user/*` via `__nix-helper`.                 |
| `--no-gc` (`--nogc`)           | `false` | Skip `nix store gc`; still prune eligible generation and GC-root symlinks.                             |
| `--no-gcroots` (`--nogcroots`) | `false` | Skip GC-root discovery and pruning.                                                                    |
| `--direnv`                     | `false` | Allow age-based pruning of live direnv GC roots.                                                       |
| `--keep-one`                   | `false` | Keep at least one GC root per direnv project. Requires `--direnv`.                                     |
| `-x`, `--cross-filesystems`    | `false` | Allow GC-root walking across filesystem boundaries.                                                    |
| `--optimise`                   | `false` | Run `nix-store --optimise` **once** after pruning and GC.                                              |
| `--max <SIZE>`                 | —       | Pass `--max <SIZE>` to `nix store gc` (e.g. `500M`, `2G`). Conflicts with `--no-gc`; cannot be empty.  |

### `coffee clean whitelist`

Manages additive protection patterns in `[clean].whitelist` inside `config.toml` (never removes protection or adds deletion targets):

```sh
coffee clean whitelist list
coffee clean whitelist add '~/work/keep/**'
coffee clean whitelist remove '~/work/keep/**'
```

Quote patterns in your shell so the shell does not expand `*` or `**` before Coffee sees them.

---

### Scope details

#### `caches`

Targets a **compiled-in registry** of exact, evidence-backed paths under `$HOME`. Wildcard user-configured deletion paths are not supported.

| Category       | ID                       | Path (under `$HOME`)                                                             | Platform | Owner exe guard |
| -------------- | ------------------------ | -------------------------------------------------------------------------------- | -------- | --------------- |
| Package caches | `pnpm-metadata-xdg`      | `.cache/pnpm`                                                                    | Any      | —               |
|                | `pnpm-metadata-macos`    | `Library/Caches/pnpm`                                                            | macOS    | —               |
|                | `npm-cacache`            | `.npm/_cacache`                                                                  | Any      | —               |
|                | `npm-npx-sandbox`        | Direct children of `.npm/_npx` that are directories named **exact 16 hex chars** | Any      | —               |
|                | `cargo-registry-cache`   | `.cargo/registry/cache`                                                          | Any      | —               |
|                | `nix-eval-cache`         | `.cache/nix`                                                                     | Any      | —               |
| Dev & editors  | `gradle-caches`          | `.gradle/caches`                                                                 | Any      | —               |
|                | `gradle-daemon`          | `.gradle/daemon`                                                                 | Any      | —               |
|                | `xcode-derived-data`     | `Library/Developer/Xcode/DerivedData`                                            | macOS    | —               |
|                | `core-simulator-caches`  | `Library/Developer/CoreSimulator/Caches`                                         | macOS    | —               |
| Agent caches   | `codex-runtimes`         | `.cache/codex-runtimes`                                                          | Any      | —               |
|                | `codex-tmp`              | `.codex/.tmp`                                                                    | Any      | —               |
|                | `claude-shell-snapshots` | `.claude/shell-snapshots`                                                        | Any      | —               |
|                | `opencode-cache`         | `.cache/opencode`                                                                | Any      | —               |
|                | `opencode-tool-output`   | `.local/share/opencode/tool-output`                                              | Any      | —               |
|                | `opencode-logs`          | `.local/share/opencode/log`                                                      | Any      | —               |
|                | `t3-caches`              | `.t3/caches`                                                                     | Any      | —               |
|                | `t3-scratch`             | `.t3/scratch`                                                                    | Any      | —               |
|                | `t3-logs`                | `.t3/userdata/logs`                                                              | Any      | —               |
| Apps           | `spotify-cache`          | `Library/Caches/com.spotify.client`                                              | macOS    | `Spotify`       |
| Browser caches | `chrome-cache-macos`     | `Library/Caches/Google/Chrome` _(subtrees only)_                                 | macOS    | —               |
|                | `chrome-cache-linux`     | `.cache/google-chrome` _(subtrees only)_                                         | Linux    | —               |
|                | `chromium-cache-macos`   | `Library/Caches/Chromium` _(subtrees only)_                                      | macOS    | —               |
|                | `chromium-cache-linux`   | `.cache/chromium` _(subtrees only)_                                              | Linux    | —               |
|                | `brave-cache-macos`      | `Library/Caches/BraveSoftware/Brave-Browser` _(subtrees only)_                   | macOS    | —               |
|                | `brave-cache-linux`      | `.cache/BraveSoftware/Brave-Browser` _(subtrees only)_                           | Linux    | —               |
|                | `edge-cache-macos`       | `Library/Caches/Microsoft Edge` _(subtrees only)_                                | macOS    | —               |
|                | `edge-cache-linux`       | `.cache/microsoft-edge` _(subtrees only)_                                        | Linux    | —               |
|                | `arc-cache-macos`        | `Library/Caches/Arc` _(subtrees only)_                                           | macOS    | —               |

For browser entries, Coffee removes **only** `Cache`, `Code Cache`, and `GPUCache` subtrees (directly or beneath `Default`, `Profile *`, `System Profile`, or `Guest Profile`). Browser profiles, cookies, history, extensions, Cargo `registry/src` / `git` / `bin`, Playwright runtimes, `~/Library/Caches/Homebrew`, pnpm's live content-addressed store, agent databases, and all `com.apple.*` caches are **deliberately excluded**.

Every subtree is also checked for nested repositories (`.git`, `.hg`, `.svn`), key material (`.env`, SSH keys, `*.pem`, etc.), Git-tracked content, symlinks, mount crossings, ownership mismatches, dataless files, active process holders, and whitelist matches.

#### `tmp`

Scans shared `/tmp` (physical `/private/tmp` on macOS) and the user's private `$TMPDIR`. Physical duplicates (for example when `$TMPDIR` points to `/tmp`) are scanned once with the **stricter `/tmp` junk-only rule**.

- **Shared `/tmp`:** eligible **only** for known junk prefixes (`nix-develop-`, `nix-shell.`, `chromalayer-vectors-`) and exact names (`dbg.rs`, `msg.txt`), owned by the current user and older than `--min-age` (default `24h`, minimum `1h`).
- **Private `$TMPDIR`:** eligible for stale current-user entries older than `--min-age`, excluding protected names, lock files, sockets, active holders, nested repositories, key material, Git-tracked files, mount crossings, and whitelisted paths.
- **Always protected names** (regardless of age or root):
  - Prefixes: `tmux-`, `aerospace`, `zsh-fzf-tab`, `.com.apple`, `zombie-reaper`, `system-cleanup`, `coffee`
  - Suffixes: `.sock`
  - Exact: `powerlog`
- **Lock names skipped in `$TMPDIR`:** suffixes `.lock`, `.lck`, `.pid`; exact `SingletonLock`, `SingletonSocket`, `SingletonCookie`, `lockfile`.
- Unix sockets (`S_IFSOCK`) are always skipped. Symlinks are unlinked as links and never followed.
- Make sure `$TMPDIR` points to a dedicated temporary directory, not a project or home directory.

#### `clutter`

Scans `[projects].roots` from `config.toml` (or the 15 compiled defaults under `$HOME` when unconfigured). Every root is validated with the project-scan-root denylist (rejects `/`, `$HOME`, `/nix`, `/Applications`, `/Library`, `/System`, `/usr`, `/bin`, `/sbin`, `/etc`, `/private/etc`, and direct `/Volumes` roots). Cloud-synced roots are skipped (because `clean` has no `--allow-cloud` option). Maximum traversal depth is `64`.

- **Eligible regular files:**
  - `.DS_Store`
  - `*.tsbuildinfo`, `*.pyc`, `*.pyo`
  - Known debug logs: `npm-debug.log*`, `yarn-error.log*`, `yarn-debug.log*`, `pnpm-debug.log*`, `vite.log*` (must end in `.log` or contain `.log.`)
- **Eligible symlinks:** `result` and `result-*` whose target starts strictly with `/nix/store/`. Only the symlink entry itself is unlinked — never its destination.
- **Never deletes directories.**
- **Directories skipped immediately without descending:** `.git`, `.hg`, `.svn`, `node_modules`, `target`, `dist`, `build`, `out`, `venv`, `.venv`, `.next`, `.nuxt`, `.output`, `.turbo`, `.cargo`, `.cache`, `.gradle`, `DerivedData`, `Pods`, `.cxx`, `.expo`, `.build`, `_build`, `.zig-cache`, `zig-out`, and any `cmake-build-*`.
- **Git check:** candidates inside a Git working tree are checked read-only; tracked files and failed/timed-out Git probes are kept.

#### `nix`

Native Nix retention and store GC. Coffee **never** runs `nix-collect-garbage -d` and **never** deletes files inside `/nix/store` directly.

- **Retention union:** a profile generation is kept if it is **any** of:
  1. the currently selected generation,
  2. within the newest `--keep N` generations (default `5`, minimum `1`), or
  3. newer than `--keep-since` (default `14d`; `0h` disables age retention).
- **GC roots:** dead GC roots are eligible unless whitelisted or protected. Live direnv roots are protected unless `--direnv` is passed; `--keep-one` retains at least one root per project. Use `--no-gcroots` to skip GC roots altogether.
- **Store GC & preview:** runs `nix store gc` **after** symlink pruning (skip with `--no-gc`). When `--max` is not set, dry-run calls `nix store gc --dry-run` to report how many unreachable store paths exist **before** link pruning. Nix does not support `--dry-run` alongside `--max`, which Coffee reports explicitly.
- **Optimise:** `--optimise` schedules `nix-store --optimise` **at most once** after pruning and GC.
- **System & all-users helper:** only `--system` and `--all-users` invoke the hidden root-owned `__nix-helper` via `sudo` (even previews may prompt for `sudo`). The helper accepts only retention policy and fixed root selection (plus sealed expected identities on `execute`), re-enumerates allowed roots itself, never reads user config, and refuses stale plans or arbitrary paths.
- **Independent of process snapshots:** `coffee clean nix` does not depend on scanning user processes because Nix protects live store paths with its own locks and GC roots.

#### `orphans` (macOS only)

Looks for leftover `~/Library` entries (`Application Support`, `Caches`, `Preferences/*.plist`, `Containers`, `Saved Application State/*.savedState`, `HTTPStorages`, `WebKit`) for **reviewed GUI-only applications** whose owner is provably absent:

- Currently reviewed families: **IINA** (`com.colliderli.iina`), **VLC** (`org.videolan.vlc`), **Kap** (`com.sindresorhus.Kap`), **Rectangle** (`com.knollsoft.Rectangle`).
- Unknown bundle IDs, shared families, Codex CLI, and Home Manager Zed stay protected.
- Requires a complete app inventory, no matching installed app or managed link (`~/Applications/Home Manager Apps`, `~/.nix-profile/Applications`, `/Applications/Nix Apps`), no matching CLI binary/shim (`~/.nix-profile/bin`, `~/.local/bin`, `/run/current-system/sw/bin`, `/opt/homebrew/bin`, `/usr/local/bin`), and no running process holding or matching the owner.
- Moves to Trash by default. `--permanent` deletes directly and requires typing `yes` on a TTY.

#### `trash`

Empties direct children of the user's Trash.

- **Explicit only** (never included in default `coffee clean`).
- **Cannot be combined with `orphans`** (since `orphans` moves files to Trash by default).
- **Permanent:** requires typing `yes` on a TTY (or `--yes` non-interactively).
- On **Linux**, pairs direct children of `files/` with their corresponding `info/*.trashinfo` restore records; the `files/` and `info/` directories themselves and unmatched records are preserved.

#### `external` (macOS only)

Cleans macOS metadata files on an external drive.

- **Exclusive scope** (cannot be combined with any other scope). Requires `--path <VOLUME>`.
- Validates the mount with structured `diskutil info -plist <VOLUME>` output: must be writable, complete, `Internal=false`, and have a non-empty non-network `BusProtocol`. Fails closed on internal, network, malformed, partial, or timed-out probes.
- Targets **only** `.DS_Store`, AppleDouble `._*` files, and `.TemporaryItems`. Volume `.Trashes` and system directories are never touched.

---

## `coffee purge` reference

```sh
coffee purge [ROOT]... [OPTIONS]
coffee purge --list-targets
coffee purge roots list
coffee purge roots add <PATH>
coffee purge roots remove <PATH>
```

Removes stale, proven project build and dependency directories directly (moving multi-GB build artifacts to Trash would double disk usage).

### Flags

| Flag                   | Default          | Constraints & notes                                                                                           |
| ---------------------- | ---------------- | ------------------------------------------------------------------------------------------------------------- |
| `ROOT...`              | config/defaults  | Optional positional roots overriding `[projects].roots` and compiled defaults.                                |
| `-n`, `--dry-run`      | `false`          | Build and print the sealed plan without deleting anything.                                                    |
| `-y`, `--yes`          | `false`          | Skip interactive confirmation (required for non-TTY mutation; never skips guards).                            |
| `--min-age <DURATION>` | `7d` (or config) | Minimum artifact age before eligibility. Minimum `1h`; `0` is rejected.                                       |
| `--max-depth <N>`      | `6` (or config)  | Maximum scan depth relative to each root (`1`–`12`).                                                          |
| `--include-empty`      | `false`          | Include zero-size artifact directories (skipped by default).                                                  |
| `--allow-cloud`        | `false`          | Permit an explicit or configured root under a cloud-synced directory. Dataless placeholders remain protected. |
| `--target <NAME>`      | all enabled      | Restrict to named registry target(s) (repeatable). Unknown or deferred names fail with exit code `2`.         |
| `--list-targets`       | `false`          | Print all 34 enabled and 8 deferred targets with status and proof summaries; does not scan disk.              |
| `--json`               | `false`          | Emit one versioned JSON document to stdout and disable live progress.                                         |
| `-q`, `--quiet`        | `false`          | Suppress routine human output and progress.                                                                   |
| `--no-progress`        | `false`          | Disable live stderr progress even on a TTY.                                                                   |
| `--no-color`           | `false`          | Disable ANSI colors (also honours non-empty `NO_COLOR`).                                                      |
| `-v`, `--verbose`      | `false`          | Include exclusion details, proofs, and guard counts.                                                          |

### Root precedence

1. Positional `ROOT...` arguments (if given)
2. `[projects].roots` in `config.toml` (shared with `clutter`)
3. Existing directories from the 15 compiled defaults under `$HOME`:
   `www`, `dev`, `Projects`, `GitHub`, `Code`, `Workspace`, `Repos`, `Development`, `Developer`, `.codex/worktrees`, `.claude/worktrees`, `.t3/worktrees`, `.local/share/opencode/repos`, `workspace`, `personal/projects`

Every root is validated with the same project-scan-root denylist (rejects `/`, `$HOME`, `/nix`, `/Applications`, `/Library`, `/System`, `/usr`, `/bin`, `/sbin`, `/etc`, `/private/etc`, and direct `/Volumes` roots).

### Target registry (34 enabled, 8 deferred)

- **Enabled (34):**
  - JS/TS: `node_modules`, `.next`, `.nuxt`, `.output`, `.turbo`, `.parcel-cache`, `.angular`, `.svelte-kit`, `.astro`, `.expo`, `.cxx`
  - Rust / systems / mobile: `target`, `.zig-cache`, `zig-out`, `.gradle`, `DerivedData`, `Pods`, `.build` _(SwiftPM — named outputs only; `checkouts` and workspace state are never traversed)_
  - Python: `venv`, `.venv`, `.pytest_cache`, `.mypy_cache`, `.ruff_cache`, `.tox`, `.nox`, `__pycache__`
  - Other / multi-language: `.dart_tool`, `.terragrunt-cache`, `coverage`, `vendor`, `bin`, `obj`, `build`, `dist`
- **Deferred (8, never discovered and rejected by `--target`):** `out`, `.vite`, `.cache`, `cmake-build-debug`, `cmake-build-release`, `_build`, `.bloop`, `.metals`.

Run `coffee purge --list-targets` for each entry's exact proof summary.

### Purge safety guards

Every candidate must pass **all** applicable guards both at discovery and again at execution:

- **Framework / manifest proof:** bare `package.json` does **not** satisfy framework-specific targets (`.next`, `.nuxt`, `.output`, `.turbo`, `.parcel-cache`, `.angular`, `.svelte-kit`, `.astro`, `.expo`, `.cxx`, `dist`, `build`) — matching framework config files, dependencies, or a build script are required.
- **`node_modules` workspace proof:** requires matching manifest, lockfile, and install record (resolves workspaces accurately and rejects mismatched ancestor lockfiles).
- **SwiftPM `.build` decomposition:** only named SwiftPM build outputs are eligible; dependency `checkouts`, repositories, and workspace state stay untouched.
- **Git check (read-only):** runs with hooks and fsmonitor disabled and no prompts (`GIT_TERMINAL_PROMPT=0`, `GIT_OPTIONAL_LOCKS=0`, `-c core.fsmonitor=false`, `-c core.hooksPath=/dev/null`). Tracked files, nested `.git`/`.hg`/`.svn`, timeouts, and probe failures keep the candidate.
- **Key material:** candidates containing `.env`, `.env.*`, `id_rsa`, `id_ed25519`, `*.pem`, `*.key`, `*.p12`, `*.pfx`, `*.mobileprovision`, `*.keystore`, `*.jks`, `.npmrc`, `.yarnrc`, `.pnpmfile.cjs`, etc. are kept (names/metadata only — secret contents are never read).
- **Active processes, LaunchAgents, cloud/dataless, mount points, ownership, whitelist, age, empty check.**

---

## `coffee uninstall` reference (macOS)

```sh
coffee uninstall --list
coffee uninstall [APP]... [OPTIONS]
coffee uninstall -- <APP>           # use `--` when an app name starts with `-`
```

Matches installed apps by name, bundle identifier, or `.app` path. On a TTY with no `APP` and no `--list`, opens a numbered interactive selector (default: cancel). Protected/read-only system apps are flagged `[protected]` and cannot be selected. In non-interactive mode, an `APP` argument or `--list` is required.

### Flags

| Flag              | Default | Constraints & notes                                                                                               |
| ----------------- | ------- | ----------------------------------------------------------------------------------------------------------------- |
| `APP...`          | —       | App name(s), bundle ID(s), or `.app` path(s). Conflicts with `--list`.                                            |
| `--list`          | `false` | Read-only inventory listing display name, bundle ID, size (when measurable), and path. Conflicts with `APP...`.   |
| `-n`, `--dry-run` | `false` | Build and print the sealed plan without modifying anything.                                                       |
| `-y`, `--yes`     | `false` | Skip the confirmation prompt (required for non-TTY mutation; never authorizes holdbacks or bypasses guards).      |
| `--permanent`     | `false` | Delete directly instead of moving to Trash. Irreversible: requires typing `yes` on a TTY.                         |
| `--with-data`     | `false` | Preselect owned personal data rows (e.g. Application Support) **except holdbacks**. Conflicts with `--keep-data`. |
| `--keep-data`     | `false` | Remove only the `.app` bundle; keep all data rows. Conflicts with `--with-data`.                                  |
| `--json`          | `false` | Emit one versioned JSON document to stdout and disable live progress.                                             |
| `-q`, `--quiet`   | `false` | Suppress routine human output and progress.                                                                       |
| `--no-progress`   | `false` | Disable live stderr progress even on a TTY.                                                                       |
| `--no-color`      | `false` | Disable ANSI colors (also honours non-empty `NO_COLOR`).                                                          |
| `-v`, `--verbose` | `false` | Include proofs, guards, retained LaunchAgents, and exclusion details.                                             |

### Data modes, holdbacks, and Homebrew casks

- **Default (`own`):** removes the app bundle and exact owned caches, preferences, saved state, HTTPStorages, WebKit, and related records.
- **`--with-data`:** adds owned personal data except holdbacks.
- **`--keep-data`:** removes only the `.app` bundle.
- **Holdbacks:** sensitive personal data rows (browsers, games, VMs, models, Steam/Unity/Epic, shared Group Containers, etc.) are **never** auto-selected — not even with `--with-data` or `--yes`. On an interactive TTY (without `--yes`/`--dry-run`/`--json`/`--keep-data`), each holdback row is prompted individually and requires typing `yes`.
- **Family & dependency guards:** if removing the bundle fails, dependent data actions are skipped. An incomplete app inventory, replacement app at the original path, or surviving sibling in the same app family protects the entire leftover family. Running apps are refused (Coffee never kills apps).
- **LaunchAgents:** exact matching user LaunchAgents are checked; changed or unreadable plist sets keep the candidate. System LaunchDaemons are out of scope.
- **Homebrew casks:** apps proven to belong to a unique installed cask (including renamed `target` app artifacts) are removed via `brew uninstall --cask` — **never** `--zap`, and never falling back to direct deletion if Homebrew fails or metadata is incomplete/ambiguous.
- **Trash accounting:** Trash moves are reported separately from freed bytes and are never counted as reclaimed space.

---

## Configuration (`config.toml`)

Coffee reads **only** `$XDG_CONFIG_HOME/coffee/config.toml` (falling back to `~/.config/coffee/config.toml`). It **never** reads, migrates, or modifies `~/.config/mole/*`.

```toml
version = 1

[projects]
roots = ["~/work"]

[clean]
whitelist = ["~/work/keep/**"]

[purge]
min_age = "7d" # minimum 1h; default "7d"
max_depth = 6 # 1–12; default 6

[ui]
progress = "auto" # "auto" | "never"
color = "auto" # "auto" | "never"
```

### Configuration & whitelist rules

- **Fail closed:** unknown keys, wrong types, missing/unsupported `version`, unreadable files, or files exceeding `1 MiB` fail with an error rather than falling back to defaults.
- **Config drift:** Coffee hashes the validated config when building the plan. If `config.toml` changes before execution starts, `clean`, `purge`, and `uninstall` refuse with exit code **`4`**.
- **Whitelist semantics:**
  - Whitelist entries only **add** protection.
  - `*` stays within a single path segment; `**` spans segments.
  - Matching checks both lexical and physical paths, protects both ancestors and descendants, and treats volumes with unknown case sensitivity as case-insensitive.
- **Symlinked config:** Home Manager / dotfiles symlinks pointing to regular files are supported. A dangling config symlink, FIFO, or other non-regular file stops cleanup.

---

## Safety model and guardrails

- **One sealed plan:** preview and execution share the exact same discovery, proof, and guard pipeline. Execution revalidates every target immediately before mutation and can only skip or fail — never add work.
- **fd-relative, no-follow operations:** recursive deletions and inspections pin directory descriptors (`openat` / `O_NOFOLLOW`, plus `openat2` `RESOLVE_BENEATH | RESOLVE_NO_SYMLINKS` on Linux where available) and verify exact file identities before unlinking. Direct `remove_dir_all` on unverified paths is never used.
- **Hard denylist:** protects `/`, `$HOME`, `~/Library`, `~/Documents`, `/System`, `/nix/store`, Trash roots, and cloud roots. Symlink unlinks (`nix` generations, `clutter` `result` links) protect the link entry and its physical parent without deleting the link destination.
- **Process holder checks:** literal matching across `exe`, `cwd`, open fds, memory mappings, and resolved arguments (never arbitrary command-line substrings). Unknown, failed, or timed-out probes fail closed and keep targets.
  - **macOS SIP-restricted Apple system agents:** on macOS, non-Apple processes fail closed on any probe error. For canonical binaries strictly under `/System/Library/` or `/usr/libexec/`, Coffee skips individual `proc_pidfdinfo` descriptors that return `EPERM`/`EACCES` (which macOS denies even to unprivileged `lsof`), still checks their `exe`, `cwd`, mappings, arguments, and readable descriptors, and prints a `process-probe-system-restricted` warning listing affected counts/sample PIDs. No `com.apple.*` cache directories are registered as cleanup targets.
- **Bounded memory & subprocess safety:** config, whitelist, manifest, and plist reads are bounded (with `.take(limit + 1)` to close size-check TOCTOU races). The binary plist parser also limits expanded string, data, and array storage to a 32 MiB budget. Cleanup runs `nix`, `git`, `brew`, `diskutil`, and `__nix-helper` in isolated process groups without a shell. A single deadline covers process exit and nonblocking pipe I/O, including pipes inherited by descendants. Output capture is bounded even while the runner continues draining the pipes.
- **Confirmation:** interactive TTY runs display a plan review tree; normal scopes accept **Enter** or **`y`** to proceed (`n` or `Ctrl+C` cancels). Irreversible actions (`clean trash`, `--permanent` on `clean orphans` / `coffee uninstall`) require typing **`yes`** (Enter cancels). Non-TTY mutation without `--yes` is refused.
- **Signals:** `SIGINT` and `SIGTERM` handlers are installed **before** discovery begins, stop active walks and child process groups promptly, restore terminal cursor visibility before exiting, and return `130` / `143`.
- **Honest accounting:** reports separate **logical bytes**, **allocated bytes** (hardlinks deduplicated once across scopes), **moved to Trash**, **owner-reported totals**, and **observed free-space deltas** (keyed by APFS container / device id so sibling APFS volumes are never summed).

---

## Output streams, JSON schema, and exit codes

| Stream   | Contents                                                                                                                                                |
| -------- | ------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `stdout` | Human report (default) **or** exactly one JSON document (`--json`).                                                                                     |
| `stderr` | Live progress spinner/frames (auto-disabled on non-TTY, `TERM=dumb`, `--json`, `--quiet`, `--no-progress`), confirmation prompts, and `coffee:` errors. |

### `--json` output shape (`schema_version: 1`)

```json
{
  "schema_version": 1,
  "command": "clean",
  "status": "complete",
  "plan": {
    "id": "plan-...",
    "dry_run": true,
    "scopes": ["caches"],
    "actions": [
      {
        "id": "a1",
        "scope": "caches",
        "kind": "...",
        "path": "...",
        "proof": "...",
        "estimate": {
          "logical": 0,
          "allocated": 0,
          "files": 0,
          "shared_links": 0,
          "unknown": false
        }
      }
    ],
    "exclusions": []
  },
  "results": [],
  "summary": {
    "planned_logical": 0,
    "planned_allocated": 0,
    "planned_files": 0,
    "removed_allocated": 0,
    "removed_logical": 0,
    "trashed_allocated": 0,
    "owner_reported": null,
    "observed_free_delta": null,
    "observed_deltas": [],
    "hidden_count": 0
  },
  "warnings": []
}
```

`status` is one of `complete`, `partial`, `cancelled`, `refused`, or `error`. Owner-command actions include an `owner` field (`program`, `args`, `dry_run`, `roots`, `expected_effect`, `timeout`, `parse`, and `requires_root`); it is omitted when absent.

### Exit codes

| Code          | Meaning                                                                                      |
| ------------- | -------------------------------------------------------------------------------------------- |
| `0`           | Plan built or run complete (including safe skips).                                           |
| `1`           | Partial run, timeout, failed action, or incomplete discovery (including incomplete dry-run). |
| `2`           | Usage or configuration error (invalid flags, unknown target, corrupt config, legacy flag).   |
| `3`           | Cancelled at the confirmation prompt.                                                        |
| `4`           | Refused before execution (e.g. config drift, non-TTY without `--yes`, root on user scopes).  |
| `130` / `143` | Interrupted (`SIGINT`) / terminated (`SIGTERM`).                                             |

---

## Legacy migration

| Old command / flag                                     | Status       | Replacement                                                                       |
| ------------------------------------------------------ | ------------ | --------------------------------------------------------------------------------- |
| `coffee system-cleanup`                                | Removed      | `coffee clean` with explicit scopes (`caches tmp clutter`, `nix`, etc.)           |
| `coffee clean --all`                                   | Rejected     | No catch-all scope; pass explicit scopes (e.g. `coffee clean caches tmp clutter`) |
| `coffee clean --deep`                                  | Rejected     | `coffee clean caches tmp clutter`, `coffee purge`, `coffee clean trash`           |
| `coffee clean -d` / `--collect-garbage`                | Rejected     | `coffee clean nix` (`nix-collect-garbage -d` is never run)                        |
| `coffee clean --clean-gcroots`                         | Rejected     | Included in `coffee clean nix` (use `--no-gcroots` to skip)                       |
| `coffee clean --clean-tmp`                             | Rejected     | `coffee clean tmp`                                                                |
| `coffee clean --clean-clutter`/`--clean-files`         | Rejected     | `coffee clean clutter`                                                            |
| `coffee clean --purge-projects`                        | Rejected     | `coffee purge`                                                                    |
| `coffee clean --delete-current`                        | Rejected     | Not supported; switch the profile to a retained generation first                  |
| `coffee clean --no-stats`                              | Rejected     | Summary is part of the plan; use `--quiet` for less output                        |
| `coffee clean --select` / `--categories` / `--exclude` | Rejected     | Pass explicit scopes instead                                                      |
| `coffee clean --whitelist`                             | Rejected     | `coffee clean whitelist <list\|add\|remove>`                                      |
| `coffee clean nix --keep-generations <N>`              | Deprecated   | Use `--keep <N>`                                                                  |
| `coffee clean tmp --tmp-min-age <DUR>`                 | Deprecated   | Use `--min-age <DUR>`                                                             |
| `coffee clean-tmp`                                     | Hidden alias | `coffee clean tmp`                                                                |
| `coffee clean-clutter` / `clean-files`                 | Hidden alias | `coffee clean clutter` (`--paths` rejected; use `coffee purge roots add`)         |

---

## Known limitations and items deferred beyond v1

- **Dry-run human label:** in human output, dry-run rows currently render `[skipped] ...: would remove` to preserve the v1 JSON `CleanupOutcome` enum. The JSON document accurately records `plan.dry_run: true` and `results`.
- **Linux runtime verification:** unit/eval checks cover Linux, but live Linux runtime testing (e.g. `/proc` probes, XDG Trash pairing, `openat2`) should still be confirmed on a Linux host or CI.
- **Deferred features:**
  - Owner adapters for `brew cleanup`, `nb cleanup`, and `pnpm store prune` with machine-readable plans
  - Native Nix closure diffing (report model is ready; no `dix` dependency)
  - Linux external-volume validation
  - System LaunchDaemons, login items, and background task management in `coffee uninstall`
  - Additional reviewed `orphans` families beyond `IINA`, `VLC`, `Kap`, and `Rectangle`
  - Report-only broken-reference scan and separate `coffee space` APFS/apparent-size fixes
