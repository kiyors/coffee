//! Planning and execution of the Nix garbage-collection and deep cleanup policy.

pub mod clutter;
pub mod deep;
pub mod tmp;

use clap::Args;
use common::cmd::Launch;
use common::log::Mode as Launcher;
use common::notify;
use ui::{self, Colorize, Printer};

/// Arguments for `coffee system-cleanup` (`clean`).
#[derive(Debug, Args)]
pub struct CleanupArgs {
    /// Number of Nix generations to retain
    #[arg(long, default_value_t = 5)]
    pub keep_generations: u32,

    /// Also retain Nix generations newer than this duration (for example, 14d)
    #[arg(long, default_value = "14d")]
    pub keep_since: String,

    /// Reclaimable caches AND project build artifacts: mo clean, mo purge,
    /// Gradle/Xcode caches, Homebrew, macOS caches and stale /tmp entries
    #[arg(long, default_value_t = false)]
    pub deep: bool,

    /// Also purge project build artifacts (`node_modules/`, `target/`, `build/`, `dist/`)
    #[arg(long, default_value_t = false)]
    pub purge_projects: bool,

    /// Delete old Nix generations with `sudo nix-collect-garbage -d` (this discards rollback history)
    #[arg(short = 'd', long, default_value_t = false)]
    pub collect_garbage: bool,

    /// Also clean stale temporary build and scratch files in /tmp
    #[arg(long, default_value_t = false)]
    pub clean_tmp: bool,

    /// Also remove stale project and direnv GC roots
    #[arg(long, default_value_t = false)]
    pub clean_gcroots: bool,

    /// Also clean loose project build clutter (`*.tsbuildinfo`, `*.pyc`, `.DS_Store`, stale logs, result symlinks)
    #[arg(long, default_value_t = false, visible_alias = "clean-files")]
    pub clean_clutter: bool,

    /// Deduplicate the Nix store after garbage collection (runs sudo nix-store --optimise)
    #[arg(long, default_value_t = false)]
    pub optimise: bool,

    /// Preview cleanup without changing anything
    #[arg(long, default_value_t = false)]
    pub dry_run: bool,

    /// Suppress routine progress output
    #[arg(short, long, default_value_t = false)]
    pub quiet: bool,

    /// Full clean: only the current generation of each profile survives, and
    /// every phase runs (caches, project artifacts, garbage collection, store
    /// optimisation, /tmp). Destructive.
    #[arg(long, default_value_t = false)]
    pub all: bool,

    /// Do not print the closing summary table of space reclaimed
    #[arg(long, default_value_t = false)]
    pub no_stats: bool,

    /// Only remove /tmp entries older than this many seconds (0 disables the guard)
    #[arg(long, default_value_t = tmp::DEFAULT_MIN_AGE)]
    pub tmp_min_age: u64,

    /// Do not send a macOS notification after cleanup
    #[arg(long, default_value_t = false)]
    pub no_notify: bool,
}

impl CleanupArgs {
    pub fn validate(&self) -> Result<(), String> {
        if !self.all && self.keep_generations == 0 {
            return Err("--keep-generations must be at least 1 (or use --all)".into());
        }
        if !self.all && self.keep_since.trim().is_empty() {
            return Err("--keep-since cannot be empty".into());
        }
        Ok(())
    }

    pub fn deep(&self) -> bool {
        self.all || self.deep
    }

    pub fn purge(&self) -> bool {
        self.all || self.deep || self.purge_projects
    }

    pub fn gc(&self) -> bool {
        self.all || self.collect_garbage
    }

    pub fn optimise(&self) -> bool {
        self.all || self.optimise
    }

    pub fn clean_tmp(&self) -> bool {
        self.all || self.clean_tmp
    }

    pub fn clean_gcroots(&self) -> bool {
        self.all || self.clean_gcroots
    }

    pub fn clean_clutter(&self) -> bool {
        self.all || self.deep || self.clean_clutter
    }

