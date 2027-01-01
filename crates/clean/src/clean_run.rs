use super::*;

pub(super) fn run_validated(v: &ValidatedCleanPlan) -> CleanExitCode {
    // Refuse unsupported platforms and root execution of user scopes.
    if let Err(msg) = engine::check_supported_platform() {
        emit_status_error(&msg, v.json, &v.scopes, RunStatusKind::Refused);
        return CleanExitCode::Refused;
    }
    let euid = current_uid();
    if let Err(msg) = engine::check_not_root_for_user_scopes(euid) {
        emit_status_error(&msg, v.json, &v.scopes, RunStatusKind::Refused);
        return CleanExitCode::Refused;
    }

    // Refuse non-TTY mutation before discovery/mutation.
    let is_tty = engine::is_interactive_tty();
    if let Err(msg) = engine::check_confirmation_allowed(v.dry_run, v.yes, is_tty) {
        emit_status_error(&msg, v.json, &v.scopes, RunStatusKind::Refused);
        return CleanExitCode::Refused;
    }

    let home = match std::env::var_os("HOME").filter(|h| !h.is_empty()) {
        Some(h) => PathBuf::from(h),
        None => {
            emit_error(
                "coffee: HOME is not set; set HOME before running `coffee clean`",
                v.json,
                &v.scopes,
            );
            return CleanExitCode::UsageOrConfig;
        }
    };

    let cfg_path = match config::default_config_path() {
        Ok(p) => p,
        Err(err) => {
            emit_error(&err.message, v.json, &v.scopes);
            return CleanExitCode::UsageOrConfig;
        }
    };
    let config_snap = match config::load_optional(&cfg_path, &home) {
        Ok(s) => s,
        Err(err) => {
            emit_error(&err.message, v.json, &v.scopes);
            return CleanExitCode::UsageOrConfig;
        }
    };

    let denylist = Denylist::for_home(&home);
    let mut probe = LiveProcessProbe::default();

    // Wire Nix options, roots, and (when needed) the verified sudo helper client.
    let mut nix_helper_client: Option<Box<dyn privilege::NixHelperClient>> = None;
    let mut nix_owned: Option<(
        crate::scopes::nix::NixTarget,
        crate::scopes::nix::NixPolicy,
        crate::scopes::nix::NixRoots,
        Option<String>,
    )> = None;
    let mut user_fallback = false;
    if v.scopes.contains(&Scope::Nix) {
        let Some(nix_opts) = v.nix.as_ref() else {
            emit_error(
                "coffee: internal error: `nix` scope selected without Nix options; rerun `coffee clean nix ...`",
                v.json,
                &v.scopes,
            );
            return CleanExitCode::UsageOrConfig;
        };
        let mut target = match crate::scopes::nix::NixTarget::from_flags(
            nix_opts.profile.clone(),
            nix_opts.system,
            nix_opts.all_users,
        ) {
            Ok(t) => t,
            Err(msg) => {
                emit_error(&msg, v.json, &v.scopes);
                return CleanExitCode::UsageOrConfig;
            }
        };
        let policy = crate::scopes::nix::NixPolicy {
            keep: nix_opts.keep,
            keep_since_secs: nix_opts.keep_since.as_secs(),
            gc: !nix_opts.no_gc,
            gcroots: !nix_opts.no_gcroots,
            direnv: nix_opts.direnv,
            build_results: v.automatic_nix,
            keep_one: nix_opts.keep_one,
            cross_filesystems: nix_opts.cross_filesystems,
            optimise: nix_opts.optimise,
            max_gc_bytes: nix_opts.max.clone(),
        };
        if let Err(msg) = policy.validate() {
            emit_error(&msg, v.json, &v.scopes);
            return CleanExitCode::UsageOrConfig;
        }
        let xdg_state = std::env::var_os("XDG_STATE_HOME").map(PathBuf::from);
        let user = std::env::var("USER").ok();
        let roots =
            crate::scopes::nix::NixRoots::for_user(&home, xdg_state.as_deref(), user.as_deref());
        if target.needs_helper() && v.dry_run {
            nix_helper_client = Some(Box::new(privilege::ReadOnlyNixPreview));
        } else if target.needs_helper()
            && v.automatic_nix
            && !std::env::current_exe()
                .is_ok_and(|exe| privilege::verify_current_executable(&exe).is_ok())
        {
            // Never elevate a writable Cargo build. Still offer the user-owned plan.
            user_fallback = true;
            target = crate::scopes::nix::NixTarget::Default {
                system: false,
                all_users: false,
            };
        } else if target.needs_helper() && (!v.automatic_nix || roots.store_root.exists()) {
            match privilege::SudoHelperClient::from_current_exe(
                is_tty,
                crate::scopes::nix::DEFAULT_OWNER_TIMEOUT,
            ) {
                Ok(client) => nix_helper_client = Some(Box::new(client)),
                Err(msg) => {
                    emit_status_error(&msg, v.json, &v.scopes, RunStatusKind::Refused);
                    return CleanExitCode::Refused;
                }
            }
        }
        nix_owned = Some((target, policy, roots, user));
    }

    // Share sudo's foreground authentication with Nix. Never prompt in a
    // worker thread, during a preview, or for a user-writable Cargo build.
    #[cfg(target_os = "macos")]
    if v.scopes.contains(&Scope::System)
        && !v.dry_run
        && nix_helper_client.is_none()
        && std::env::current_exe()
            .is_ok_and(|exe| privilege::verify_current_executable(&exe).is_ok())
    {
        if let Err(msg) = privilege::SudoHelperClient::from_current_exe(
            is_tty,
            crate::scopes::nix::DEFAULT_OWNER_TIMEOUT,
        ) {
            emit_status_error(&msg, v.json, &v.scopes, RunStatusKind::Refused);
            return CleanExitCode::Refused;
        }
    }

    let nix_plan_input =
        nix_owned
            .as_ref()
            .map(|(target, policy, roots, user)| engine::NixPlanInput {
                automatic: v.automatic_nix,
                user_fallback,
                target: target.clone(),
                policy: policy.clone(),
                roots: roots.clone(),
                current_user: user.clone(),
                nix_program: PathBuf::from("nix"),
                nix_store_program: PathBuf::from("nix-store"),
                owner_timeout: crate::scopes::nix::DEFAULT_OWNER_TIMEOUT,
                helper_client: nix_helper_client.as_deref(),
            });

    let build_input = engine::PlanBuildInput {
        home: &home,
        scopes: &v.scopes,
        dry_run: v.dry_run,
        permanent: v.permanent,
        tmp_min_age: v.tmp_min_age,
        expected_uid: euid,
        config: &config_snap,
        denylist: &denylist,
        cache_registry: None,
        tmp_roots: None,
        project_roots: None,
        now: SystemTime::now(),
        nix: nix_plan_input,
        external_path: v.external_path.as_deref(),
    };

    let progress_for_run = || {
        engine::ProgressSink::maybe_enable(
            v.no_progress || config_snap.config.ui.progress == config::DisplayMode::Never,
            v.quiet,
            v.json,
            v.no_color || config_snap.config.ui.color == config::DisplayMode::Never,
            "coffee clean",
        )
    };

    let _sig_guard = engine::SignalGuard::install();
    let mode = report::ReportMode::from_flags(v.json, v.quiet, v.verbose);
    let use_color = report::resolve_color_stdout(v.no_color, config_snap.config.ui.color);
    let exec_opts = engine::ExecuteOptions {
        home: &home,
        expected_uid: euid,
        config: &config_snap,
        denylist: &denylist,
        sample_volumes: true,
        helper_client: nix_helper_client.as_deref(),
    };

    let trash_needs_review =
        v.scopes.contains(&Scope::Trash) && scopes::trash::has_entries(&home, euid);
    let media_needs_review =
        v.scopes.contains(&Scope::Media) && scopes::media::has_entries(&home, euid);
    let confirm_scopes: Vec<Scope> = [
        (Scope::Trash, trash_needs_review),
        (Scope::Media, media_needs_review),
    ]
    .into_iter()
    .filter_map(|(scope, needed)| needed.then_some(scope))
    .collect();
    let safe_scopes: Vec<Scope> = v
        .scopes
        .iter()
        .copied()
        .filter(|s| !confirm_scopes.contains(s))
        .collect();
    let split_review = !v.dry_run
        && !v.yes
        && !v.json
        && !v.permanent
        && !safe_scopes.is_empty()
        && !confirm_scopes.is_empty();

    if split_review {
        // Run safe scopes immediately so Trash/Media never block routine cleanup.
        let safe_input = engine::PlanBuildInput {
            home: build_input.home,
            scopes: &safe_scopes,
            dry_run: build_input.dry_run,
            permanent: build_input.permanent,
            tmp_min_age: build_input.tmp_min_age,
            expected_uid: build_input.expected_uid,
            config: build_input.config,
            denylist: build_input.denylist,
            cache_registry: build_input.cache_registry,
            tmp_roots: build_input.tmp_roots.clone(),
            project_roots: build_input.project_roots.clone(),
            now: build_input.now,
            nix: build_input.nix,
            external_path: build_input.external_path,
        };
        let (safe_plan, safe_result) = match engine::clean_as_discovered(
            &safe_input,
            &mut probe,
            &mut LiveProcessProbe::default(),
            &exec_opts,
            &mut progress_for_run(),
        ) {
            Ok(res) => res,
            Err((code, msg)) => {
                let status = match code {
                    CleanExitCode::Refused => RunStatusKind::Refused,
                    CleanExitCode::Partial => RunStatusKind::Partial,
                    CleanExitCode::SigInt | CleanExitCode::SigTerm => RunStatusKind::Cancelled,
                    _ => RunStatusKind::Error,
                };
                emit_status_error(&msg, v.json, &safe_scopes, status);
                return code;
            }
        };
        mode.emit_with_color(
            &safe_plan,
            &safe_result.outcomes,
            &safe_result.accounting,
            safe_result.status,
            use_color,
        );
        if matches!(
            safe_result.exit_code,
            CleanExitCode::SigInt | CleanExitCode::SigTerm
        ) {
            return safe_result.exit_code;
        }

        let confirm_input = engine::PlanBuildInput {
            home: &home,
            scopes: &confirm_scopes,
            dry_run: false,
            permanent: false,
            tmp_min_age: v.tmp_min_age,
            expected_uid: euid,
            config: &config_snap,
            denylist: &denylist,
            cache_registry: None,
            tmp_roots: None,
            project_roots: None,
            now: SystemTime::now(),
            nix: None,
            external_path: None,
        };
        let mut progress = progress_for_run();
        let discovery =
            engine::discover_and_seal_plan_with_progress(&confirm_input, &mut probe, &mut progress);
        progress.finish();
        if let Some(code) = engine::SignalGuard::received() {
            emit_status_error(
                "coffee: discovery interrupted",
                false,
                &confirm_scopes,
                RunStatusKind::Cancelled,
            );
            return code;
        }
        let built = match discovery {
            Ok(b) => b,
            Err(err) => {
                emit_status_error(
                    err.message(),
                    false,
                    &confirm_scopes,
                    RunStatusKind::Partial,
                );
                return CleanExitCode::Partial;
            }
        };

        let mut final_exit = safe_result.exit_code;
        if is_tty && !built.plan.actions.is_empty() {
            let prompt_color =
                report::resolve_color_stderr(v.no_color, config_snap.config.ui.color);
            let pal = ui::Palette::new(prompt_color);
            if !v.quiet {
                eprintln!();
                eprintln!("{}", pal.bold_yellow("Additional review: Trash & Media"));
            }
            let stdin = io::stdin();
            let mut reader = stdin.lock();
            let mut stderr = io::stderr();
            if engine::confirm_plan_with_color(
                &built.plan,
                false,
                prompt_color,
                &mut reader,
                &mut stderr,
            ) != engine::ConfirmDecision::Confirmed
            {
                if let Some(code) = engine::SignalGuard::received() {
                    emit_status_error(
                        "coffee: interrupted during confirmation; Trash and Media were kept",
                        false,
                        &confirm_scopes,
                        RunStatusKind::Cancelled,
                    );
                    return code;
                }
                if !v.quiet {
                    eprintln!(
                        "{}",
                        pal.yellow("Skipped Trash/Media; earlier cleanup stayed in effect.")
                    );
                }
                if final_exit == CleanExitCode::Complete {
                    notify::maybe_send(false, v.no_notify, v.json, "Cleanup complete");
                }
                return final_exit;
            }

            match engine::execute_plan(&built, &exec_opts, &mut probe, &mut progress_for_run()) {
                Ok(result) => {
                    mode.emit_with_color(
                        &built.plan,
                        &result.outcomes,
                        &result.accounting,
                        result.status,
                        use_color,
                    );
                    if result.exit_code != CleanExitCode::Complete {
                        final_exit = result.exit_code;
                    }
                }
                Err((code, msg)) => {
                    emit_status_error(&msg, false, &confirm_scopes, RunStatusKind::Partial);
                    return code;
                }
            }
        }

        if final_exit == CleanExitCode::Complete {
            notify::maybe_send(false, v.no_notify, v.json, "Cleanup complete");
        }
        return final_exit;
    }

    let review = (v.permanent
        || v.scopes == [Scope::Trash]
        || v.scopes == [Scope::Media]
        || trash_needs_review
        || media_needs_review)
        && !v.yes;
    let run = if !v.dry_run && !review {
        engine::clean_as_discovered(
            &build_input,
            &mut probe,
            &mut LiveProcessProbe::default(),
            &exec_opts,
            &mut progress_for_run(),
        )
    } else {
        let mut progress = progress_for_run();
        let discovery =
            engine::discover_and_seal_plan_with_progress(&build_input, &mut probe, &mut progress);
        progress.finish();
        if let Some(code) = engine::SignalGuard::received() {
            emit_status_error(
                "coffee: discovery interrupted",
                v.json,
                &v.scopes,
                RunStatusKind::Cancelled,
            );
            return code;
        }
        let built = match discovery {
            Ok(b) => b,
            Err(err) => {
                let (code, status) = match err {
                    engine::PlanBuildError::Refused(_) => {
                        (CleanExitCode::Refused, RunStatusKind::Refused)
                    }
                    engine::PlanBuildError::OwnerPreview(_) => {
                        (CleanExitCode::Partial, RunStatusKind::Partial)
                    }
                    engine::PlanBuildError::Failed(_) => {
                        (CleanExitCode::UsageOrConfig, RunStatusKind::Error)
                    }
                };
                emit_status_error(err.message(), v.json, &v.scopes, status);
                return code;
            }
        };

        // Dry-run stops right after rendering the sealed plan.
        if v.dry_run {
            let empty_outcomes = BTreeMap::new();
            let accounting =
                accounting::summarize_run(&built.plan.actions, &empty_outcomes, &[], &[]);
            let (status, exit_code) = if built.discovery_incomplete {
                (RunStatusKind::Partial, CleanExitCode::Partial)
            } else {
                (RunStatusKind::Complete, CleanExitCode::Complete)
            };
            mode.emit_with_color(&built.plan, &empty_outcomes, &accounting, status, use_color);
            return exit_code;
        }

        // Only explicitly destructive scopes still need a review.
        if !v.yes && is_tty && !built.plan.actions.is_empty() {
            let stdin = io::stdin();
            let mut reader = stdin.lock();
            let mut stderr = io::stderr();
            let prompt_color =
                report::resolve_color_stderr(v.no_color, config_snap.config.ui.color);
            if engine::confirm_plan_with_color(
                &built.plan,
                false,
                prompt_color,
                &mut reader,
                &mut stderr,
            ) != engine::ConfirmDecision::Confirmed
            {
                if let Some(code) = engine::SignalGuard::received() {
                    emit_status_error(
                        "coffee: interrupted during confirmation; nothing was deleted",
                        v.json,
                        &v.scopes,
                        RunStatusKind::Cancelled,
                    );
                    return code;
                }
                emit_status_error(
                    "coffee: cancelled by user; nothing was deleted",
                    v.json,
                    &v.scopes,
                    RunStatusKind::Cancelled,
                );
                return CleanExitCode::Cancelled;
            }
        }

        engine::execute_plan(&built, &exec_opts, &mut probe, &mut progress_for_run())
            .map(|result| (built.plan, result))
    };
    let (plan, result) = match run {
        Ok(res) => res,
        Err((code, msg)) => {
            let status = match code {
                CleanExitCode::Refused => RunStatusKind::Refused,
                CleanExitCode::Partial => RunStatusKind::Partial,
                CleanExitCode::SigInt | CleanExitCode::SigTerm => RunStatusKind::Cancelled,
                _ => RunStatusKind::Error,
            };
            emit_status_error(&msg, v.json, &v.scopes, status);
            return code;
        }
    };

    mode.emit_with_color(
        &plan,
        &result.outcomes,
        &result.accounting,
        result.status,
        use_color,
    );

    if result.exit_code == CleanExitCode::Complete {
        notify::maybe_send(false, v.no_notify, v.json, "Cleanup complete");
    }

    result.exit_code
}
