//! Native CLI grammar, validation, and legacy migration contract (plan sections 7.1, 7.2, 7.6).

use crate::plan::Scope;
use clap::{Args, Subcommand, ValueEnum};
use std::path::PathBuf;
use std::time::Duration;

/// Default scopes exercised when `coffee clean` is invoked with no positional scopes.
pub const DEFAULT_SCOPES: &[CleanScope] = &[
    CleanScope::Nix,
    #[cfg(target_os = "macos")]
    CleanScope::System,
    CleanScope::Caches,
    CleanScope::Tmp,
    CleanScope::Clutter,
    CleanScope::Tools,
    #[cfg(target_os = "macos")]
    CleanScope::Orphans,
];

/// Default Nix generation retention count (carried over from existing coffee defaults).
pub const DEFAULT_KEEP_GENERATIONS: u32 = 5;

/// Default Nix generation retention age window.
pub const DEFAULT_KEEP_SINCE: &str = "14d";

/// Default `tmp` minimum age duration string.
pub const DEFAULT_TMP_MIN_AGE_STR: &str = "24h";

/// Valid named scopes accepted by `coffee clean [SCOPE]...`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, ValueEnum)]
pub enum CleanScope {
    /// Default maintenance plan, including system and per-user Nix cleanup
    All,
    /// Validated Nix generation links, GC roots, and owner store GC/optimise
    Nix,
    /// Stale macOS system caches, logs and diagnostics (requires sudo to apply)
    System,
    /// Package manager maintenance (pnpm, uv and Homebrew)
    Tools,
    /// Exact registry cache paths
    Caches,
    /// Current user's stale `$TMPDIR` entries and known `/tmp` junk
    Tmp,
    /// Loose project clutter files and Nix `result`/`result-*` symlinks
    Clutter,
    /// App data whose owner is provably absent (Trash by default)
    Orphans,
    /// Contents of the user's Trash
    Trash,
    /// Metadata only on a validated external volume (`--path` required)
    External,
}

impl CleanScope {
    pub const fn to_plan_scope(self) -> Option<Scope> {
        Some(match self {
            Self::All => return None,
            Self::Nix => Scope::Nix,
            Self::System => Scope::System,
            Self::Caches => Scope::Caches,
            Self::Tools => Scope::Tools,
            Self::Tmp => Scope::Tmp,
            Self::Clutter => Scope::Clutter,
            Self::Orphans => Scope::Orphans,
            Self::Trash => Scope::Trash,
            Self::External => Scope::External,
        })
    }

    pub const fn as_str(self) -> &'static str {
        match self.to_plan_scope() {
            Some(s) => s.as_str(),
            None => "all",
        }
    }
}

/// Configuration subcommands nested under `coffee clean`.
#[derive(Debug, Clone, PartialEq, Eq, Subcommand)]
pub enum CleanSubcommand {
    /// Manage additive protection patterns in `~/.config/coffee/config.toml`
    #[command(subcommand)]
    Whitelist(WhitelistCommand),
}

/// Subcommands for `coffee clean whitelist`.
#[derive(Debug, Clone, PartialEq, Eq, Subcommand)]
pub enum WhitelistCommand {
    /// List configured whitelist patterns
    List,
    /// Add a glob pattern to `[clean].whitelist`
    Add {
        /// Path or glob pattern to protect (additive protection only)
        pattern: String,
    },
    /// Remove an exact glob pattern from `[clean].whitelist`
    Remove {
        /// Exact pattern previously added to `[clean].whitelist`
        pattern: String,
    },
}

/// Arguments for `coffee clean [SCOPE]... [OPTIONS]`.
#[derive(Debug, Clone, Default, Args)]
#[command(args_conflicts_with_subcommands = true)]
pub struct CleanArgs {
    #[command(subcommand)]
    pub subcommand: Option<CleanSubcommand>,

    /// Scopes to clean (default: all). Explicit scopes replace the default
    #[arg(value_enum)]
    pub scopes: Vec<CleanScope>,

    // --- Common output & control flags ---
    /// Build and print the plan without deleting anything
    #[arg(short = 'n', long, default_value_t = false)]
    pub dry_run: bool,

    /// Allow non-interactive cleanup or skip confirmation for Trash and permanent orphan removal
    #[arg(short = 'y', long, default_value_t = false)]
    pub yes: bool,

    /// Emit one versioned JSON document to stdout (disables live progress)
    #[arg(long, default_value_t = false)]
    pub json: bool,

    /// Suppress routine human output and progress (errors and JSON unaffected)
    #[arg(short = 'q', long, default_value_t = false)]
    pub quiet: bool,

    /// Disable live stderr progress even on a TTY
    #[arg(long, default_value_t = false)]
    pub no_progress: bool,

    /// Disable ANSI color styling
    #[arg(long, default_value_t = false)]
    pub no_color: bool,

    /// Do not send a macOS completion notification
    #[arg(long, default_value_t = false)]
    pub no_notify: bool,