    pub fn effective_keep_generations(&self) -> u32 {
        // Never 0: `nh clean --keep 0` deletes every generation including the active one.
        if self.all {
            1
        } else {
            self.keep_generations
        }
    }

    pub fn effective_keep_since(&self) -> &str {
        if self.all {
            "0h"
        } else {
            self.keep_since.trim()
        }
    }
}

/// A child process that cleanup intends to run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedCommand {
    pub program: String,
    pub args: Vec<String>,
}

impl PlannedCommand {
    fn new(program: &str, args: &[impl AsRef<str>]) -> Self {
        Self {
            program: program.to_string(),
            args: args.iter().map(|arg| arg.as_ref().to_string()).collect(),
        }
    }
}

/// Build the full command plan for this invocation without running anything.
pub fn plan(args: &CleanupArgs) -> Vec<PlannedCommand> {
    let mut nh_args = vec![
        "clean".to_string(),
        "all".to_string(),
        "--keep".to_string(),
        args.effective_keep_generations().to_string(),
        "--keep-since".to_string(),
        args.effective_keep_since().to_string(),
    ];

    if args.optimise() {
        nh_args.push("--optimise".into());
    }
    if !args.clean_gcroots() {
        nh_args.push("--no-gcroots".into());
        nh_args.push("--no-direnv".into());
    }
    if args.dry_run {
        nh_args.push("--dry".into());
    }

    let mut commands = vec![PlannedCommand::new("nh", &nh_args)];

    if args.deep() {
        let mut mo_args: Vec<&str> = if args.dry_run {
            vec!["clean", "--dry-run"]
        } else {
            vec!["clean"]
        };
        if args.quiet {
            mo_args.push("--quiet");
        }
        commands.push(PlannedCommand::new("mo", &mo_args));
    }

    if args.purge() {
        let purge_args: &[&str] = if args.dry_run {
            &["purge", "--dry-run"]
        } else {
            &["purge", "--yes"]
        };
        commands.push(PlannedCommand::new("mo", purge_args));
    }

    if args.gc() {
        let gc_args: &[&str] = if args.dry_run {
            &["nix-collect-garbage", "-d", "--dry-run"]
        } else {
            &["nix-collect-garbage", "-d"]
        };
        commands.push(PlannedCommand::new("sudo", gc_args));
    }

    if args.optimise() && !args.dry_run {
        commands.push(PlannedCommand::new("sudo", &["nix-store", "--optimise"]));
    }

    commands
}

#[derive(Debug, Default)]
struct CleanupStats {
    tmp_items: usize,
    tmp_bytes: u64,
    clutter_items: usize,
    clutter_bytes: u64,
    dev_cache_bytes: u64,
    free_before: u64,
    free_after: u64,
}

impl CleanupStats {
    fn freed(&self) -> u64 {
        self.free_after.saturating_sub(self.free_before)
    }
}

fn print_stats(args: &CleanupArgs, stats: &CleanupStats, out: &Printer) {
    if out.is_quiet() || args.no_stats {
        return;
    }

    out.rule();
    out.heading(if args.dry_run {
        "📊 What a real run would free"
    } else {
        "📊 What was freed"
    });

    let action = if args.dry_run { "would free" } else { "freed" };
    let mut rows: Vec<Vec<String>> = Vec::new();

    if stats.tmp_items > 0 {
        rows.push(vec![
            format!("/tmp clutter ({} item(s))", stats.tmp_items),
            ui::human_bytes(stats.tmp_bytes),
        ]);
    }

    if stats.clutter_items > 0 {
        rows.push(vec![
            format!("Project clutter ({} item(s))", stats.clutter_items),
            ui::human_bytes(stats.clutter_bytes),
        ]);
    }

    if stats.dev_cache_bytes > 0 {
        rows.push(vec![
            "Gradle / Xcode caches".to_string(),
            ui::human_bytes(stats.dev_cache_bytes),
        ]);
    }

    if !args.dry_run {
        rows.push(vec![
            format!("Disk free space {action} in total"),
            ui::human_bytes(stats.freed()),
        ]);
    }

    if !rows.is_empty() {
        ui::table(
            &["Category", "Size"],
            &rows,
            &[ui::Align::Left, ui::Align::Right],
        );
    }

    if args.dry_run {
        out.line("  Preview only — nothing was deleted.".magenta());
    } else if stats.freed() > 0 {
        out.success(format!(
            "✨ Reclaimed {} of disk space",
            ui::human_bytes(stats.freed())
        ));
    } else {
        out.note("  No measurable change (already clean, or another process reclaimed it).");
    }

    if !args.dry_run {
        out.note("  Run `coffee space` to see what is still using space.");
    }
}

