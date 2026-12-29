use super::*;
use crate::config::parse_duration;
use crate::scopes::tmp::{DEFAULT_MIN_AGE, MIN_ALLOWED_AGE};

impl CleanArgs {
    /// Validate scope combinations and option constraints.
    ///
    /// Returns a `coffee:` error message (exit code 2) for any invalid combination.
    pub fn validate(&self) -> Result<ValidatedCleanPlan, String> {
        if !self.scopes.is_empty() && !self.only.is_empty() {
            return Err(
                "coffee: pass scopes either positionally (`coffee clean nix`) or with `--only` (`coffee clean --only nix`), not both"
                    .into(),
            );
        }

        let explicit = if !self.only.is_empty() {
            &self.only
        } else {
            &self.scopes
        };

        let full = explicit.is_empty() || explicit.as_slice() == [CleanScope::All];
        if !full && (explicit.contains(&CleanScope::All) || !self.skip.is_empty()) {
            return Err("coffee: use `all` and `--skip` without other scopes or `--only`".into());
        }
        if full && self.permanent {
            return Err("coffee: use `coffee clean orphans --permanent` separately".into());
        }

        let skip_nix = self.skip.contains(&SkipTarget::Nix);
        let skip_purge = self.skip.contains(&SkipTarget::Purge);
        let automatic_nix =
            full && !skip_nix && !self.system && !self.all_users && self.profile.is_none();

        let mut raw_scopes: Vec<CleanScope> = if full {
            DEFAULT_SCOPES
                .iter()
                .copied()
                .filter(|s| {
                    !self.skip.iter().any(|skip| skip.matches_scope(*s))
                        && (!self.user_only || *s != CleanScope::System)
                })
                .collect()
        } else {
            explicit.to_vec()
        };
        raw_scopes.sort();
        raw_scopes.dedup();

        if raw_scopes.is_empty() {
            return Err("coffee: `--skip` excluded every default scope; nothing to clean".into());
        }

        if raw_scopes.contains(&CleanScope::System)
            && (!cfg!(target_os = "macos") || self.user_only)
        {
            return Err(
                "coffee: clean system requires macOS and administrator access. Omit system for user-only cleanup."
                    .into(),
            );
        }

        let has_nix = raw_scopes.contains(&CleanScope::Nix);
        let has_tmp = raw_scopes.contains(&CleanScope::Tmp);
        let has_orphans = raw_scopes.contains(&CleanScope::Orphans);
        let has_external = raw_scopes.contains(&CleanScope::External);

        if has_external && raw_scopes.len() > 1 {
            return Err(
                "coffee: `external` is exclusive and cannot be combined with other scopes; run `coffee clean external --path <VOLUME>` separately"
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
            if self.optimise {
                return Err(
                    "coffee: `--optimise` requires the `nix` scope; run `coffee clean --only nix --optimise`"
                        .into(),
                );
            }
            return Err(
                "coffee: Nix options (`--keep`, `--keep-since`, `--profile`, `--system`, `--all-users`, `--user-only`, `--no-gc`, `--no-gcroots`, `--direnv`, `--keep-one`, `--cross-filesystems`, `--optimise`, `--max`) require the `nix` scope; run `coffee clean --only nix ...`"
                    .into(),
            );
        }

        let nix = if has_nix {
            let keep = self
                .keep
                .unwrap_or(if full { 1 } else { DEFAULT_KEEP_GENERATIONS });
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

        if self.min_age.is_some() && !has_tmp {
            return Err(
                "coffee: `--min-age` applies only to the `tmp` scope; include `tmp` in your scopes"
                    .into(),
            );
        }
        let tmp_min_age = if let Some(ref raw) = self.min_age {
            parse_tmp_age(raw)?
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
            skip_purge,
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
        })
    }
}

fn parse_tmp_age(raw: &str) -> Result<Duration, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(
            "coffee: `--min-age` cannot be empty; specify at least `1h` (default `24h`)".into(),
        );
    }
    if trimmed == "0" {
        return Err(
            "coffee: `--min-age` cannot be 0; specify at least `1h` (default `24h`)".into(),
        );
    }
    let dur = parse_duration(trimmed).map_err(|e| e.message)?;
    if dur.as_secs() == 0 {
        return Err(
            "coffee: `--min-age` cannot be 0; specify at least `1h` (default `24h`)".into(),
        );
    }
    if dur.as_secs() < MIN_ALLOWED_AGE {
        return Err(format!(
            "coffee: `--min-age {raw}` is below the 1h minimum; use `1h` or longer (default `24h`)"
        ));
    }
    Ok(dur)
}
