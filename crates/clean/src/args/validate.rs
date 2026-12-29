use super::*;
use crate::config::parse_duration;
use crate::scopes::tmp::{DEFAULT_MIN_AGE, MIN_ALLOWED_AGE};

impl CleanArgs {
    /// Validate legacy flags, scope combinations, and option constraints.
    ///
    /// Returns a `coffee:` error message (exit code 2) for any invalid combination
    /// or rejected legacy option.
    pub fn validate(&self) -> Result<ValidatedCleanPlan, String> {
        self.check_legacy_rejections()?;

        let mut deprecation_warnings = Vec::new();

        // Resolve effective scopes.
        let full = self.scopes.is_empty() || self.scopes == [CleanScope::All];
        if !full
            && (self.all
                || self.scopes.contains(&CleanScope::All)
                || self.no_nix
                || self.no_system
                || self.no_tools
                || self.no_purge)
        {
            return Err(
                "coffee: use all, --all, --no-tools, --no-system, --no-purge or --no-nix without other scopes"
                    .into(),
            );
        }
        if full && self.permanent {
            return Err("coffee: use clean orphans --permanent separately".into());
        }
        let automatic_nix =
            full && !self.no_nix && !self.system && !self.all_users && self.profile.is_none();
        let mut raw_scopes: Vec<CleanScope> = if full {
            DEFAULT_SCOPES
                .iter()
                .copied()
                .filter(|s| {
                    (!self.no_nix || *s != CleanScope::Nix)
                        && (!(self.no_system || self.user_only) || *s != CleanScope::System)
                        && (!self.no_tools || *s != CleanScope::Tools)
                })
                .collect()
        } else {
            self.scopes.clone()
        };
        raw_scopes.sort();
        raw_scopes.dedup();

        if raw_scopes.contains(&CleanScope::System)
            && (!cfg!(target_os = "macos") || self.user_only)
        {
            return Err("coffee: clean system requires macOS and administrator access. Omit system for user-only cleanup.".into());
        }
        let has_nix = raw_scopes.contains(&CleanScope::Nix);
        let has_tmp = raw_scopes.contains(&CleanScope::Tmp);
        let has_orphans = raw_scopes.contains(&CleanScope::Orphans);
        let has_trash = raw_scopes.contains(&CleanScope::Trash);
        let has_external = raw_scopes.contains(&CleanScope::External);

        if has_external && raw_scopes.len() > 1 {
            return Err(
                "coffee: `external` is exclusive and cannot be combined with other scopes; run `coffee clean external --path <VOLUME>` separately"
                    .into(),
            );
        }
        if has_trash && has_orphans {
            return Err(
                "coffee: `trash` cannot be combined with `orphans`, because `orphans` moves files to Trash by default; run them in separate commands"
                    .into(),
            );
        }
        if self.permanent && !has_orphans {
            return Err(
                "coffee: `--permanent` is valid only with `orphans` (and `coffee uninstall`); `trash` is already permanent"
                    .into(),
            );
        }
        if has_external && self.path.is_none() {
            return Err(
                "coffee: `external` requires `--path <VOLUME>`; pass the mount point of the external volume"
                    .into(),
            );
        }
        if !has_external && self.path.is_some() {
            return Err(
                "coffee: `--path` is valid only with the `external` scope; run `coffee clean external --path <VOLUME>`"
                    .into(),
            );
        }

        // Check Nix options.
        let any_nix_option = (self.user_only && !full)
            || self.no_direnv
            || self.keep.is_some()
            || self.keep_generations.is_some()
            || self.keep_since.is_some()
            || self.profile.is_some()
            || self.system
            || self.all_users
            || self.no_gc
            || self.no_gcroots
            || self.direnv
            || self.keep_one
            || self.cross_filesystems
            || self.optimise
            || self.max.is_some();

        if any_nix_option && !has_nix {
            if self.keep_generations.is_some() {
                return Err(
                    "coffee: `--keep-generations` is a deprecated alias for `--keep` and requires the `nix` scope; run `coffee clean nix --keep <N>`"
                        .into(),
                );
            }
            if self.optimise {
                return Err(
                    "coffee: `--optimise` requires the `nix` scope; run `coffee clean nix --optimise`"
                        .into(),
                );
            }
            return Err(
                "coffee: Nix options (`--keep`, `--keep-since`, `--profile`, `--system`, `--all-users`, `--user-only`, `--no-gc`, `--no-gcroots`, `--direnv`, `--keep-one`, `--cross-filesystems`, `--optimise`, `--max`) require the `nix` scope; run `coffee clean nix ...`"
                    .into(),
            );
        }

        let nix = if has_nix {
            if self.keep.is_some() && self.keep_generations.is_some() {
                return Err(
                    "coffee: pass either `--keep` or deprecated `--keep-generations`, not both"
                        .into(),
                );
            }
            if let Some(n) = self.keep_generations {
                deprecation_warnings.push(format!(
                    "`--keep-generations {n}` is deprecated; use `--keep {n}` instead"
                ));
            }
            let keep = self.keep.or(self.keep_generations).unwrap_or(if full {
                1
            } else {
                DEFAULT_KEEP_GENERATIONS
            });
            if keep < 1 {
                return Err(
                    "coffee: `--keep` must be at least 1; retaining zero generations is not permitted"
                        .into(),
                );
            }

            let keep_since_raw =
                self.keep_since
                    .as_deref()
                    .unwrap_or(if full { "0h" } else { DEFAULT_KEEP_SINCE });
            let keep_since = parse_duration(keep_since_raw).map_err(|e| e.message)?;

            if self.profile.is_some() && (self.system || self.all_users) {
                return Err(
                    "coffee: `--profile` conflicts with `--system` and `--all-users`; clean one profile or use `--system`/`--all-users`"
                        .into(),
                );
            }
            let direnv = self.direnv || (full && !self.no_direnv);
            if self.keep_one && !direnv {
                return Err(
                    "coffee: `--keep-one` requires `--direnv`; add `--direnv` to enable age-based direnv root pruning"
                        .into(),
                );
            }
            if self.max.is_some() && self.no_gc {
                return Err(
                    "coffee: `--max` cannot be used with `--no-gc`; remove one of those flags"
                        .into(),
                );
            }
            if let Some(ref max_val) = self.max {
                if max_val.trim().is_empty() {
                    return Err(
                        "coffee: `--max` cannot be empty; pass a size such as `500M` or `2G`"
                            .into(),
                    );
                }
            }

            Some(NixOptions {
                keep,
                keep_since,
                profile: self.profile.clone(),
                system: self.system || (automatic_nix && !self.user_only),
                all_users: self.all_users || (automatic_nix && !self.user_only),
                no_gc: self.no_gc,
                no_gcroots: self.no_gcroots,
                direnv,
                keep_one: self.keep_one,
                cross_filesystems: self.cross_filesystems,
                optimise: self.optimise,
                max: self.max.clone(),
            })
        } else {
            None
        };

        // Validate `--min-age` / deprecated `--tmp-min-age`.
        if self.min_age.is_some() && self.tmp_min_age.is_some() {
            return Err(
                "coffee: pass either `--min-age` or deprecated `--tmp-min-age`, not both".into(),
            );
        }
        if (self.min_age.is_some() || self.tmp_min_age.is_some()) && !has_tmp {
            return Err(
                "coffee: `--min-age` (and deprecated `--tmp-min-age`) applies only to the `tmp` scope; include `tmp` in your scopes"
                    .into(),
            );
        }
        let tmp_min_age = if let Some(ref raw) = self.min_age {
            parse_tmp_age(raw, false)?
        } else if let Some(ref raw) = self.tmp_min_age {
            deprecation_warnings.push(format!(
                "`--tmp-min-age {raw}` is deprecated; use `--min-age {raw}` instead"
            ));
            parse_tmp_age(raw, true)?
        } else {
            Duration::from_secs(DEFAULT_MIN_AGE)
        };

        let mut scopes: Vec<Scope> = raw_scopes
            .into_iter()
            .filter_map(CleanScope::to_plan_scope)
            .collect();
        scopes.sort_by_key(|s| s.order_rank());
        scopes.dedup();

        Ok(ValidatedCleanPlan {
            scopes,
            automatic_nix,
            dry_run: self.dry_run,
            yes: self.yes,
            json: self.json,
            quiet: self.quiet,
            no_progress: self.no_progress,
            no_color: self.no_color,
            no_notify: self.no_notify,
            verbose: self.verbose,
            permanent: self.permanent,
            tmp_min_age,
            external_path: self.path.clone(),
            nix,
            deprecation_warnings,
        })
    }