    /// Print additional diagnostic details (exclusions, guard evidence)
    #[arg(long, default_value_t = false)]
    pub verbose: bool,

    // --- Scope-specific non-Nix options ---
    /// External volume path (required with `external`; invalid otherwise)
    #[arg(long, value_name = "VOLUME")]
    pub path: Option<PathBuf>,

    /// Minimum age for `tmp` entries (default: 24h, minimum: 1h)
    #[arg(long, value_name = "DURATION")]
    pub min_age: Option<String>,

    /// Deprecated alias for `--min-age` (accepts durations like `24h` or integer seconds)
    #[arg(long, hide = true, value_name = "DURATION_OR_SECS")]
    pub tmp_min_age: Option<String>,

    /// Delete directly instead of moving to Trash (valid only with `orphans`)
    #[arg(long, default_value_t = false)]
    pub permanent: bool,

    /// Use the default maintenance plan (same as clean all)
    #[arg(long)]
    pub all: bool,

    /// Leave Nix profiles, GC roots and the store alone in the default plan
    #[arg(long)]
    pub no_nix: bool,

    /// Skip macOS system cleanup in a full run (Nix has its own --no-nix flag)
    #[arg(long)]
    pub no_system: bool,

    /// Skip package manager commands in the default plan
    #[arg(long)]
    pub no_tools: bool,

    /// Skip the interactive project purge picker after a full clean
    #[arg(long)]
    pub no_purge: bool,

    /// Skip macOS system cleanup and limit Nix pruning to your own links, without sudo
    #[arg(long, conflicts_with_all = ["system", "all_users"])]
    pub user_only: bool,

    /// Keep live direnv roots in the default plan
    #[arg(long, conflicts_with_all = ["direnv", "keep_one"])]
    pub no_direnv: bool,

    // --- Nix options (valid only when `nix` scope is selected) ---
    /// Keep the newest N Nix generations (minimum: 1; default: 1 for all, 5 for explicit nix)
    #[arg(long, value_name = "N")]
    pub keep: Option<u32>,

    /// Deprecated alias for `--keep` (requires `nix` scope)
    #[arg(long, hide = true, value_name = "N")]
    pub keep_generations: Option<u32>,

    /// Keep Nix generations newer than this duration (`0h` allowed; default: 0h for all, 14d for explicit nix)
    #[arg(long, value_name = "DURATION")]
    pub keep_since: Option<String>,

    /// Clean only one user-owned Nix profile; skips GC-root cleanup
    #[arg(long, value_name = "PATH")]
    pub profile: Option<PathBuf>,

    /// Include root-owned system profile and root GC roots via the Nix helper
    #[arg(long, default_value_t = false)]
    pub system: bool,

    /// Include per-user profiles under `/nix/var/nix/profiles/per-user/*` via the Nix helper
    #[arg(long, default_value_t = false)]
    pub all_users: bool,

    /// Skip `nix store gc`; still prune planned symlinks
    #[arg(long, visible_alias = "nogc", default_value_t = false)]
    pub no_gc: bool,

    /// Skip GC-root discovery and pruning
    #[arg(long, visible_alias = "nogcroots", default_value_t = false)]
    pub no_gcroots: bool,

    /// Allow age-based pruning of live direnv GC roots
    #[arg(long, default_value_t = false)]
    pub direnv: bool,

    /// Keep at least one GC root per direnv project (requires `--direnv`)
    #[arg(long, default_value_t = false)]
    pub keep_one: bool,

    /// Allow GC-root walking across filesystem boundaries
    #[arg(short = 'x', long, default_value_t = false)]
    pub cross_filesystems: bool,

    /// Run `nix-store --optimise` once after pruning/GC (requires `nix` scope)
    #[arg(long, default_value_t = false)]
    pub optimise: bool,

    /// Pass `--max` to `nix store gc` (invalid with `--no-gc`)
    #[arg(long, value_name = "SIZE")]
    pub max: Option<String>,

    // --- Hidden legacy flags retained strictly to emit actionable migration errors ---
    #[arg(short = 'd', long, hide = true, default_value_t = false)]
    pub collect_garbage: bool,

    #[arg(long, hide = true, default_value_t = false)]
    pub clean_gcroots: bool,

    #[arg(long, hide = true, default_value_t = false)]
    pub clean_tmp: bool,

    #[arg(long, hide = true, alias = "clean-files", default_value_t = false)]
    pub clean_clutter: bool,

    #[arg(long, hide = true, default_value_t = false)]
    pub deep: bool,

    #[arg(long, hide = true, default_value_t = false)]
    pub purge_projects: bool,

    #[arg(long, hide = true, default_value_t = false)]
    pub no_stats: bool,

    #[arg(long, hide = true, default_value_t = false)]
    pub delete_current: bool,

    #[arg(long, hide = true, value_name = "VAL")]
    pub select: Option<String>,

