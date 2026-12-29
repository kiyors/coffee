//! CLI runtime for `coffee purge` and `coffee purge roots`.

use super::args::{run_roots_command, PurgeArgs, PurgeCommand, PurgeRootsCommand};
use super::execute::{build_purge_plan, has_partial_or_failed, DeleteError, DeleteSink};
use super::git::SystemGitRunner;
use super::guards::{ProcessProbe, ProcessVerdict};
use super::launchd::LaunchAgentSnapshot;
use super::registry::format_targets_table_styled;
use super::walk::{
    discover_purge_candidates_with_progress, resolve_effective_roots, DiscoveryContext,
    DEFAULT_AUDIT_TIMEOUT, DEFAULT_PURGE_ACTION_TIMEOUT,
};
use clean::accounting::{self, summarize_run};
use clean::config;
use clean::engine::{self, CleanExitCode, ConfirmDecision, SignalGuard};
use clean::notify;
use clean::plan::{Action, CommandKind, FileIdentity, PolicySnapshot, Scope};
use clean::report::{self, RunStatusKind};
use clean::safety::deny::{DenyContext, Denylist};
use clean::safety::git::DEFAULT_GIT_TIMEOUT;
use clean::safety::path::{
    current_uid, fstat_fd, open_root_no_follow, path_case_sensitive, DeleteOptions,
};
use clean::safety::process::{LiveProcessProbe, ProcessProbe as SnapshotProbe, ProcessSnapshot};
use clean::safety::whitelist::Whitelist;
use std::collections::BTreeMap;
use std::io;
use std::os::fd::AsFd;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime};

/// Execute `coffee purge` (including `coffee purge roots ...`) and return the exit code.
pub fn run_purge(args: &PurgeArgs) -> ExitCode {
    ExitCode::from(run_purge_inner(args).as_u8())
}