    fn check_legacy_rejections(&self) -> Result<(), String> {
        if self.delete_current {
            return Err(
                "coffee: `--delete-current` is not supported because removing the active generation can leave the profile dangling; switch the profile to a retained generation first"
                    .into(),
            );
        }
        if self.collect_garbage {
            return Err(
                "coffee: `-d`/`--collect-garbage` has been removed; use `coffee clean nix` instead (`nix-collect-garbage -d` is never run)"
                    .into(),
            );
        }
        if self.clean_gcroots {
            return Err(
                "coffee: `--clean-gcroots` has been removed; GC roots are included in `coffee clean nix` (use `--no-gcroots` to skip them)"
                    .into(),
            );
        }
        if self.clean_tmp {
            return Err(
                "coffee: `--clean-tmp` has been removed; use `coffee clean tmp` instead".into(),
            );
        }
        if self.clean_clutter {
            return Err(
                "coffee: `--clean-clutter`/`--clean-files` has been removed; use `coffee clean clutter` instead"
                    .into(),
            );
        }
        if self.deep {
            return Err(
                "coffee: `--deep` has been removed; use `coffee clean caches tmp clutter` for derived cleanup, `coffee purge` for project artifacts, and `coffee clean trash` for Trash"
                    .into(),
            );
        }
        if self.purge_projects {
            return Err(
                "coffee: `--purge-projects` has been removed; use `coffee purge` instead".into(),
            );
        }
        if self.no_stats {
            return Err(
                "coffee: `--no-stats` has been removed; the summary is part of the plan — use `--quiet` for less output"
                    .into(),
            );
        }
        if self.select.is_some() || self.categories.is_some() || self.exclude.is_some() {
            return Err(
                "coffee: `--select`, `--categories`, and `--exclude` are not supported (Mole removed these flags); pass explicit scopes such as `coffee clean caches tmp clutter`"
                    .into(),
            );
        }
        if self.whitelist {
            return Err(
                "coffee: `--whitelist` is not a flag; use `coffee clean whitelist list`, `add <GLOB>`, or `remove <GLOB>`"
                    .into(),
            );
        }
        Ok(())
    }
}