    #[arg(long, hide = true, value_name = "VAL")]
    pub categories: Option<String>,

    #[arg(long, hide = true, value_name = "VAL")]
    pub exclude: Option<String>,

    #[arg(long, hide = true, default_value_t = false)]
    pub whitelist: bool,
}

/// Validated, normalized options for a `coffee clean` execution.
#[derive(Debug, Clone)]
pub struct ValidatedCleanPlan {
    pub scopes: Vec<Scope>,
    pub automatic_nix: bool,
    pub dry_run: bool,
    pub yes: bool,
    pub json: bool,
    pub quiet: bool,
    pub no_progress: bool,
    pub no_color: bool,
    pub no_notify: bool,
    pub verbose: bool,
    pub permanent: bool,
    pub tmp_min_age: Duration,
    pub external_path: Option<PathBuf>,
    pub nix: Option<NixOptions>,
    pub deprecation_warnings: Vec<String>,
}

/// Validated Nix option bundle (used when `nix` scope is selected; executed in M3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NixOptions {
    pub keep: u32,
    pub keep_since: Duration,
    pub profile: Option<PathBuf>,
    pub system: bool,
    pub all_users: bool,
    pub no_gc: bool,
    pub no_gcroots: bool,
    pub direnv: bool,
    pub keep_one: bool,
    pub cross_filesystems: bool,
    pub optimise: bool,
    pub max: Option<String>,
}

/// Deprecated arguments for hidden `coffee clean-tmp` alias.
#[derive(Debug, Clone, Default, Args)]
pub struct LegacyTmpArgs {
    /// Build and print the plan without deleting anything
    #[arg(short = 'n', long, default_value_t = false)]
    pub dry_run: bool,

    /// Skip confirmation prompt
    #[arg(short = 'y', long, default_value_t = false)]
    pub yes: bool,

    /// Emit JSON report to stdout
    #[arg(long, default_value_t = false)]
    pub json: bool,

    /// Suppress routine output
    #[arg(short = 'q', long, default_value_t = false)]
    pub quiet: bool,

    /// Disable live progress
    #[arg(long, default_value_t = false)]
    pub no_progress: bool,

    /// Disable ANSI colors
    #[arg(long, default_value_t = false)]
    pub no_color: bool,

    /// Minimum age (duration string such as `24h`, or integer seconds; default 24h, minimum 1h)
    #[arg(long, value_name = "DURATION_OR_SECS")]
    pub min_age: Option<String>,
}

impl LegacyTmpArgs {
    pub fn into_clean_args(self) -> CleanArgs {
        CleanArgs {
            scopes: vec![CleanScope::Tmp],
            dry_run: self.dry_run,
            yes: self.yes,
            json: self.json,
            quiet: self.quiet,
            no_progress: self.no_progress,
            no_color: self.no_color,
            tmp_min_age: self.min_age,
            ..CleanArgs::default()
        }
    }
}

/// Deprecated arguments for hidden `coffee clean-clutter` / `clean-files` aliases.
#[derive(Debug, Clone, Default, Args)]
pub struct LegacyClutterArgs {
    /// Build and print the plan without deleting anything
    #[arg(short = 'n', long, default_value_t = false)]
    pub dry_run: bool,

    /// Skip confirmation prompt
    #[arg(short = 'y', long, default_value_t = false)]
    pub yes: bool,

    /// Emit JSON report to stdout
    #[arg(long, default_value_t = false)]
    pub json: bool,

    /// Suppress routine output
    #[arg(short = 'q', long, default_value_t = false)]
    pub quiet: bool,

    /// Disable live progress
    #[arg(long, default_value_t = false)]
    pub no_progress: bool,

    /// Disable ANSI colors
    #[arg(long, default_value_t = false)]
    pub no_color: bool,

    /// Deprecated project roots option (rejected; configure `[projects].roots` instead)
    #[arg(short, long, hide = true)]
    pub paths: Vec<PathBuf>,
}

impl LegacyClutterArgs {
    pub fn into_clean_args(self) -> Result<CleanArgs, String> {
        if !self.paths.is_empty() {
            return Err(
                "coffee: `clean-clutter --paths` is no longer supported; configure `[projects].roots` in `~/.config/coffee/config.toml` and run `coffee clean clutter`"
                    .into(),
            );
        }
        Ok(CleanArgs {
            scopes: vec![CleanScope::Clutter],
            dry_run: self.dry_run,
            yes: self.yes,
            json: self.json,
            quiet: self.quiet,
            no_progress: self.no_progress,
            no_color: self.no_color,
            ..CleanArgs::default()
        })
    }
}

mod validate;

/// Error message emitted when the removed `coffee system-cleanup` command is invoked.
pub const REMOVED_SYSTEM_CLEANUP_ERROR: &str =
    "coffee: `coffee system-cleanup` has been removed; use `coffee clean` with explicit scopes (the old default always ran Nix GC and could self-elevate)";
