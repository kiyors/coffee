//! CLI runtime for `coffee uninstall`.

#[cfg(not(feature = "live"))]
use super::args::prompt_app_selection_styled;
use super::args::{display_app_name, is_removable_app, UninstallArgs};
use super::cask::SystemCaskRunner;
use super::engine::{build_uninstall_plan, has_failure, UninstallExecuteInput, UninstallPlanInput};
use super::inventory::{AppInventoryProvider, InstalledApp, SystemAppInventory};
use super::launchd::SYSTEM_LAUNCHD_DIRS;
use super::matching::{match_app_query, MatchOutcome};
use clean::accounting;
use clean::config;
use clean::engine::{self, CleanExitCode, ConfirmDecision, SignalGuard};
use clean::notify;
use clean::plan::{CommandKind, Scope};
use clean::report::{self, RunStatusKind};
use clean::safety::deny::Denylist;
use clean::safety::path::current_uid;
use clean::safety::process::LiveProcessProbe;
use clean::safety::trash::resolve_user_trash_dir;
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::AtomicBool;
use std::time::SystemTime;

/// Execute `coffee uninstall` and return the process exit code.
pub fn run_uninstall(args: &UninstallArgs) -> ExitCode {
    ExitCode::from(run_uninstall_inner(args).as_u8())
}

#[cfg(feature = "live")]
mod icon;
mod output;
#[cfg(feature = "live")]
mod selector;

use output::{emit_status, render_app_list, resolve_queries};

