[← CLI](cli.md) · [Back to README](../README.md)

# Cleaning a machine with Coffee

Coffee provides three native maintenance commands — **`coffee clean`**, **`coffee purge`**, and **`coffee uninstall`** — implemented entirely in Rust. They do not call `nh` or `mo` (`Mole`), never read or write `~/.config/mole/*`, and share discovery and safety checks between preview and execution.

> **Start with a preview.** Every mutating command supports `-n` / `--dry-run`. Run a preview and check the exact paths, exclusions, and warnings before running without `--dry-run`. A later invocation rescans the current disk state.

## Quick start

```sh
# 1. Preview this checkout without installing, or use the installed command
nix run .#coffee -- clean -n
coffee clean -n

# 2. Preview specific scopes with extra diagnostics
coffee clean caches tmp --min-age 48h -n --verbose

# 3. Preview Nix generation and GC-root pruning (no store GC)
coffee clean nix --keep 8 --keep-since 30d --no-gc -n

# 4. Preview Nix store GC (includes live unreachable-path count when no --max is set)
coffee clean nix -n

# 5. Preview macOS system caches, logs and diagnostics
coffee clean system -n

# 6. Preview stale project build/dependency directories
coffee purge ~/dev --target node_modules --target target --min-age 14d -n

# 7. Inspect installed macOS apps and preview uninstalling one
coffee uninstall --list
coffee uninstall com.example.Editor -n
coffee uninstall com.example.Editor --keep-data -n

# 8. Machine-readable JSON report (disables live progress)
coffee clean caches -n --json
```

---

## Command tree and scopes

Both variants (`coffee` and `coffee-full`) include these commands (also aliased as `co`).

| Command                                      | Purpose                                                                                          | Effect                                                                                | Platforms     |
| -------------------------------------------- | ------------------------------------------------------------------------------------------------ | ------------------------------------------------------------------------------------- | ------------- |
| `coffee clean [SCOPE]... [OPTIONS]`          | Run the default maintenance plan or select specific scopes.                                      | See scope table below                                                                 | macOS & Linux |
| `coffee clean whitelist <list\|add\|remove>` | Manage additive protection globs in `[clean].whitelist` inside `config.toml`.                    | Updates `config.toml` atomically                                                      | macOS & Linux |
| `coffee purge [ROOT]... [OPTIONS]`           | Remove stale, proven project build and dependency directories.                                   | Direct deletion                                                                       | macOS & Linux |
| `coffee purge roots <list\|add\|remove>`     | Manage configured scan roots in `[projects].roots` inside `config.toml` (shared with `clutter`). | Updates `config.toml` atomically                                                      | macOS & Linux |
| `coffee uninstall [APP]... [OPTIONS]`        | Uninstall macOS applications and owned data. With no `APP` on a TTY, opens a numbered selector.  | Moves to Trash by default (`--permanent` opt-in); verified casks use `brew uninstall` | macOS         |

### `coffee clean` scopes

`coffee clean` and `co clean all` select the same default scopes. Explicit scopes (positional or via `--only <SCOPE>`) replace the default. For example, `co clean --only nix,caches` or `co clean caches tmp clutter` runs only those scopes.

**Safe cleanup starts without a review prompt.** In a terminal, Coffee cleans each verified batch while it scans the next scope. When Trash or Media is non-empty during a full interactive clean, safe scopes still finish immediately; Coffee then displays a separate `[irreversible]` review tree for just Trash/Media and prompts with `[Enter/y] yes · [n/Ctrl+C] cancel` before deleting them (declining leaves earlier cleanup in effect). Only `--dry-run` performs the extra Nix GC preview. The spinner and moving bar show the current task, elapsed time and action number within a batch when available. The final report groups successful deletions by scope, shows failures and skips, and separates file allocation from bytes reported by tools and items moved to Trash. The short report names up to three of the largest cache removals, identifies busy caches and groups scopes with nothing eligible. Use `--verbose` for individual paths or `--json` for one cleanup report.