/// Run `coffee system-cleanup`.
pub fn run(args: &CleanupArgs) -> bool {
    let out = Printer::quiet(args.quiet);

    if let Err(error) = args.validate() {
        out.fatal(error);
        return false;
    }

    out.heading(if args.dry_run {
        "🧹 Previewing system cleanup..."
    } else {
        "🧹 Running system cleanup..."
    });
    out.rule();

    if (args.deep || args.purge_projects) && !args.dry_run {
        out.warn(
            "`mo purge --yes` runs unattended, which skips the interactive review \
             that normally protects artifacts used in the last 7 days; preview with \
             `co clean --deep --dry-run`",
        );
    }
    if args.gc() && !args.dry_run {
        out.warn(
            "`nix-collect-garbage -d` deletes every old Nix generation system-wide; \
             rolling back to a previous system or profile will no longer be possible",
        );
    }

    let commands = plan(args);
    let mut succeeded = true;

    let mut stats = CleanupStats {
        free_before: space::total_free(),
        ..Default::default()
    };

    let mode = Launcher::from_quiet(args.quiet);

    for command in &commands {
        out.step(&command.program, &command.args);

        match mode.run(&command.program, &command.args) {
            Launch::Failed(error) => {
                succeeded = false;
                eprintln!(
                    "  {} Failed to execute {} {:?}: {}",
                    "💥".red().bold(),
                    command.program.bold(),
                    command.args,
                    error.to_string().red()
                );
            }
            Launch::Ran(status) if status.success() => out.ok(format!(
                "Successfully executed {} {:?}",
                command.program, command.args
            )),
            Launch::Ran(status) => {
                succeeded = false;
                eprintln!(
                    "  {} Command {} {:?} exited with status: {}",
                    "❌".red(),
                    command.program.bold(),
                    command.args,
                    status.to_string().red()
                );
            }
        }
    }

    if args.optimise() && args.dry_run {
        out.step("sudo", &["nix-store".into(), "--optimise".into()]);
        out.dry_run("Would execute sudo nix-store --optimise");
    }

    if args.deep() && succeeded {
        out.rule();
        out.heading(if args.dry_run {
            "🧹 Previewing deep developer caches cleanup..."
        } else {
            "🧹 Cleaning deep developer caches..."
        });
        out.warn(
            "`mo clean` also empties the Trash unless it is protected — \
             add it via `mo clean --whitelist`",
        );

        let has_dev_cache = deep::dev_caches()
            .iter()
            .any(|cache| std::fs::symlink_metadata(&cache.path).is_ok());
        if has_dev_cache {
            let system = reap::sample_processes();
            stats.dev_cache_bytes += deep::clean_dev_caches(args.dry_run, args.quiet, &system);
        }
        deep::nanobrew_cleanup(args.dry_run, args.quiet);
        deep::brew_cleanup(args.dry_run, args.quiet);
        deep::flush_macos_caches(args.dry_run, args.quiet);
    }

    if (args.deep() || args.clean_tmp()) && succeeded {
        out.rule();
        out.heading(if args.dry_run {
            "🧹 Previewing /tmp cleanup..."
        } else {
            "🧹 Cleaning /tmp junk..."
        });

        let tmp_stats = tmp::clean(args.dry_run, args.quiet, args.tmp_min_age);
        stats.tmp_items = tmp_stats.accounted();
        stats.tmp_bytes = tmp_stats.bytes;
        if tmp_stats.failed > 0 {
            succeeded = false;
        }
    }

    if (args.deep() || args.clean_clutter()) && succeeded {
        out.rule();
        let clutter_stats = clutter::clean_with_roots(args.dry_run, args.quiet, &[]);
        stats.clutter_items = clutter_stats.accounted();
        stats.clutter_bytes = clutter_stats.bytes;
        if clutter_stats.failed > 0 {
            succeeded = false;
        }
    }

    if args.all {
        out.warn(
            "`--all` removed every old Nix generation (only the current \
             generation of each profile survives) and every project build \
             artifact. There is no undo beyond what `co space` can re-scan.",
        );
    }

    stats.free_after = space::total_free();

    out.rule();

    if succeeded {
        out.success(if args.dry_run {
            "✨ System cleanup preview complete."
        } else {
            "✨ System cleanup complete."
        });
    } else {
        out.failure("System cleanup completed with errors.");
    }

    print_stats(args, &stats, &out);

    if succeeded && !args.dry_run && !args.no_notify {
        notify::send(
            "System Maintainer",
            if args.deep() {
                "Deep system cleanup complete 🧹"
            } else {
                "System cleanup complete 🧹"
            },
        );
    }

    succeeded
}

