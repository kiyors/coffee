//! `coffee`: start a toolchain flake, diagnose its environment, maintain the
//! machine (`maint`), and refresh the repo's pins (`net`).

use std::path::PathBuf;
use std::process::ExitCode;

#[cfg(feature = "net")]
use anyhow::bail;
use anyhow::Result;
use clap::{Args, Parser, Subcommand};

#[cfg(feature = "maint")]
use clap::CommandFactory;
#[cfg(feature = "maint")]
use clap_complete::{generate, Shell};

use init::templates;

#[cfg(feature = "net")]
use pins::{pin, update};

// A bare `coffee` prints the commands instead of picking one for the
// user: `doctor` reads the environment and exits non-zero on a broken one,
// which is a surprising answer to "what does this do?".
#[derive(Parser)]
#[command(name = "coffee", version, arg_required_else_help = true)]
#[cfg_attr(
    all(feature = "net", feature = "maint"),
    command(
        about = "Start a toolchain flake, diagnose its environment, maintain the machine and refresh Coffee and Co's pins"
    )
)]
#[cfg_attr(
    all(not(feature = "net"), feature = "maint"),
    command(about = "Start a toolchain flake, diagnose its environment and maintain the machine")
)]
#[cfg_attr(
    all(feature = "net", not(feature = "maint")),
    command(
        about = "Start a toolchain flake, diagnose its environment and refresh Coffee and Co's pins"
    )
)]
#[cfg_attr(
    all(not(feature = "net"), not(feature = "maint")),
    command(about = "Start a toolchain flake and diagnose its environment")
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Args)]
#[cfg_attr(feature = "maint", command(args_conflicts_with_subcommands = true))]
struct DoctorCliArgs {
    #[cfg(feature = "maint")]
    #[command(subcommand)]
    subcommand: Option<DoctorSubcommand>,

    /// Run only project toolchain checks
    #[cfg(feature = "maint")]
    #[arg(long, default_value_t = false, conflicts_with = "system")]
    toolchains: bool,

    /// Run only machine maintenance checks
    #[cfg(feature = "maint")]
    #[arg(long, default_value_t = false, conflicts_with = "toolchains")]
    system: bool,

    /// Also list processes that `reap-zombies` would target right now
    #[cfg(feature = "maint")]
    #[arg(long, default_value_t = false)]
    reap_candidates: bool,

    /// Exit non-zero when a maintenance warning or failure is reported
    #[cfg(feature = "maint")]
    #[arg(long, default_value_t = false)]
    strict: bool,

    /// Only print maintenance warnings and failures
    #[cfg(feature = "maint")]
    #[arg(short, long, default_value_t = false)]
    quiet: bool,
}

#[cfg(feature = "maint")]
#[derive(Debug, Subcommand)]
enum DoctorSubcommand {
    /// Run only project toolchain checks
    Toolchains,
    /// Run only machine maintenance checks
    System(doctor::system::DoctorArgs),
}

#[cfg(feature = "maint")]
#[derive(Debug, Args)]
struct CompletionArgs {
    #[arg(value_enum)]
    shell: Shell,

    /// Command name to generate completions for (default: "coffee")
    #[arg(long, default_value = "coffee")]
    bin_name: String,
}

/// Arguments for `coffee up`. With `net`, also accepts `--pins [SCOPE]` to
/// refresh `coffee`'s own `data/` pins via `pins::update`.
#[cfg(feature = "maint")]
#[derive(Debug, Args)]
struct UpCliArgs {
    #[command(flatten)]
    local: up::UpArgs,

    /// Refresh coffee's own data/ pins instead of local pkgs/ and overlays/ (default scope: all)
    #[cfg(feature = "net")]
    #[arg(
        long,
        value_name = "SCOPE",
        num_args = 0..=1,
        default_missing_value = "all",
        value_parser = clap::builder::PossibleValuesParser::new(pins::update::SCOPES)
    )]
    pins: Option<String>,

    /// Re-verify pinned data provenance when using --pins
    #[cfg(feature = "net")]
    #[arg(long, requires = "pins")]
    check: bool,

    /// Repository root holding data/ when using --pins
    #[cfg(feature = "net")]
    #[arg(long, default_value = ".", requires = "pins")]
    root: PathBuf,
}