fn parse_tmp_age(raw: &str, allow_bare_seconds: bool) -> Result<Duration, String> {
    let flag = if allow_bare_seconds {
        "--tmp-min-age"
    } else {
        "--min-age"
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(format!(
            "coffee: `{flag}` cannot be empty; specify at least `1h` (default `24h`)"
        ));
    }
    if trimmed == "0" {
        return Err(format!(
            "coffee: `{flag}` cannot be 0; specify at least `1h` (default `24h`)"
        ));
    }
    let dur = if allow_bare_seconds && trimmed.bytes().all(|b| b.is_ascii_digit()) {
        let secs: u64 = trimmed.parse().map_err(|_| {
            format!("coffee: invalid `{flag}` value `{raw}`; use a duration such as `24h`")
        })?;
        Duration::from_secs(secs)
    } else {
        parse_duration(trimmed).map_err(|e| e.message)?
    };
    if dur.as_secs() == 0 {
        return Err(format!(
            "coffee: `{flag}` cannot be 0; specify at least `1h` (default `24h`)"
        ));
    }
    if dur.as_secs() < MIN_ALLOWED_AGE {
        return Err(format!(
            "coffee: `{flag} {raw}` is below the 1h minimum; use `1h` or longer (default `24h`)"
        ));
    }
    Ok(dur)
}