#[cfg(test)]
mod tests {
    use super::{plan, CleanupArgs, CleanupStats, PlannedCommand};

    fn args() -> CleanupArgs {
        CleanupArgs {
            keep_generations: 5,
            keep_since: "14d".into(),
            deep: false,
            purge_projects: false,
            collect_garbage: false,
            clean_tmp: false,
            clean_gcroots: false,
            clean_clutter: false,
            optimise: false,
            dry_run: false,
            quiet: false,
            no_stats: true,
            tmp_min_age: 86_400,
            all: false,
            no_notify: true,
        }
    }

    #[test]
    fn conservative_cleanup_is_the_default_shape() {
        let commands = plan(&args());
        assert_eq!(commands.len(), 1);
        assert_eq!(commands[0].program, "nh");
        assert_eq!(
            commands[0].args,
            [
                "clean",
                "all",
                "--keep",
                "5",
                "--keep-since",
                "14d",
                "--no-gcroots",
                "--no-direnv"
            ]
        );
    }

    #[test]
    fn quiet_is_forwarded_to_mo_but_not_to_nh() {
        let mut a = args();
        a.quiet = true;
        a.deep = true;

        let commands = plan(&a);
        assert!(!commands[0].args.contains(&"--quiet".to_string()));
        assert!(commands[1].args.contains(&"--quiet".to_string()));
    }

    #[test]
    fn gcroots_are_preserved_by_default_and_can_be_requested() {
        let default = plan(&args());
        assert!(default[0].args.contains(&"--no-gcroots".to_string()));
        assert!(default[0].args.contains(&"--no-direnv".to_string()));

        let mut a = args();
        a.clean_gcroots = true;
        let commands = plan(&a);
        assert!(!commands[0].args.contains(&"--no-gcroots".to_string()));
        assert!(!commands[0].args.contains(&"--no-direnv".to_string()));
    }

    #[test]
    fn keep_since_is_trimmed_before_being_forwarded() {
        let mut a = args();
        a.keep_since = "  14d ".into();
        let commands = plan(&a);
        let value = commands[0]
            .args
            .iter()
            .position(|a| a == "--keep-since")
            .expect("--keep-since present");
        assert_eq!(commands[0].args[value + 1], "14d");
    }

    #[test]
    fn deep_dry_run_never_runs_a_live_cache_cleanup() {
        let mut a = args();
        a.deep = true;
        a.purge_projects = true;
        a.collect_garbage = true;
        a.optimise = true;
        a.dry_run = true;

        let commands = plan(&a);
        assert!(commands[0].args.contains(&"--optimise".to_string()));
        assert!(commands[0].args.contains(&"--dry".to_string()));
        assert_eq!(
            commands[1],
            PlannedCommand::new("mo", &["clean", "--dry-run"])
        );
        assert_eq!(
            commands[2],
            PlannedCommand::new("mo", &["purge", "--dry-run"])
        );
        assert_eq!(
            commands[3],
            PlannedCommand::new("sudo", &["nix-collect-garbage", "-d", "--dry-run"])
        );
        assert!(!commands
            .iter()
            .any(|c| c.program == "sudo" && c.args.contains(&"--optimise".to_string())));
    }