fn run_purge_inner(args: &PurgeArgs) -> CleanExitCode {
    if let Some(PurgeCommand::Roots(ref roots_args)) = args.command {
        return run_roots(roots_args.action.clone(), args);
    }

    if args.list_targets {
        let use_color = ui::color_enabled(ui::ColorStream::Stdout, args.no_color);
        match format_targets_table_styled(args.json, use_color) {
            Ok(text) => {
                print!("{text}");
                return CleanExitCode::Complete;
            }
            Err(msg) => {
                eprintln!("{msg}");
                return CleanExitCode::UsageOrConfig;
            }
        }
    }

    if let Err(msg) = engine::check_supported_platform() {
        emit_status(&msg, args.json, RunStatusKind::Refused);
        return CleanExitCode::Refused;
    }
    let euid = current_uid();
    if let Err(msg) = engine::check_not_root_for_user_scopes(euid) {
        emit_status(&msg, args.json, RunStatusKind::Refused);
        return CleanExitCode::Refused;
    }
    let is_tty = engine::is_interactive_tty();
    if let Err(msg) = engine::check_confirmation_allowed(args.dry_run, args.yes, is_tty) {
        emit_status(&msg, args.json, RunStatusKind::Refused);
        return CleanExitCode::Refused;
    }

    let home = match std::env::var_os("HOME").filter(|h| !h.is_empty()) {
        Some(h) => PathBuf::from(h),
        None => {
            emit_status(
                "coffee: HOME is not set; set HOME before running `coffee purge`",
                args.json,
                RunStatusKind::Error,
            );
            return CleanExitCode::UsageOrConfig;
        }
    };

    let cfg_path = match config::default_config_path() {
        Ok(p) => p,
        Err(err) => {
            emit_status(&err.message, args.json, RunStatusKind::Error);
            return CleanExitCode::UsageOrConfig;
        }
    };
    let config_snap = match config::load_optional(&cfg_path, &home) {
        Ok(s) => s,
        Err(err) => {
            emit_status(&err.message, args.json, RunStatusKind::Error);
            return CleanExitCode::UsageOrConfig;
        }
    };

    let validated = match args.validate_with_config(&config_snap.config.purge) {
        Ok(v) => v,
        Err(msg) => {
            emit_status(&msg, args.json, RunStatusKind::Error);
            return CleanExitCode::UsageOrConfig;
        }
    };

    let resolved =
        match resolve_effective_roots(&args.roots, &config_snap.config, &home, args.allow_cloud) {
            Ok(r) => r,
            Err(msg) => {
                emit_status(&msg, args.json, RunStatusKind::Error);
                return CleanExitCode::UsageOrConfig;
            }
        };

    let mut root_identities: BTreeMap<PathBuf, FileIdentity> = BTreeMap::new();
    for root in &resolved.roots {
        if let Ok(fd) = open_root_no_follow(&root.physical) {
            if let Ok(st) = fstat_fd(fd.as_fd(), &root.physical) {
                root_identities.insert(root.physical.clone(), st.identity);
            }
        }
    }

    let denylist = Denylist::for_home(&home);
    let launchd = LaunchAgentSnapshot::capture_default(&home);
    let git = SystemGitRunner::default();
    let live_probe = LivePurgeProbe::default();
    let now = SystemTime::now();

    let ctx = DiscoveryContext {
        home: &home,
        whitelist: &config_snap.whitelist,
        config_fingerprint: &config_snap.fingerprint,
        min_age: validated.min_age,
        max_depth: validated.max_depth,
        include_empty: args.include_empty,
        allow_cloud: args.allow_cloud,
        enabled_targets: &validated.targets,
        now,
        action_timeout: DEFAULT_PURGE_ACTION_TIMEOUT,
        audit_timeout: DEFAULT_AUDIT_TIMEOUT,
        git_timeout: DEFAULT_GIT_TIMEOUT,
        process_probe: &live_probe,
        git_runner: &git,
        launchd: &launchd,
        cancel: None,
    };
    let progress_for_run = || {
        engine::ProgressSink::maybe_enable(
            args.no_progress || config_snap.config.ui.progress == config::DisplayMode::Never,
            args.quiet,
            args.json,
            args.no_color || config_snap.config.ui.color == config::DisplayMode::Never,
            "coffee purge",
        )
    };

    let _sig_guard = engine::SignalGuard::install();
    let mut progress = progress_for_run();
    let discovered = discover_purge_candidates_with_progress(&resolved.roots, &ctx, &mut progress);
    progress.finish();
    if let Some(code) = engine::SignalGuard::received() {
        emit_status(
            "coffee: discovery interrupted",
            args.json,
            RunStatusKind::Cancelled,
        );
        return code;
    }

    let mut warnings = resolved.warnings;
    warnings.extend(discovered.warnings);

    let policy = PolicySnapshot {
        config_fingerprint: config_snap.fingerprint.clone(),
        config_version: config_snap.config.version,
        dry_run: args.dry_run,
        permanent: true,
        allow_cloud: args.allow_cloud,
        min_age_secs: Some(validated.min_age.as_secs()),
        max_depth: Some(validated.max_depth),
        keep_generations: None,
        keep_since_secs: None,
    };
    let plan = match build_purge_plan(
        policy,
        discovered.actions,
        discovered.exclusions,
        warnings,
        now,
    ) {
        Ok(p) => p,
        Err(err) => {
            emit_status(&err.message, args.json, RunStatusKind::Error);
            return CleanExitCode::UsageOrConfig;
        }
    };

    let mode = report::ReportMode::from_flags(args.json, args.quiet, args.verbose);
    if args.dry_run {
        let outcomes = BTreeMap::new();
        let accounting = summarize_run(&plan.actions, &outcomes, &[], &[]);
        let (status, exit_code) = if discovered.had_unreadable {
            (RunStatusKind::Partial, CleanExitCode::Partial)
        } else {
            (RunStatusKind::Complete, CleanExitCode::Complete)
        };
        let use_color = report::resolve_color_stdout(args.no_color, config_snap.config.ui.color);
        mode.emit_with_color(&plan, &outcomes, &accounting, status, use_color);
        return exit_code;
    }

    if !args.yes && is_tty && !plan.actions.is_empty() {
        let stdin = io::stdin();
        let mut reader = stdin.lock();
        let mut stderr = io::stderr();
        let prompt_color = report::resolve_color_stderr(args.no_color, config_snap.config.ui.color);
        if engine::confirm_plan_with_color(&plan, false, prompt_color, &mut reader, &mut stderr)
            != ConfirmDecision::Confirmed
        {
            if let Some(code) = SignalGuard::received() {
                emit_status(
                    "coffee: interrupted during confirmation; nothing was deleted",
                    args.json,
                    RunStatusKind::Cancelled,
                );
                return code;
            }
            let msg = "coffee: cancelled by user; nothing was deleted";
            emit_status(msg, args.json, RunStatusKind::Cancelled);
            return CleanExitCode::Cancelled;
        }
    }

    let mut progress = progress_for_run();

    if let Err(err) = config_snap.verify_unchanged(&home) {
        emit_status(&err.message, args.json, RunStatusKind::Refused);
        return CleanExitCode::Refused;
    }
    let before = accounting::sample_plan_volumes(&plan);
    let sink = PurgeDeleteSink {
        expected_roots: &root_identities,
        whitelist: &config_snap.whitelist,
        denylist: &denylist,
        allow_cloud: args.allow_cloud,
    };

    let revalidate = |action: &Action| -> Result<(), String> {
        config_snap.verify_unchanged(&home).map_err(|e| e.message)?;
        launchd.verify_unchanged()?;
        let expected = root_identities
            .get(&action.target.root)
            .ok_or("scan root was unavailable during planning")?;
        let fd = open_root_no_follow(&action.target.root).map_err(|e| e.message)?;
        let st = fstat_fd(fd.as_fd(), &action.target.root).map_err(|e| e.message)?;
        if !expected.matches_node(&st.identity) {
            return Err("scan root changed since planning".into());
        }
        let root = resolved
            .roots
            .iter()
            .find(|r| r.physical == action.target.root)
            .ok_or("unrecognized scan root")?;
        live_probe.snapshot(true)?;
        super::walk::revalidate_candidate(action, root, &ctx)?;
        let full = action.target.full_path();
        let case_sensitive = path_case_sensitive(&action.target.root);
        if let Some(hit) = config_snap.whitelist.check(&full, case_sensitive) {
            return Err(hit.to_string());
        }
        if let Some(hit) = denylist.check(
            &full,
            DenyContext {
                allow_cloud: args.allow_cloud,
                ..DenyContext::default()
            },
        ) {
            return Err(hit.to_string());
        }
        Ok(())
    };

    let outcomes = match super::execute::execute_with_progress(
        &mut progress,
        &plan,
        &sink,
        Some(&revalidate),
        None,
    ) {
        Ok(o) => o,
        Err(err) => {
            progress.finish();
            emit_status(&err.message, args.json, RunStatusKind::Error);
            return CleanExitCode::UsageOrConfig;
        }
    };
    progress.finish();

    let after = accounting::sample_plan_volumes(&plan);
    let accounting = accounting::summarize_run(&plan.actions, &outcomes, &before, &after);
    let interrupted = SignalGuard::received();
    let failed = has_partial_or_failed(&outcomes);
    let status = if interrupted.is_some() || failed || discovered.had_unreadable {
        RunStatusKind::Partial
    } else {
        RunStatusKind::Complete
    };
    let use_color = report::resolve_color_stdout(args.no_color, config_snap.config.ui.color);
    mode.emit_with_color(&plan, &outcomes, &accounting, status, use_color);

    if let Some(code) = interrupted {
        return code;
    }
    if failed || discovered.had_unreadable {
        return CleanExitCode::Partial;
    }
    notify::maybe_send(false, false, args.json, "Purge complete");
    CleanExitCode::Complete
}