fn run_uninstall_inner(args: &UninstallArgs) -> CleanExitCode {
    let is_tty = engine::is_interactive_tty();
    if let Err(msg) = args.validate(is_tty) {
        emit_status(&msg, args.json, RunStatusKind::Error);
        return CleanExitCode::UsageOrConfig;
    }

    if !cfg!(target_os = "macos") {
        emit_status(
            "coffee: uninstall requires macOS app bundles; use your platform package manager",
            args.json,
            RunStatusKind::Refused,
        );
        return CleanExitCode::Refused;
    }
    let home = match std::env::var_os("HOME").filter(|h| !h.is_empty()) {
        Some(h) => PathBuf::from(h),
        None => {
            emit_status(
                "coffee: HOME is not set; set HOME before running `coffee uninstall`",
                args.json,
                RunStatusKind::Error,
            );
            return CleanExitCode::UsageOrConfig;
        }
    };

    // `--list` is strictly read-only and short-circuits before root/TTY/config/mutation checks.
    if args.list {
        let provider = SystemAppInventory::default_for_home(&home);
        let inv = provider.scan();
        let use_color = ui::color_enabled(ui::ColorStream::Stdout, args.no_color);
        render_app_list(
            &inv.apps,
            inv.incomplete,
            &inv.errors,
            args.json,
            args.quiet,
            use_color,
        );
        return if inv.incomplete {
            CleanExitCode::Partial
        } else {
            CleanExitCode::Complete
        };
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
    if let Err(msg) = engine::check_confirmation_allowed(args.dry_run, args.yes, is_tty) {
        emit_status(&msg, args.json, RunStatusKind::Refused);
        return CleanExitCode::Refused;
    }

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

    let inv_provider = SystemAppInventory::default_for_home(&home).with_measure_sizes(false);
    let initial_inventory = inv_provider.scan();

    let prompt_color = report::resolve_color_stderr(args.no_color, config_snap.config.ui.color);
    let _sig_guard = engine::SignalGuard::install();
    let progress_for_run = || {
        engine::ProgressSink::maybe_enable(
            args.no_progress || config_snap.config.ui.progress == config::DisplayMode::Never,
            args.quiet,
            args.json,
            args.no_color || config_snap.config.ui.color == config::DisplayMode::Never,
            "coffee uninstall",
        )
    };
    let mut selected_apps = if args.apps.is_empty() {
        let mut removable: Vec<InstalledApp> = initial_inventory
            .apps
            .iter()
            .filter(|app| is_removable_app(app))
            .cloned()
            .collect();
        if removable.is_empty() {
            emit_status(
                "No removable applications found.",
                args.json,
                RunStatusKind::Complete,
            );
            return CleanExitCode::Complete;
        }
        let mut measure_progress = progress_for_run();
        let total = removable.len() as u64;
        measure_progress.task_started(1, "Measuring installed apps", 0, total);
        for (idx, app) in removable.iter_mut().enumerate() {
            if SignalGuard::received().is_some() {
                measure_progress.finish();
                emit_status(
                    "coffee: cancelled by user; nothing was removed",
                    args.json,
                    RunStatusKind::Cancelled,
                );
                return CleanExitCode::Cancelled;
            }
            app.estimate = super::inventory::measure_dir_fda_safe(&app.path);
            measure_progress.task_progress(1, idx as u64 + 1, total);
        }
        measure_progress.task_done(1, false);
        measure_progress.finish();

        #[cfg(feature = "live")]
        let chosen = match selector::choose(removable, SystemTime::now(), prompt_color) {
            Ok(apps) => apps,
            Err(err) => {
                emit_status(
                    &format!("coffee: interactive selector failed: {err}"),
                    args.json,
                    RunStatusKind::Error,
                );
                return CleanExitCode::UsageOrConfig;
            }
        };
        #[cfg(not(feature = "live"))]
        let chosen = {
            let stdin = io::stdin();
            let mut reader = stdin.lock();
            let mut stderr = io::stderr();
            prompt_app_selection_styled(&removable, prompt_color, &mut reader, &mut stderr)
                .map(|idx| vec![removable[idx].clone()])
        };
        match chosen {
            Some(apps) => apps,
            None => {
                emit_status(
                    "coffee: cancelled by user; nothing was removed",
                    args.json,
                    RunStatusKind::Cancelled,
                );
                return CleanExitCode::Cancelled;
            }
        }
    } else {
        match resolve_queries(&args.apps, &initial_inventory.apps) {
            Ok(apps) => apps,
            Err(msg) => {
                emit_status(&msg, args.json, RunStatusKind::Error);
                return CleanExitCode::UsageOrConfig;
            }
        }
    };

    for app in &mut selected_apps {
        if app.estimate.unknown {
            app.estimate = super::inventory::measure_dir_fda_safe(&app.path);
        }
    }
    let denylist = Denylist::for_home(&home);
    let cask_runner = SystemCaskRunner::discover(&home);
    let trash_dir = resolve_user_trash_dir(&home);
    let mut probe = LiveProcessProbe::default();
    let sys_launchd: Vec<(&Path, &'static str)> = SYSTEM_LAUNCHD_DIRS
        .iter()
        .map(|&(p, k)| (Path::new(p), k))
        .collect();
    let now = SystemTime::now();

    let plan_input = UninstallPlanInput {
        home: &home,
        selected_apps: &selected_apps,
        initial_inventory: &initial_inventory,
        data_mode: args.data_mode(),
        dry_run: args.dry_run,
        permanent: args.permanent,
        expected_uid: euid,
        config: &config_snap,
        denylist: &denylist,
        cask_runner: &cask_runner,
        user_launch_agents_dir: None,
        system_launchd_dirs: &sys_launchd,
        now,
    };

    let mut progress = progress_for_run();
    progress.task_started(1, "Discovering app data", 0, 0);
    let discovery = if is_tty && !args.yes && !args.dry_run && !args.json && !args.keep_data {
        super::engine::build_with_selection(&plan_input, &mut probe, &mut |row| {
            progress.finish();
            super::args::prompt_holdback_styled(
                &row.path,
                prompt_color,
                &mut io::stdin().lock(),
                &mut io::stderr(),
            )
        })
    } else {
        build_uninstall_plan(&plan_input, &mut probe)
    };
    progress.finish();
    if let Some(code) = engine::SignalGuard::received() {
        emit_status(
            "coffee: discovery interrupted",
            args.json,
            RunStatusKind::Cancelled,
        );
        return code;
    }
    let built = match discovery {
        Ok(b) => b,
        Err(err) => {
            emit_status(&err.message, args.json, RunStatusKind::Error);
            return CleanExitCode::UsageOrConfig;
        }
    };

    let mode = report::ReportMode::from_flags(args.json, args.quiet, args.verbose);
    let use_color = report::resolve_color_stdout(args.no_color, config_snap.config.ui.color);
    if args.dry_run {
        let empty = BTreeMap::new();
        let acc = accounting::summarize_run(&built.plan.actions, &empty, &[], &[]);
        let (status, exit_code) = if built.discovery_incomplete {
            (RunStatusKind::Partial, CleanExitCode::Partial)
        } else {
            (RunStatusKind::Complete, CleanExitCode::Complete)
        };
        mode.emit_with_color(&built.plan, &empty, &acc, status, use_color);
        return exit_code;
    }

    if !args.yes && is_tty && !built.plan.actions.is_empty() {
        let stdin = io::stdin();
        let mut reader = stdin.lock();
        let mut stderr = io::stderr();
        // Irreversible `--permanent` requires typing `yes`; Trash defaults to No (`[y/N]`).
        if engine::confirm_plan_with_color(
            &built.plan,
            args.permanent,
            prompt_color,
            &mut reader,
            &mut stderr,
        ) != ConfirmDecision::Confirmed
        {
            if let Some(code) = SignalGuard::received() {
                emit_status(
                    "coffee: interrupted during confirmation; nothing was removed",
                    args.json,
                    RunStatusKind::Cancelled,
                );
                return code;
            }
            emit_status(
                "coffee: cancelled by user; nothing was removed",
                args.json,
                RunStatusKind::Cancelled,
            );
            return CleanExitCode::Cancelled;
        }
    }

    let mut progress = progress_for_run();

    if let Err(err) = config_snap.verify_unchanged(&home) {
        emit_status(&err.message, args.json, RunStatusKind::Refused);
        return CleanExitCode::Refused;
    }
    let before = accounting::sample_plan_volumes(&built.plan);
    let cancel = AtomicBool::new(false);

    let exec_input = UninstallExecuteInput {
        home: &home,
        expected_uid: euid,
        config: &config_snap,
        denylist: &denylist,
        inventory_provider: &inv_provider,
        cask_runner: &cask_runner,
        trash_dir: &trash_dir,
        now,
    };

    let outcomes = match super::engine::execute_with_progress(
        &mut progress,
        &built,
        &exec_input,
        &mut probe,
        Some(&cancel),
    ) {
        Ok(o) => o,
        Err(err) => {
            progress.finish();
            emit_status(&err.message, args.json, RunStatusKind::Error);
            return CleanExitCode::UsageOrConfig;
        }
    };
    progress.finish();

    let after = accounting::sample_plan_volumes(&built.plan);
    let acc = accounting::summarize_run(&built.plan.actions, &outcomes, &before, &after);
    let interrupted = SignalGuard::received();
    let failed = has_failure(&outcomes);
    let status = if interrupted.is_some() || failed || built.discovery_incomplete {
        RunStatusKind::Partial
    } else {
        RunStatusKind::Complete
    };

    mode.emit_with_color(&built.plan, &outcomes, &acc, status, use_color);

    if let Some(code) = interrupted {
        return code;
    }
    if failed || built.discovery_incomplete {
        return CleanExitCode::Partial;
    }
    notify::maybe_send(false, false, args.json, "Uninstall complete");
    CleanExitCode::Complete
}