    #[test]
    fn live_deep_cleanup_includes_mo_purge_yes_and_sudo_nix_commands() {
        let mut a = args();
        a.deep = true;
        a.purge_projects = true;
        a.collect_garbage = true;
        a.optimise = true;

        let commands = plan(&a);
        assert_eq!(commands[1], PlannedCommand::new("mo", &["clean"]));
        assert_eq!(commands[2], PlannedCommand::new("mo", &["purge", "--yes"]));
        assert_eq!(
            commands[3],
            PlannedCommand::new("sudo", &["nix-collect-garbage", "-d"])
        );
        assert_eq!(
            commands[4],
            PlannedCommand::new("sudo", &["nix-store", "--optimise"])
        );
    }

    #[test]
    fn deep_reclaims_caches_and_project_artifacts_but_never_collects_garbage() {
        let mut a = args();
        a.deep = true;

        let commands = plan(&a);
        assert_eq!(commands.len(), 3);
        assert_eq!(commands[1], PlannedCommand::new("mo", &["clean"]));
        assert_eq!(commands[2], PlannedCommand::new("mo", &["purge", "--yes"]));
        assert!(!commands
            .iter()
            .any(|c| c.args.iter().any(|a| a.contains("garbage"))));
    }

    #[test]
    fn garbage_collection_needs_its_own_flag() {
        let mut a = args();
        a.collect_garbage = true;

        let commands = plan(&a);
        assert_eq!(
            commands[1],
            PlannedCommand::new("sudo", &["nix-collect-garbage", "-d"])
        );
    }

    #[test]
    fn purge_projects_alone_does_not_run_mo_clean_or_garbage_collection() {
        let mut a = args();
        a.purge_projects = true;

        let commands = plan(&a);
        assert_eq!(commands.len(), 2);
        assert_eq!(commands[1], PlannedCommand::new("mo", &["purge", "--yes"]));
    }

    #[test]
    fn optimise_alone_schedules_store_deduplication() {
        let mut a = args();
        a.optimise = true;

        let commands = plan(&a);
        assert!(commands[0].args.contains(&"--optimise".to_string()));
        assert_eq!(
            commands[1],
            PlannedCommand::new("sudo", &["nix-store", "--optimise"])
        );
    }

    #[test]
    fn freed_never_reports_a_negative_change() {
        let stats = CleanupStats {
            tmp_bytes: 100,
            tmp_items: 2,
            free_before: 10_000,
            free_after: 9_000,
            ..Default::default()
        };
        assert_eq!(stats.freed(), 0);
    }

    #[test]
    fn freed_reports_the_measured_increase() {
        let stats = CleanupStats {
            free_before: 1_000,
            free_after: 4_500,
            ..Default::default()
        };
        assert_eq!(stats.freed(), 3_500);
    }

    #[test]
    fn invalid_arguments_are_rejected_before_anything_runs() {
        let mut zero_generations = args();
        zero_generations.keep_generations = 0;
        assert!(zero_generations.validate().is_err());

        let mut empty_since = args();
        empty_since.keep_since = "   ".into();
        assert!(empty_since.validate().is_err());

        assert!(args().validate().is_ok());
    }

    #[test]
    fn all_keeps_the_current_generation() {
        let mut a = args();
        a.all = true;

        let commands = plan(&a);
        let kept = commands[0]
            .args
            .windows(2)
            .find(|w| w[0] == "--keep")
            .map(|w| w[1].clone())
            .expect("--keep present in the nh plan");
        assert_eq!(kept, "1");
    }
}