fn run_roots(action: PurgeRootsCommand, args: &PurgeArgs) -> CleanExitCode {
    let home = match std::env::var_os("HOME").filter(|h| !h.is_empty()) {
        Some(h) => PathBuf::from(h),
        None => {
            emit_status(
                "coffee: HOME is not set; set HOME before running `coffee purge roots`",
                args.json,
                RunStatusKind::Error,
            );
            return CleanExitCode::UsageOrConfig;
        }
    };
    let cfg_path = match config::default_config_path() {
        Ok(p) => p,
        Err(err) => {
            emit_status(&err.message, args.json, RunStatusKind::Error);
            return CleanExitCode::UsageOrConfig;
        }
    };
    match run_roots_command(&action, &cfg_path, &home) {
        Ok(text) => {
            if !args.quiet {
                print!("{text}");
            }
            CleanExitCode::Complete
        }
        Err(msg) => {
            emit_status(&msg, args.json, RunStatusKind::Error);
            CleanExitCode::UsageOrConfig
        }
    }
}

fn emit_status(msg: &str, as_json: bool, status: RunStatusKind) {
    report::emit_status(CommandKind::Purge, &[Scope::Purge], msg, as_json, status);
}

mod probe;

pub use probe::LivePurgeProbe;
use probe::PurgeDeleteSink;
