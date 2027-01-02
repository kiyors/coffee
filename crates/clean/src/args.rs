//! Native CLI grammar and validation for `coffee clean`.

use crate::plan::Scope;
use clap::{Args, Subcommand, ValueEnum};
use std::path::PathBuf;
use std::time::Duration;

/// Default scopes exercised when `coffee clean` is invoked with no scope filter.
pub const DEFAULT_SCOPES: &[CleanScope] = &[
    CleanScope::Nix,
    #[cfg(target_os = "macos")]
    CleanScope::System,
    CleanScope::Caches,
    CleanScope::Tmp,
    CleanScope::Clutter,
    CleanScope::Tools,
    CleanScope::Trash,
    #[cfg(target_os = "macos")]
    CleanScope::Orphans,
    CleanScope::Media,
];

/// Default Nix generation retention count when `nix` is explicitly selected.
pub const DEFAULT_KEEP_GENERATIONS: u32 = 5;

/// Default Nix generation retention age window when `nix` is explicitly selected.
pub const DEFAULT_KEEP_SINCE: &str = "14d";

/// Default `tmp` minimum age duration string.
pub const DEFAULT_TMP_MIN_AGE_STR: &str = "24h";

/// Valid named scopes accepted by `coffee clean [SCOPE]...` and `--only <SCOPE>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, ValueEnum)]
pub enum CleanScope {
    /// Default maintenance plan, including system and per-user Nix cleanup
    All,
    /// Validated Nix generation links, GC roots, and owner store GC/optimise
    Nix,
    /// Stale macOS system caches, logs and diagnostics (macOS only; requires sudo)
    System,
    /// Package manager maintenance (pnpm, uv; Homebrew on macOS)
    Tools,
    /// Exact registry cache paths
    Caches,
    /// Current user's stale `$TMPDIR` entries and known `/tmp` junk
    Tmp,
    /// Loose project clutter files and Nix `result`/`result-*` symlinks
    Clutter,
    /// App data whose owner is provably absent (macOS only; Trash by default)
    Orphans,
    /// Contents of the user's Trash (prompts separately during a full clean)
    Trash,
    /// WhatsApp media and Downloads cleanup folders (prompts separately during a full clean)
    Media,
    /// Metadata only on a validated external volume (macOS only; `--path` required)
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
            Self::Media => Scope::Media,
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

/// Targets that can be omitted from the default `coffee clean` run via `--skip`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, ValueEnum)]
pub enum SkipTarget {
    /// Skip Nix profiles, GC roots and store GC
    Nix,
    /// Skip macOS system caches, logs and diagnostics (macOS only)
    System,
    /// Skip package manager cleanup (pnpm, uv; Homebrew on macOS)
    Tools,
    /// Skip registry cache paths
    Caches,
    /// Skip stale temporary files
    Tmp,
    /// Skip project clutter and `result` symlinks
    Clutter,
    /// Skip orphaned app leftovers
    Orphans,
    /// Skip emptying the user's Trash
    Trash,
    /// Skip WhatsApp media and Downloads cleanup folders
    Media,
    /// Skip the interactive project purge picker after a full clean
    Purge,
}

impl SkipTarget {
    pub const fn matches_scope(self, scope: CleanScope) -> bool {
        matches!(
            (self, scope),
            (Self::Nix, CleanScope::Nix)
                | (Self::System, CleanScope::System)
                | (Self::Tools, CleanScope::Tools)
                | (Self::Caches, CleanScope::Caches)
                | (Self::Tmp, CleanScope::Tmp)
                | (Self::Clutter, CleanScope::Clutter)
                | (Self::Orphans, CleanScope::Orphans)
                | (Self::Trash, CleanScope::Trash)
                | (Self::Media, CleanScope::Media)
        )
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

    /// Clean only the named scope(s); repeatable or comma-separated (replaces the default plan)
    #[arg(long, value_enum, value_name = "SCOPE", value_delimiter = ',')]
    pub only: Vec<CleanScope>,

    /// Skip one or more default targets (including `purge`); repeatable or comma-separated
    #[arg(long, value_enum, value_name = "SCOPE", value_delimiter = ',')]
    pub skip: Vec<SkipTarget>,

    // --- Common output & control flags ---
    /// Build and print the plan without deleting anything
    #[arg(short = 'n', long, default_value_t = false)]
    pub dry_run: bool,

    /// Allow non-interactive cleanup or skip confirmation for Trash, Media, and permanent orphan removal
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
    #[arg(long, default_value_t = false, hide = cfg!(not(target_os = "macos")))]
    pub no_notify: bool,

    /// Print additional diagnostic details (exclusions, guard evidence)
    #[arg(long, default_value_t = false)]
    pub verbose: bool,

    // --- Scope-specific non-Nix options ---
    /// External volume path (macOS only; required with `external`)
    #[arg(long, value_name = "VOLUME", hide = cfg!(not(target_os = "macos")))]
    pub path: Option<PathBuf>,

    /// Minimum age for `tmp` entries (default: 24h, minimum: 1h)
    #[arg(long, value_name = "DURATION")]
    pub min_age: Option<String>,

    /// Delete directly instead of moving to Trash (macOS only; valid with `orphans`)
    #[arg(long, default_value_t = false, hide = cfg!(not(target_os = "macos")))]
    pub permanent: bool,

    /// Skip macOS system cleanup and limit Nix pruning to your own links, without sudo
    #[arg(long, conflicts_with_all = ["system", "all_users"])]
    pub user_only: bool,

    /// Keep live direnv roots (default; accepted for explicitness)
    #[arg(long, conflicts_with_all = ["direnv", "keep_one"])]
    pub no_direnv: bool,

    // --- Nix options (valid only when `nix` scope is selected) ---
    /// Keep the newest N Nix generations (minimum: 1; default: 1 for full clean, 5 for explicit nix)
    #[arg(long, value_name = "N")]
    pub keep: Option<u32>,

    /// Keep Nix generations newer than this duration (`0h` allowed; default: 0h for full clean, 14d for explicit nix)
    #[arg(long, value_name = "DURATION")]
    pub keep_since: Option<String>,

    /// Clean only one user-owned Nix profile; skips GC-root cleanup
    #[arg(long, value_name = "PATH")]
    pub profile: Option<PathBuf>,

    /// Include root-owned Nix system profile and root GC roots via the Nix helper
    #[arg(long, default_value_t = false)]
    pub system: bool,

    /// Include per-user Nix profiles under `/nix/var/nix/profiles/per-user/*` via the Nix helper
    #[arg(long, default_value_t = false)]
    pub all_users: bool,

    /// Skip `nix store gc`; still prune planned symlinks
    #[arg(long, default_value_t = false)]
    pub no_gc: bool,

    /// Skip GC-root discovery and pruning
    #[arg(long, default_value_t = false)]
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
}

/// Validated, normalized options for a `coffee clean` execution.
#[derive(Debug, Clone)]
pub struct ValidatedCleanPlan {
    pub scopes: Vec<Scope>,
    pub automatic_nix: bool,
    pub skip_purge: bool,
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
}

/// Validated Nix option bundle (used when `nix` scope is selected).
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

mod validate;