**Full interactive cleans finish with the [project picker](#coffee-purge-reference)** when artifacts qualify. Nothing starts selected. Press Space to select, Enter to review and Y to delete. Q skips the purge and keeps earlier cleanup in effect. The picker uses `[purge].min_age` or one hour. The `clean --min-age` flag controls temporary files only. Preview the default picker with `coffee purge -n --min-age 1h`.

- `--skip purge` skips the picker. Explicit scopes, dry runs, `--yes`, `--quiet`, JSON, non-interactive runs and dumb terminals also skip it. Unattended `clean` never purges project artifacts.

**Preview Nix rollback links with `co clean -n`.** The default includes system and per-user profiles, keeps the selected and newest generations, prunes dead GC roots and build-result registrations while preserving live direnv roots, then runs store GC. To keep more generation history, try `co clean -n --keep 5 --keep-since 14d`. To also prune old live direnv roots, pass `--direnv` (optionally with `--keep-since 14d --keep-one`).

**On macOS the default also cleans privileged system files** (the `system` scope). Applying them requires administrator access: Coffee verifies a root-owned executable and asks for sudo in the foreground when you run without `--dry-run`. A preview falls back to a read-only unprivileged scan when sudo is unavailable. See [`system`](#system-macos-only).

- `--skip <SCOPE>` (repeatable or comma-separated) omits any default target (`nix`, `system`, `caches`, `tmp`, `clutter`, `tools`, `orphans`, `trash`, `media`, or `purge`) from a full run. It is rejected alongside explicit scopes or `--only`.
- `--only <SCOPE>` (repeatable or comma-separated) replaces the default plan with just the named scopes. It cannot be combined with positional scopes or `--skip`.
- `--user-only` skips the macOS system scope and limits Nix link pruning to your user scope, without sudo. Store GC still applies to the store. Add `--no-gc` to skip it. It is rejected with an explicit `system` scope.
- `-n` labels actions `[planned]` and shows planned disk allocation. Commands whose effect depends on the owning tool are unmeasured. Use `--verbose` or `--json` to see every action.

| Scope      | What it targets                                                                                                             | Removal method                                  | Default | Exclusivity & confirmation                                                                                                    |
| ---------- | --------------------------------------------------------------------------------------------------------------------------- | ----------------------------------------------- | ------- | ----------------------------------------------------------------------------------------------------------------------------- |
| `caches`   | Compiled registry of exact cache paths (no wildcards, no stores, no DBs).                                                   | Direct deletion                                 | Yes     | Runs immediately.                                                                                                             |
| `tmp`      | Known junk in shared `/tmp` and stale current-user entries in private `$TMPDIR`.                                            | Direct deletion / symlink unlink                | Yes     | Runs immediately.                                                                                                             |
| `clutter`  | Named loose clutter files and Nix `result`/`result-*` symlinks under project roots. Never deletes directories.              | Direct file deletion / symlink unlink           | Yes     | Runs immediately.                                                                                                             |
| `tools`    | Eligible pnpm, uv and Homebrew cleanup                                                                                      | Package manager commands                        | Yes     | Runs immediately.                                                                                                             |
| `nix`      | Old generations, eligible GC roots, `nix store gc` and optional `nix-store --optimise`                                      | Link pruning and Nix commands                   | Yes     | Runs immediately. System and all-user changes require sudo.                                                                   |
| `system`   | Fixed root-owned macOS caches, logs, diagnostics, old installers and orphaned app registrations.                            | Privileged `__system-helper`                    | macOS   | Requires macOS and sudo/administrator access when applying. `--skip system` / `--user-only` skip it.                          |
| `trash`    | Direct children of the user's Trash (on Linux, pairs `files/` entries with `info/*.trashinfo`).                             | Permanent deletion                              | Yes     | Runs before `orphans`. Prompts separately (`[Enter/y]` yes, `[n/Ctrl+C]` cancel) when non-empty (skip with `--skip trash`).   |
| `orphans`  | macOS `~/Library` entries for reviewed GUI-only apps whose owner is provably absent.                                        | Moves to Trash (`--permanent` deletes directly) | macOS   | Runs after `trash` so newly trashed leftovers stay recoverable. `--permanent` prompts (`[Enter/y]` yes, `[n/Ctrl+C]` cancel). |
| `media`    | Direct children of WhatsApp `Message/Media`, `Downloads/WhatsApp`, `Downloads/WhatsApp/Delete`, and `Downloads/Delete`.     | Permanent deletion                              | Yes     | Prompts separately (`[Enter/y]` yes, `[n/Ctrl+C]` cancel) when non-empty (skip with `--skip media`).                          |
| `external` | Only `.DS_Store`, AppleDouble `._*`, and `.TemporaryItems` on a verified writable external mount (`.Trashes` stays intact). | Direct deletion                                 | No      | **Exclusive** (cannot combine with any other scope). Requires `--path <VOLUME>`. macOS only.                                  |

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

| Flag              | Default | Behaviour                                                                       |
| ----------------- | ------- | ------------------------------------------------------------------------------- |
| `-n`, `--dry-run` | `false` | Build and print the sealed plan without deleting anything.                      |
| `-y`, `--yes`     | `false` | Allow unattended cleanup or skip the Trash and permanent orphan prompts.        |
| `--json`          | `false` | Emit one versioned JSON document to stdout and disable live stderr progress.    |
| `-q`, `--quiet`   | `false` | Suppress routine output and progress. Partial cleans report an error on stderr. |
| `--no-progress`   | `false` | Disable live stderr progress even on a TTY.                                     |
| `--no-color`      | `false` | Disable ANSI colors (also honours non-empty `NO_COLOR`).                        |
| `--no-notify`     | `false` | Suppress the macOS completion notification.                                     |
| `--verbose`       | `false` | Print extra diagnostics including exclusions, proofs, and guard counts.         |

### Scope-specific non-Nix flags

| Flag              | Scope      | Default | Constraints & notes                                                                                              |
| ----------------- | ---------- | ------- | ---------------------------------------------------------------------------------------------------------------- |
| `--path <VOLUME>` | `external` | —       | **Required** with `external`; rejected with any other scope. Must be a writable non-internal, non-network mount. |
| `--min-age <DUR>` | `tmp`      | `24h`   | Rejected without `tmp`. Minimum is `1h`; `0` is rejected. Accepts durations like `90m`, `12h`, `2d`.             |
| `--permanent`     | `orphans`  | `false` | Delete directly instead of moving to Trash. Rejected without `orphans` (`trash` is already permanent).           |

### Nix flags

The table shows defaults for an explicit `coffee clean nix` (or `coffee clean --only nix`). The full plan uses `--keep 1 --keep-since 0h` (still preserving live direnv roots unless `--direnv` is passed) and selects both `--system` and `--all-users` automatically. Passing either selector explicitly replaces that automatic selection. `--profile` restricts cleanup to a single profile and skips GC-root pruning.

| Flag                        | Default | Constraints & notes                                                                                                            |
| --------------------------- | ------- | ------------------------------------------------------------------------------------------------------------------------------ |
| `--keep <N>`                | `5`     | Keep the newest `N` generations per profile. Minimum is **`1`** (`0` is rejected).                                             |
| `--keep-since <DURATION>`   | `14d`   | Keep generations newer than this duration. `0h` disables age-based retention.                                                  |
| `--profile <PATH>`          | —       | Clean only one user-owned profile; skips GC-root cleanup. Conflicts with `--system` and `--all-users`.                         |
| `--system`                  | `false` | Include root-owned Nix system profile and root GC roots via the privileged `__nix-helper`.                                     |
| `--all-users`               | `false` | Include per-user Nix profiles under `/nix/var/nix/profiles/per-user/*` via `__nix-helper`.                                     |
| `--no-gc`                   | `false` | Skip `nix store gc`; still prune eligible generation and GC-root symlinks.                                                     |
| `--no-gcroots`              | `false` | Skip GC-root discovery and pruning.                                                                                            |
| `--direnv`                  | `false` | Allow age-based pruning of live direnv GC roots.                                                                               |
| `--no-direnv`               | `false` | Keep live direnv roots (already the default; accepted for explicitness).                                                       |
| `--user-only`               | `false` | Skip system and all-user profiles/roots; in a full run also skips macOS `system`. Conflicts with `--system` and `--all-users`. |
| `--keep-one`                | `false` | Keep at least one root per direnv project when direnv pruning is enabled.                                                      |
| `-x`, `--cross-filesystems` | `false` | Allow GC-root walking across filesystem boundaries.                                                                            |
| `--optimise`                | `false` | Run `nix-store --optimise` **once** after pruning and GC.                                                                      |
| `--max <SIZE>`              | —       | Pass `--max <SIZE>` to `nix store gc` (e.g. `500M`, `2G`). Conflicts with `--no-gc`; cannot be empty.                          |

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

| Category       | ID                              | Path (under `$HOME`)                                                                             | Platform | Owner exe guard                           |
| -------------- | ------------------------------- | ------------------------------------------------------------------------------------------------ | -------- | ----------------------------------------- |
| Package caches | `pnpm-metadata-xdg`             | `.cache/pnpm`                                                                                    | Any      | —                                         |
|                | `pnpm-metadata-macos`           | `Library/Caches/pnpm`                                                                            | macOS    | —                                         |
|                | `npm-cacache`                   | `.npm/_cacache`                                                                                  | Any      | —                                         |
|                | `npm-npx-sandbox`               | Direct children of `.npm/_npx` that are directories named **exact 16 hex chars**                 | Any      | —                                         |
|                | `cargo-registry-cache`          | `.cargo/registry/cache`                                                                          | Any      | —                                         |
|                | `nix-eval-cache`                | `.cache/nix`                                                                                     | Any      | —                                         |
| Dev & editors  | `gradle-caches`                 | `.gradle/caches`                                                                                 | Any      | —                                         |
|                | `gradle-daemon`                 | `.gradle/daemon`                                                                                 | Any      | —                                         |
|                | `xcode-derived-data`            | `Library/Developer/Xcode/DerivedData`                                                            | macOS    | —                                         |
|                | `core-simulator-caches`         | `Library/Developer/CoreSimulator/Caches`                                                         | macOS    | —                                         |
| Agent caches   | `codex-runtimes`                | `.cache/codex-runtimes`                                                                          | Any      | —                                         |
|                | `codex-tmp`                     | `.codex/.tmp`                                                                                    | Any      | —                                         |
|                | `claude-shell-snapshots`        | `.claude/shell-snapshots`                                                                        | Any      | —                                         |
|                | `opencode-cache`                | `.cache/opencode`                                                                                | Any      | —                                         |
|                | `opencode-tool-output`          | `.local/share/opencode/tool-output`                                                              | Any      | —                                         |
|                | `opencode-logs`                 | `.local/share/opencode/log`                                                                      | Any      | —                                         |
|                | `t3-caches`                     | `.t3/caches`                                                                                     | Any      | —                                         |
|                | `t3-scratch`                    | `.t3/scratch`                                                                                    | Any      | —                                         |
|                | `t3-logs`                       | `.t3/userdata/logs`                                                                              | Any      | —                                         |
|                | `t3-preview-cache-macos`        | `Library/Application Support/t3code-v2/Partitions/t3code-preview-*/{Cache,Code Cache}`           | macOS    | `T3 Code` / `T3 Code (Nightly)` / helpers |
|                | `t3-alpha-preview-cache-macos`  | `Library/Application Support/T3 Code (Alpha)/Partitions/t3code-preview-*/{Cache,Code Cache}`     | macOS    | `T3 Code` / `T3 Code (Alpha)` / helpers   |
| Apps           | `spotify-cache`                 | `Library/Caches/com.spotify.client`                                                              | macOS    | `Spotify`                                 |
| Browser caches | `chrome-cache-macos`            | `Library/Caches/Google/Chrome` _(subtrees only)_                                                 | macOS    | —                                         |
|                | `chrome-cache-linux`            | `.cache/google-chrome` _(subtrees only)_                                                         | Linux    | —                                         |
|                | `chromium-cache-macos`          | `Library/Caches/Chromium` _(subtrees only)_                                                      | macOS    | —                                         |
|                | `chromium-cache-linux`          | `.cache/chromium` _(subtrees only)_                                                              | Linux    | —                                         |
|                | `brave-cache-macos`             | `Library/Caches/BraveSoftware/Brave-Browser` _(subtrees only)_                                   | macOS    | —                                         |
|                | `brave-cache-linux`             | `.cache/BraveSoftware/Brave-Browser` _(subtrees only)_                                           | Linux    | —                                         |
|                | `brave-app-support-cache-macos` | `Library/Application Support/BraveSoftware/Brave-Browser` _(subtrees only)_                      | macOS    | `Brave Browser`                           |
|                | `brave-crx-cache-macos`         | Direct children of `Library/Application Support/BraveSoftware/Brave-Browser/component_crx_cache` | macOS    | `Brave Browser`                           |
|                | `edge-cache-macos`              | `Library/Caches/Microsoft Edge` _(subtrees only)_                                                | macOS    | —                                         |
|                | `edge-cache-linux`              | `.cache/microsoft-edge` _(subtrees only)_                                                        | Linux    | —                                         |
|                | `arc-cache-macos`               | `Library/Caches/Arc` _(subtrees only)_                                                           | macOS    | —                                         |

Additional exact targets include npm logs and prebuilds, Bun package and transpiler caches, pip, Yarn, Go build, GitHub CLI, TypeScript, Zig, Ruff, treefmt, Giget, Tombi schemas, Neovim compiled Lua and image caches, Vicinae images and the regular file `~/.zcompdump`. Clipboard history and editor state stay in place. On macOS Coffee also checks Zed caches and logs, simulator logs, the T3 updater's `update.zip`, Help downloads, map tiles, Geod temp files (`Library/Containers/com.apple.geod/Data/tmp/*`), SentryCrash, GameKit, Google updater files, Degit, gh-actions-lock, Antigravity logs, retired diagnostic reports and named Spotlight and Apple Media Services cache entries. Pending app updates, backups and system snapshots stay in place. When macOS denies access to a protected cache root (for example without Full Disk Access), Coffee logs a note and skips it instead of failing the run. See the [cache registry](../crates/clean/src/registry/caches.rs) for paths and process guards.

For browsers and supported Electron apps (VS Code, Cursor, Antigravity, Discord, Slack, Notion, Obsidian, Teams and Figma), Coffee targets only `Cache`, `Code Cache`, `GPUCache`, `ShaderCache`, `GrShaderCache`, `DawnCache`, `GraphiteDawnCache`, `DawnGraphiteCache` and `DawnWebGPUCache` subtrees. Browser profiles, cookies, history, extensions, Cargo `registry/src` / `git` / `bin`, Playwright runtimes and agent databases stay protected. Package stores are handled by `tools`.

When a cache contains a symlink such as `~/.cache/nix/flake-registry.json`, Coffee checks the link and its parent, then unlinks only the directory entry. It never follows the link into the Nix store.

Every subtree is also checked for nested repositories (`.git`, `.hg`, `.svn`), key material (`.env`, SSH keys, `*.pem`, etc.), Git-tracked content, symlinks, mount crossings, ownership mismatches, dataless files, active process holders, and whitelist matches.

#### `tools`

Coffee checks for an installed manager and a verified, user-owned cache. It skips busy or protected targets and rechecks the directory and executable before running a command. Dry runs list the commands without invoking them.

- `pnpm store prune --store-dir <store>` for `~/.local/share/pnpm/store` and, on macOS, `~/Library/pnpm/store`.
- `uv cache prune --cache-dir ~/.cache/uv` removes unused entries.
- `brew cleanup --prune=30` on macOS with a standard Homebrew installation and cache. **This can remove outdated installed versions** as well as stale locks and old downloads.

#### `tmp`

Scans shared `/tmp` (physical `/private/tmp` on macOS) and the user's private `$TMPDIR`. Physical duplicates (for example when `$TMPDIR` points to `/tmp`) are scanned once with the **stricter `/tmp` junk-only rule**.

- **Shared `/tmp`:** eligible **only** for known junk prefixes (`nix-develop-`, `nix-shell.`, `chromalayer-vectors-`) and exact names (`dbg.rs`, `msg.txt`), owned by the current user and older than `--min-age` (default `24h`, minimum `1h`).
- **Private `$TMPDIR`:** eligible for stale current-user entries older than `--min-age`, excluding protected names, lock files, sockets, active holders, nested repositories, key material, Git-tracked files, mount crossings, and whitelisted paths.
- **Always protected names** (regardless of age or root):
  - Prefixes: `tmux-`, `aerospace`, `zsh-fzf-tab`, `.com.apple`, `com.apple.`, `zombie-reaper`, `system-cleanup`, `coffee`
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
  2. within the newest `--keep N` generations (minimum `1`), or
  3. newer than `--keep-since` (`0h` disables age retention).
- **GC roots.** Dead roots are eligible unless protected. The full plan also prunes automatic registrations for `result` or `result-*` links to the Nix store, while leaving live direnv roots intact unless you pass `--direnv`. Use `--keep-one` (with `--direnv`) to retain one root per project, or `--no-gcroots` to skip all root pruning. `--no-direnv` remains accepted as an explicit no-op.
- **Store GC & preview:** runs `nix store gc` **after** symlink pruning (skip with `--no-gc`). When `--max` is not set, dry-run calls `nix store gc --dry-run` to report how many unreachable store paths exist **before** link pruning. Nix does not support `--dry-run` alongside `--max`, which Coffee reports explicitly.
- **Optimise:** `--optimise` schedules `nix-store --optimise` **at most once** after pruning and GC.
- **System and all-user profiles.** Dry runs inspect readable fixed roots without sudo. To apply changes from the checkout, use `nix run .#coffee -- clean`. For interactive runs Coffee verifies the root-owned executable and runs `sudo -v` before planning. The helper uses noninteractive sudo for discovery and execution. The helper enumerates allowed roots and rejects stale plans or arbitrary paths. A user-owned Cargo build falls back to user links and store GC for the default run and reports partial coverage. Use `--user-only` to request this scope explicitly.
- **Independent of process snapshots:** `coffee clean nix` does not depend on scanning user processes because Nix protects live store paths with its own locks and GC roots.

#### `system` (macOS only)

Privileged cleanup of fixed root-owned macOS locations. `coffee clean system` is rejected on Linux and with `--user-only`. It is part of the default `coffee clean` on macOS unless `--skip system` or `--user-only` is passed.

- **Privilege boundary.** The client never sends paths to root. Dry runs request a read-only scan from the hidden `__system-helper`; if sudo is unavailable, they fall back to a local readable scan and print a `system-preview` warning. Interactive real runs first verify that the current executable is absolute, regular, root-owned and not group/world-writable, then prompt for sudo in the foreground before planning. The helper rescans the fixed locations itself as root, and the client can only narrow the scan by excluding entries (whitelist, process holders). Applying the plan sends only sealed SHA-256 identity tokens from the plan. The helper aborts the whole batch before the first deletion if any approved entry changed, became busy or lost eligibility, and rechecks each file identity at the sink. A writable Cargo build never self-elevates: it can preview readable files, while a real run reports `system-unavailable` with partial coverage.
- **Fixed roots and retention:**
  - `/Library/Caches`: non-hidden `.cache`, `.tmp` and `.log` files older than **7 days**. `com.apple.iconservices.store` keeps the directory and removes only older eligible files inside. `.app`, `.bundle` and `.mlmodelc` directories, hidden directories, Software Update, App Store, AssetCache, audit, security and Keychains are never traversed.
  - `/Library/Logs/DiagnosticReports`: crash, spin, hang, panic, diagnostic and resource report files older than **7 days**.
  - `/private/var/log`: `.log`, `.gz` and `.asl` files older than **7 days**; security, audit, authentication, firewall, install/system logs and protected names are skipped.
  - `/Library/Logs/Adobe`, `/Library/Logs/CreativeCloud` and `/Library/Logs/adobegc.log`: Adobe log/text files older than **7 days**.
  - `/private/var/db/diagnostics` and `/private/var/db/DiagnosticPipeline`: trace, log, archive and report files older than **7 days**.
  - `/private/var/db/powerlog`: old `.log` and compressed archive files older than **7 days**; active databases and WAL/SHM sidecars stay.
  - `/private/var/db/reportmemoryexception/MemoryLimitViolations`: memory-limit reports older than **30 days**.
  - `/private/var/folders/zz`: root-owned Metal/GPU caches (`com.apple.gpuarchiver`, `com.apple.metal`, `com.apple.metalfe`) under `C` older than **1 day**, and interrupted `com.apple.idleassetsd` `CFNetworkDownload_*.tmp` downloads under `T` older than **1 hour**.
  - `/Library/Developer/CoreSimulator/Caches`: cached files older than **7 days**, skipped while Xcode, Simulator, xcodebuild, simctl or CoreSimulator is running.
  - `/Library/Developer/Xcode/DocumentationCache`: outdated `DeveloperDocumentation*.index` entries older than **7 days**, always retaining the newest index (and ties); skipped while Xcode tools run.
  - `/Applications/Install macOS*.app`: old Apple installers at least **14 days** old whose `DTPlatformVersion` is older than the running macOS major version, with a `com.apple.InstallAssistant*` bundle ID and strict Apple code signature (`codesign --verify --strict -R=anchor apple`), no pending recommended Software Update, no installer or softwareupdate process running, and no open files. Eligibility is re-proved at apply time before removal.
  - `/Library/LaunchAgents` and `/Library/LaunchDaemons`: third-party `.plist` registrations older than **30 days** that point directly to `/Applications/<App>.app/Contents/MacOS/...` and have a matching label and app name. They must not use KeepAlive, MachServices, Sockets, watch paths, queue directories or `BundleProgram`; must have no running process or loaded launchd service; must have no matching bundle in `/Applications`, `/Applications/Utilities`, `/Applications/Nix Apps` or `/System/Applications`; and must have no Spotlight match.
- **Common guards.** Every candidate must be root-owned (`uid 0`), on the same device as its parent, not a symlink, dataless or deletion-protected, and not group- or world-writable. Regular files scanned under the cache/log roots must also have a single hard link and no execute, setuid or setgid bits; they skip hidden/control names, key material and nested repositories. Directories are never deletion targets, except re-proved installers. Every file is checked against a global `lsof` device/inode inventory, so open handles owned by any account exclude it, and against Coffee's process-holder snapshot. Whitelist patterns apply to both `/var/...` and `/private/var/...` aliases and protect ancestors and descendants.
- **Limits and diagnostics.** A scan stops after 300,000 visited entries, 8,192 candidate files or 80 seconds and reports `system-limit` with incomplete coverage; rerun to continue. Permission denials from macOS SIP, Data Vaults, or Full Disk Access are reported as `system-protected` without failing the run; non-permission I/O failures are reported as `system-unreadable` with incomplete coverage; open files are summarized as `system-busy`.
- **Local snapshots:** Coffee lists local APFS snapshots read-only with `tmutil` on local mounts and reports `Kept N local snapshots` (`local-snapshots`). Snapshots are never planned or deleted. See [Known limitations](#known-limitations-and-items-deferred-beyond-v1) for other Mole coverage that is deliberately not included.

#### `orphans` (macOS only)

Looks for leftover `~/Library` entries (`Application Support`, `Caches`, `Preferences/*.plist`, `Containers`, `Saved Application State/*.savedState`, `HTTPStorages`, `WebKit`) for **reviewed GUI-only applications** whose owner is provably absent:

- Currently reviewed families: **IINA** (`com.colliderli.iina`), **VLC** (`org.videolan.vlc`), **Kap** (`com.sindresorhus.Kap`), **Rectangle** (`com.knollsoft.Rectangle`).
- Unknown bundle IDs, shared families, Codex CLI, and Home Manager Zed stay protected.
- Requires a complete app inventory, no matching installed app or managed link (`~/Applications/Home Manager Apps`, `~/.nix-profile/Applications`, `/Applications/Nix Apps`), no matching CLI binary/shim (`~/.nix-profile/bin`, `~/.local/bin`, `/run/current-system/sw/bin`, `/opt/homebrew/bin`, `/usr/local/bin`), and no running process holding or matching the owner.
- Moves to Trash by default. `--permanent` deletes directly and requires typing `yes` on a TTY.

#### `trash`

Empties direct children of the user's Trash.

- **Included in default `coffee clean`** (skip with `--skip trash`).
- **Runs before `orphans`** so newly trashed app leftovers stay recoverable in Trash.
- **Permanent:** explicit `coffee clean trash` prompts on a TTY (`[Enter/y]` confirms, `[n/Ctrl+C]` cancels) or accepts `--yes` non-interactively. In a full `coffee clean`, safe scopes finish immediately and Coffee prompts separately when Trash (or Media) is readable and non-empty.
- On macOS, if Full Disk Access is missing and `~/.Trash` returns permission denied during a full run, Coffee logs a note and skips Trash so the other scopes still run.
- On **Linux**, pairs direct children of `files/` with their corresponding `info/*.trashinfo` restore records; the `files/` and `info/` directories themselves and unmatched records are preserved.

#### `media`

Removes direct children inside these fixed personal media/staging folders (keeping the folders themselves):

- `~/Library/Group Containers/group.net.whatsapp.WhatsApp.shared/Message/Media` (macOS only; skipped while WhatsApp is running)
- `~/Downloads/WhatsApp`
- `~/Downloads/WhatsApp/Delete`
- `~/Downloads/Delete`

- **Scoped denylist exception:** `Group Containers` and `Downloads` remain hard-blocked everywhere else; only entries strictly beneath the four roots above are permitted inside `media`.
- **Always asks permission:** explicit `coffee clean media` prompts on a TTY (`[Enter/y]` confirms, `[n/Ctrl+C]` cancels) or accepts `--yes` non-interactively. In a full `coffee clean`, safe scopes finish immediately and Coffee prompts separately when at least one readable folder is non-empty. Skip with `--skip media`.
- On macOS, if Full Disk Access is missing and `Message/Media` returns permission denied during a full run, Coffee logs a note and skips it so the other scopes still run.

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

In an interactive terminal, `co purge` opens a project-by-project picker. Every artifact starts unselected. Each row shows the project, allocated size, artifact path and age. The footer shows the current path and project totals. Selected sizes are estimates. Shared files can count toward several rows, and execution reconciles hardlinks across the selected artifacts.

| Keys                       | Action                                                  |
| -------------------------- | ------------------------------------------------------- |
| ↑ / ↓, Page Up / Page Down | Move by artifact or page                                |
| [ / ]                      | Jump to the previous or next project                    |
| / then Enter, N            | Find a project or artifact, then jump to the next match |
| Space, A, I                | Toggle one, select all, or invert the selection         |
| X                          | Deselect this project and advance to the next           |
| Enter, then Y              | Confirm the selected count and delete permanently       |
| Q or Ctrl+C                | Quit without deleting anything                          |

At the final prompt, Enter or N returns to selection. Coffee seals only selected actions and rechecks each artifact before removal. If no artifacts qualify, use `coffee purge -n --min-age 1h --verbose` to inspect exclusions.

The picker defaults to a **one-hour** minimum. The default for `--yes`, `--dry-run`, JSON and the plain confirmation prompt on a dumb terminal is **seven days**. This keeps unattended cleanup conservative. Use `coffee purge --min-age 1h -n` to preview the default picker pool. An explicit `--min-age` overrides `[purge].min_age`, which overrides either default.

### Flags

| Flag                   | Default         | Constraints & notes                                                                                           |
| ---------------------- | --------------- | ------------------------------------------------------------------------------------------------------------- |
| `ROOT...`              | config/defaults | Optional positional roots overriding `[projects].roots` and compiled defaults.                                |
| `-n`, `--dry-run`      | `false`         | Build and print the sealed plan without deleting anything.                                                    |
| `-y`, `--yes`          | `false`         | Purge every eligible artifact without the picker. Required for non-TTY mutation.                              |
| `--min-age <DURATION>` | mode or config  | Minimum artifact age of at least `1h`. See the picker and unattended defaults above.                          |
| `--max-depth <N>`      | `6` (or config) | Maximum scan depth relative to each root (`1`–`12`).                                                          |
| `--include-empty`      | `false`         | Include zero-size artifact directories (skipped by default).                                                  |
| `--allow-cloud`        | `false`         | Permit an explicit or configured root under a cloud-synced directory. Dataless placeholders remain protected. |
| `--target <NAME>`      | all enabled     | Restrict to named registry target(s) (repeatable). Unknown or deferred names fail with exit code `2`.         |
| `--list-targets`       | `false`         | Print all 34 enabled and 8 deferred targets with status and proof summaries; does not scan disk.              |
| `--json`               | `false`         | Emit one versioned JSON document to stdout and disable live progress.                                         |
| `-q`, `--quiet`        | `false`         | Suppress routine human output and progress.                                                                   |
| `--no-progress`        | `false`         | Disable live stderr progress even on a TTY.                                                                   |
| `--no-color`           | `false`         | Disable ANSI colors (also honours non-empty `NO_COLOR`).                                                      |
| `-v`, `--verbose`      | `false`         | Include exclusion details, proofs, and guard counts.                                                          |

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
- **`node_modules` workspace proof:** requires matching manifest, lockfile, and install record (resolves workspaces accurately and rejects mismatched ancestor lockfiles). For pnpm the modification-time check allows generated `.pnpm/lock.yaml` and `.pnpm-workspace-state-v1.json` to postdate the install record. Generated `.astro` cache contents also have a time exemption. Other guards still apply.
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
min_age = "7d" # overrides the picker and unattended defaults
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

- **Verification before removal.** Normal cleanup seals each batch before execution and rechecks each target immediately before mutation. Nix pruning and GC stay in dependency order. Coffee measures shared files together before removing either link. Interrupting the command stops further cleanup. Completed changes remain in effect and appear in the report.
- **fd-relative, no-follow operations:** recursive deletions and inspections pin directory descriptors (`openat` / `O_NOFOLLOW`, plus `openat2` `RESOLVE_BENEATH | RESOLVE_NO_SYMLINKS` on Linux where available) and verify exact file identities before unlinking. Direct `remove_dir_all` on unverified paths is never used.
- **Hard denylist:** protects `/`, `$HOME`, `~/Library`, `~/Documents`, `/System`, `/nix/store`, Trash roots, and cloud roots. Symlink unlinks (`nix` generations, `clutter` `result` links) protect the link entry and its physical parent without deleting the link destination. The macOS `system` scope accepts no client-supplied paths: root only rescans fixed locations and only applies sealed identity tokens.
- **Process holder checks:** literal matching across `exe`, `cwd`, open fds, memory mappings, and resolved arguments (never arbitrary command-line substrings). Unknown, failed, or timed-out probes fail closed and keep targets. The `system` helper also checks a global `lsof` device/inode inventory so open files from other accounts are detected.
  - **macOS SIP-restricted Apple system agents:** on macOS, non-Apple processes fail closed on any probe error. For canonical binaries strictly under `/System/Library/` or `/usr/libexec/`, Coffee skips individual `proc_pidfdinfo` descriptors that return `EPERM`/`EACCES` (which macOS denies even to unprivileged `lsof`), still checks their `exe`, `cwd`, mappings, arguments, and readable descriptors, and prints a `process-probe-system-restricted` warning listing affected counts/sample PIDs.
- **Bounded memory & subprocess safety:** config, whitelist, manifest, and plist reads are bounded (with `.take(limit + 1)` to close size-check TOCTOU races). The binary plist parser also limits expanded string, data, and array storage to a 32 MiB budget. Cleanup runs `nix`, `git`, `brew`, `pnpm`, `uv`, `diskutil`, `__nix-helper` and `__system-helper` in isolated process groups without a shell. Helper requests are capped at 1 MiB and replies at 16 MiB. A single deadline covers process exit and nonblocking pipe I/O, including pipes inherited by descendants. Output capture is bounded even while the runner continues draining the pipes.
- **Confirmation.** Interactive `clean` runs immediately, including Nix pruning. Runs that need privileged Nix or macOS system work verify the root-owned executable and run `sudo -v` in the foreground before planning. `clean trash` and `clean orphans --permanent` require typing `yes` unless `--yes` is passed. Non-interactive mutation requires `--yes`. The separate `purge` and `uninstall` commands still show their review prompts.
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

| Old command / flag                                      | Status  | Replacement                                                              |
| ------------------------------------------------------- | ------- | ------------------------------------------------------------------------ |
| `coffee system-cleanup`                                 | Removed | `coffee clean` (now includes macOS `system` cleanup), or explicit scopes |
| `coffee clean --all`                                    | Removed | Bare `coffee clean` or `coffee clean all`                                |
| `coffee clean --no-*`                                   | Removed | `coffee clean --skip <SCOPE>` (or `--only <SCOPE>` / positional scopes)  |
| `coffee clean --deep`                                   | Removed | `coffee clean caches tmp clutter`, `coffee purge`, `coffee clean trash`  |
| `coffee clean -d` / `--collect-garbage`                 | Removed | `coffee clean --only nix` (`nix-collect-garbage -d` is never run)        |
| `coffee clean --clean-gcroots`                          | Removed | Included in `coffee clean nix` (use `--no-gcroots` to skip)              |
| `coffee clean --clean-tmp` / `coffee clean-tmp`         | Removed | `coffee clean --only tmp`                                                |
| `coffee clean --clean-clutter` / `coffee clean-clutter` | Removed | `coffee clean --only clutter`                                            |
| `coffee clean --purge-projects`                         | Removed | `coffee purge`                                                           |
| `coffee clean --delete-current`                         | Removed | Not supported; switch the profile to a retained generation first         |
| `coffee clean --no-stats`                               | Removed | Summary is part of the plan; use `--quiet` for less output               |
| `coffee clean --select` / `--categories` / `--exclude`  | Removed | Pass `--only <SCOPE>` or positional scopes instead                       |
| `coffee clean --whitelist`                              | Removed | `coffee clean whitelist <list\|add\|remove>`                             |
| `coffee clean nix --keep-generations <N>`               | Removed | Use `--keep <N>`                                                         |
| `coffee clean tmp --tmp-min-age <DUR>`                  | Removed | Use `--min-age <DUR>`                                                    |

---

## Known limitations and items deferred beyond v1

- Package managers decide which entries to remove at execution time. Their planned savings are unknown.
- **Linux runtime verification:** unit/eval checks cover Linux, but live Linux runtime testing (e.g. `/proc` probes, XDG Trash pairing, `openat2`) should still be confirmed on a Linux host or CI.
- **macOS system cleanup coverage:** Coffee ports Mole's privileged `clean_deep_system` locations plus old Apple installers and orphaned third-party system LaunchAgents/LaunchDaemons. It leaves local APFS snapshots intact (reported only), and does not clean user-owned GPU or wallpaper caches outside `/private/var/folders/zz`, Chromium browser code-signature clones, Rosetta or media caches, cached device firmware (`*.ipsw`), or incomplete Time Machine backups. For `com.apple.iconservices.store`, Coffee keeps the directory and removes only eligible older files. Applying the `system` scope requires a root-owned Coffee executable (`nix run` or the installed package); a writable Cargo build produces only a local preview.
- **Deferred features:**
  - Machine-readable previews for package manager commands and an adapter for `nb cleanup`
  - Native Nix closure diffing (report model is ready; no `dix` dependency)
  - Linux external-volume validation
  - System LaunchDaemons, login items, and background task management in `coffee uninstall`
  - Additional reviewed `orphans` families beyond `IINA`, `VLC`, `Kap`, and `Rectangle`
  - Report-only broken-reference scan and separate `coffee analyze` APFS/apparent-size fixes