#[derive(Subcommand)]
enum Command {
    /// Rewrite the pins in data/ from upstream
    #[cfg(feature = "net")]
    Update {
        /// What to refresh
        #[arg(
            default_value = "all",
            value_parser = clap::builder::PossibleValuesParser::new(pins::update::SCOPES)
        )]
        what: String,
        /// Pin one release instead of upstream's latest: a huacnlee/cargo
        /// version (with `cargo` or the default `all` scope), or a tsrs,
        /// Laravel CLI, LLVM, Lean, blaze or forge release with that scope
        #[arg(long)]
        version: Option<String>,
        /// Re-verify the provenance of the already pinned data without
        /// writing it or taking the update lock
        #[arg(long)]
        check: bool,
        /// Repository root holding data/
        #[arg(long, default_value = ".")]
        root: PathBuf,
    },
    /// Check that the toolchains on PATH work: cargo is the fork, and Node.js,
    /// Python, Go, Zig, Deno and Elm match the project; also checks machine
    /// maintenance health when built with `maint`
    Doctor(DoctorCliArgs),
    /// Write a flake.nix in this directory from its project files; with a
    /// directory, create a new project there from a template instead
    Init {
        /// Replace an existing flake.nix (only when no directory is given)
        #[arg(long)]
        force: bool,
        /// Create a new project in this directory from a template; the
        /// directory must not already exist
        directory: Option<PathBuf>,
        /// Template name from github:kiyors/coffee (default: empty)
        template: Option<String>,
    },
    /// Add a template to the project in the current directory
    Add {
        /// Template name from github:kiyors/coffee (default: empty)
        template: Option<String>,
    },
    /// Print what a project needs to pin a toolchain version
    #[cfg(feature = "net")]
    #[command(subcommand)]
    Pin(Pin),
    /// Reap stale, CPU-heavy orphaned developer processes
    #[cfg(feature = "maint")]
    ReapZombies(reap::ReapArgs),
    /// Clean without a review prompt, including old Nix generations. Preview with --dry-run
    ///
    /// A full interactive run ends with a project purge picker if artifacts qualify.
    /// Nothing starts selected. Use --no-purge to skip it. The --yes flag never purges projects.
    #[cfg(feature = "maint")]
    Clean(Box<clean::CleanArgs>),
    /// Select project artifacts interactively and permanently delete only the confirmed selection
    #[cfg(feature = "maint")]
    Purge(purge::PurgeArgs),
    /// Uninstall macOS apps and their owned data, using Trash by default
    #[cfg(feature = "maint")]
    Uninstall(uninstall::UninstallArgs),
    /// Removed legacy command (kept hidden to emit migration guidance)
    #[cfg(feature = "maint")]
    #[command(name = "system-cleanup", hide = true)]
    SystemCleanup {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true, hide = true)]
        _args: Vec<String>,
    },
    /// Deprecated alias for `coffee clean tmp`
    #[cfg(feature = "maint")]
    #[command(hide = true)]
    CleanTmp(clean::LegacyTmpArgs),
    /// Deprecated alias for `coffee clean clutter`
    #[cfg(feature = "maint")]
    #[command(name = "clean-clutter", alias = "clean-files", hide = true)]
    CleanClutter(clean::LegacyClutterArgs),
    /// Hidden privileged Nix helper (versioned JSON on stdin)
    #[cfg(feature = "maint")]
    #[command(name = "__nix-helper", hide = true)]
    NixHelper,
    #[cfg(all(feature = "maint", target_os = "macos"))]
    #[command(name = "__system-helper", hide = true)]
    SystemHelper,
    /// Report which directories are using the most disk space
    #[cfg(feature = "maint")]
    Space(space::SpaceArgs),
    /// Update self-maintained Nix packages (`pkgs/`) and overlays (`overlays/`),
    /// or `coffee`'s own `data/` pins with `--pins` (`net`)
    #[cfg(feature = "maint")]
    Up(UpCliArgs),
    /// Generate shell completions
    #[cfg(feature = "maint")]
    GenerateCompletion(CompletionArgs),
    // The user build (`packages.coffee`, what `nix run
    // github:kiyors/coffee` runs) leaves out `update` and `pin`, so
    // `-- pin rust 1.99` lands here; say where the command went instead of
    // clap's bare "unrecognized subcommand".
    #[cfg(not(feature = "net"))]
    #[command(external_subcommand)]
    Missing(Vec<String>),
}

#[cfg(feature = "net")]
#[derive(Subcommand)]
enum Pin {
    /// The flake input and sha256 for a rustup channel
    Rust {
        /// A rustup channel: stable, 1.99, nightly-2026-11-01, ...
        channel: String,
    },
    /// The flake input and sha256 for a Node.js release's SHASUMS256.txt
    Node {
        /// An exact release: 22.11.0, v24.1.0, ...
        version: String,
    },
    /// The per-system hashes for an Elm compiler release the pins do not cover
    Elm {
        /// A compiler release: 0.19.3 (npm's 0.19.3-0 form also works)
        version: String,
    },
    /// The per-system hashes for a Go release the pins do not cover
    Go {
        /// An exact release: 1.25.3, go1.27rc1, ...
        version: String,
    },
    /// The `sha256sums` input for a Python release the pins do not cover
    Python {
        /// An exact release: 3.14.0
        version: String,
    },
    /// Swift is nixpkgs-only; not pinned by coffee
    Swift {
        /// A Swift release, such as 6.0.2
        version: String,
    },
    /// Elixir is nixpkgs-only; not pinned by coffee
    Elixir {
        /// An Elixir release, such as 1.17.3
        version: String,
    },
    /// The HashiCorp tools are nixpkgs-only; not pinned by coffee
    Hashi {
        /// A tool and release, such as terraform 1.13.0
        version: String,
    },
}

mod dispatch;

use dispatch::run;

fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err(err) => {
            let msg = format_error(&err);
            if stderr_color_enabled() {
                if let Some(rest) = msg.strip_prefix("coffee:") {
                    eprintln!("\x1b[1;31m✗ coffee:\x1b[0m{rest}");
                } else {
                    eprintln!("\x1b[1;31m✗\x1b[0m {msg}");
                }
            } else {
                eprintln!("{msg}");
            }
            ExitCode::FAILURE
        }
    }
}

fn stderr_color_enabled() -> bool {
    use std::io::IsTerminal;
    let no_color = std::env::var_os("NO_COLOR").is_some_and(|v| !v.is_empty());
    let dumb = std::env::var_os("TERM").is_some_and(|v| v == "dumb");
    !no_color && !dumb && std::io::stderr().is_terminal()
}

/// Library errors rarely carry the `coffee:` prefix, so add it once at the
/// CLI boundary instead of repeating it in every context string. A handful of
/// messages (gpg.rs) already start with it, so leave those alone.
fn format_error(err: &anyhow::Error) -> String {
    let message = format!("{err:#}");
    if message.starts_with("coffee:") {
        message
    } else {
        format!("coffee: {message}")
    }
}

#[cfg(feature = "maint")]
fn exit_from_bool(succeeded: bool) -> ExitCode {
    if succeeded {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

#[cfg(test)]
mod tests;
