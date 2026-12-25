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
    /// Clean old Nix generations, with optional deep cache cleanup
    #[cfg(feature = "maint")]
    #[command(name = "system-cleanup", visible_alias = "clean")]
    SystemCleanup(clean::CleanupArgs),
    /// Clean stale temporary build and scratch files from /tmp
    #[cfg(feature = "maint")]
    CleanTmp(clean::tmp::TmpArgs),
    /// Clean loose project build clutter (`*.tsbuildinfo`, `*.pyc`, `.DS_Store`, stale logs, result symlinks)
    #[cfg(feature = "maint")]
    #[command(name = "clean-clutter", visible_alias = "clean-files")]
    CleanClutter(clean::clutter::ClutterArgs),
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

fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err(err) => {
            eprintln!("{}", format_error(&err));
            ExitCode::FAILURE
        }
    }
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

fn run() -> Result<ExitCode> {
    match Cli::parse().command {
        #[cfg(not(feature = "maint"))]
        Command::Doctor(_) => doctor::run(),
        #[cfg(feature = "maint")]
        Command::Doctor(args) => match args.subcommand {
            Some(DoctorSubcommand::Toolchains) => Ok(exit_from_bool(doctor::run_ok()?)),
            Some(DoctorSubcommand::System(sys_args)) => {
                Ok(exit_from_bool(doctor::system::run(&sys_args)))
            }
            None => {
                let sys_only = args.system || args.reap_candidates || args.strict || args.quiet;
                let run_toolchains = args.toolchains || !sys_only;
                let run_system = args.system || !args.toolchains;

                let mut ok = true;
                if run_toolchains {
                    ok &= doctor::run_ok()?;
                }
                if run_system {
                    let sys_args = doctor::system::DoctorArgs {
                        reap_candidates: args.reap_candidates,
                        strict: args.strict,
                        quiet: args.quiet,
                    };
                    ok &= doctor::system::run(&sys_args);
                }
                Ok(exit_from_bool(ok))
            }
        },
        Command::Init {
            force,
            directory,
            template,
        } => {
            if let Some(directory) = directory {
                templates::init(&directory, template.as_deref())?;
            } else {
                if template.is_some() {
                    anyhow::bail!(
                        "a template needs a directory: `coffee init <directory> [template]`"
                    );
                }
                init::run(&std::env::current_dir()?, force)?;
            }
            Ok(ExitCode::SUCCESS)
        }
        Command::Add { template } => {
            templates::add(template.as_deref())?;
            Ok(ExitCode::SUCCESS)
        }
        #[cfg(feature = "maint")]
        Command::ReapZombies(args) => Ok(exit_from_bool(reap::run(&args))),
        #[cfg(feature = "maint")]
        Command::SystemCleanup(args) => Ok(exit_from_bool(clean::run(&args))),
        #[cfg(feature = "maint")]
        Command::CleanTmp(args) => Ok(exit_from_bool(clean::tmp::run(&args))),
        #[cfg(feature = "maint")]
        Command::CleanClutter(args) => Ok(exit_from_bool(clean::clutter::run(&args))),
        #[cfg(feature = "maint")]
        Command::Space(args) => Ok(exit_from_bool(space::run(&args))),
        #[cfg(feature = "maint")]
        Command::Up(args) => {
            #[cfg(feature = "net")]
            if let Some(what) = args.pins {
                let scope = update::parse_scope(&what)?;
                if args.check {
                    update::check(scope, &args.root)?;
                } else {
                    update::run(scope, None, &args.root)?;
                }
                return Ok(ExitCode::SUCCESS);
            }
            Ok(exit_from_bool(up::run(&args.local)))
        }
        #[cfg(feature = "maint")]
        Command::GenerateCompletion(args) => {
            let mut command = Cli::command();
            generate(
                args.shell,
                &mut command,
                args.bin_name,
                &mut std::io::stdout(),
            );
            Ok(ExitCode::SUCCESS)
        }
        #[cfg(not(feature = "net"))]
        Command::Missing(args) => anyhow::bail!(
            "`{}` is a maintainer command, left out of this build; run `nix run github:kiyors/coffee#coffee-full -- {}`",
            args[0],
            args.join(" ")
        ),
        #[cfg(feature = "net")]
        Command::Update {
            what,
            version,
            check,
            root,
        } => {
            let scope = update::parse_scope(&what)?;
            if check {
                if version.is_some() {
                    bail!("--check verifies the pinned versions, so --version cannot be used with it");
                }
                update::check(scope, &root)?;
            } else {
                update::run(scope, version, &root)?;
            }
            Ok(ExitCode::SUCCESS)
        }
        #[cfg(feature = "net")]
        Command::Pin(Pin::Rust { channel }) => {
            pin::run(&channel)?;
            Ok(ExitCode::SUCCESS)
        }
        #[cfg(feature = "net")]
        Command::Pin(Pin::Node { version }) => {
            pin::node(&version)?;
            Ok(ExitCode::SUCCESS)
        }
        #[cfg(feature = "net")]
        Command::Pin(Pin::Elm { version }) => {
            pin::elm(&version)?;
            Ok(ExitCode::SUCCESS)
        }
        #[cfg(feature = "net")]
        Command::Pin(Pin::Go { version }) => {
            pin::go(&version)?;
            Ok(ExitCode::SUCCESS)
        }
        #[cfg(feature = "net")]
        Command::Pin(Pin::Python { version }) => {
            pin::python(&version)?;
            Ok(ExitCode::SUCCESS)
        }
        // These three are accepted by clap only to reach the shared helper:
        // the user gets the reason and the policy doc, not "unknown command".
        #[cfg(feature = "net")]
        Command::Pin(Pin::Swift { .. }) => pin::unsupported("swift").map(|()| ExitCode::SUCCESS),
        #[cfg(feature = "net")]
        Command::Pin(Pin::Elixir { .. }) => pin::unsupported("elixir").map(|()| ExitCode::SUCCESS),
        #[cfg(feature = "net")]
        Command::Pin(Pin::Hashi { .. }) => pin::unsupported("hashi").map(|()| ExitCode::SUCCESS),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::anyhow;

    #[test]
    fn errors_get_one_prefix_and_keep_their_chain() {
        assert_eq!(
            format_error(&anyhow!("no python3 is on PATH")),
            "coffee: no python3 is on PATH"
        );
        assert_eq!(
            format_error(&anyhow!("no such file").context("failed to read flake.nix")),
            "coffee: failed to read flake.nix: no such file"
        );
    }

    #[test]
    fn an_existing_prefix_is_not_doubled() {
        assert_eq!(
            format_error(&anyhow!("coffee: refresh data/node/release-keys.asc")),
            "coffee: refresh data/node/release-keys.asc"
        );
    }

    #[test]
    fn the_command_definition_is_internally_consistent() {
        use clap::CommandFactory;
        Cli::command().debug_assert();
    }

    #[cfg(feature = "maint")]
    #[test]
    fn maintenance_subcommands_parse_with_aliases() {
        for argv in [
            vec!["coffee", "reap-zombies"],
            vec!["coffee", "system-cleanup"],
            vec!["coffee", "clean"],
            vec!["coffee", "clean-tmp"],
            vec!["coffee", "clean-clutter"],
            vec!["coffee", "clean-files"],
            vec!["coffee", "space", "/tmp", "--top", "5"],
            vec!["coffee", "up", "zuse", "-y", "--dry-run"],
            #[cfg(feature = "net")]
            vec!["coffee", "up", "--pins"],
            #[cfg(feature = "net")]
            vec!["coffee", "up", "--pins", "node", "--check"],
            vec!["coffee", "generate-completion", "zsh"],
            vec!["coffee", "doctor", "--toolchains"],
            vec!["coffee", "doctor", "toolchains"],
            vec!["coffee", "doctor", "--system", "--strict"],
            vec!["coffee", "doctor", "system", "--strict"],
            vec!["coffee", "doctor", "system", "--reap-candidates"],
            vec!["coffee", "doctor", "--reap-candidates"],
        ] {
            assert!(
                Cli::try_parse_from(&argv).is_ok(),
                "failed to parse {argv:?}"
            );
        }
    }
}
