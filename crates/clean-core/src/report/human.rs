use super::format::{exclusion_row, map_action_outcome};
use super::tags::proof_tag;
use super::*;
use std::fmt::Write as _;
use ui::report::Group;

fn count_label(count: usize, noun: &str) -> String {
    let plural = if count == 1 { "" } else { "s" };
    format!("{count} {noun}{plural}")
}

/// Sub-section label used to divide `Scope::Caches` in compact execution reports
/// without altering `Scope` values in plans, CLI flags, or JSON output.
fn cache_section(target_id: &str) -> (usize, &'static str) {
    match target_id {
        "chrome-cache-macos"
        | "chrome-cache-linux"
        | "chromium-cache-macos"
        | "chromium-cache-linux"
        | "brave-cache-macos"
        | "brave-cache-linux"
        | "brave-app-support-cache-macos"
        | "brave-crx-cache-macos"
        | "edge-cache-macos"
        | "edge-cache-linux"
        | "arc-cache-macos"
        | "google-crx"
        | "google-old-log" => (2, "Browser caches"),
        "opencode-cache"
        | "opencode-tool-output"
        | "opencode-logs"
        | "codex-runtimes"
        | "codex-tmp"
        | "claude-shell-snapshots"
        | "t3-logs"
        | "t3-caches"
        | "t3-scratch"
        | "t3-update"
        | "t3-preview-cache-macos"
        | "t3-alpha-preview-cache-macos"
        | "antigravity-logs"
        | "antigravity-cache"
        | "vscode-cache"
        | "cursor-cache"
        | "zed-logs"
        | "zed-cache"
        | "zed-npm"
        | "zed-npm-logs" => (1, "AI & editor caches"),
        "spotify-cache" | "discord-cache" | "slack-cache" | "notion-cache" | "obsidian-cache"
        | "teams-cache" | "figma-cache" | "vicinae-images" => (3, "App caches"),
        "mac-retired-reports"
        | "mac-help-downloads"
        | "mac-spotlight"
        | "mac-media"
        | "mac-help"
        | "mac-geo"
        | "mac-geod-tmp"
        | "mac-crash"
        | "mac-gamekit" => (4, "macOS caches"),
        "pnpm-metadata-xdg"
        | "pnpm-metadata-macos"
        | "npm-cacache"
        | "npm-npx-sandbox"
        | "npm-logs"
        | "npm-prebuilds"
        | "cargo-registry-cache"
        | "nix-eval-cache"
        | "gradle-caches"
        | "gradle-daemon"
        | "xcode-derived-data"
        | "core-simulator-caches"
        | "simulator-logs"
        | "zsh-completions"
        | "nvim-luac"
        | "nvim-images"
        | "giget"
        | "bun-transpiler"
        | "bun-downloads"
        | "bun-macos"
        | "tombi-schemas"
        | "treefmt-xdg"
        | "treefmt-macos"
        | "degit-macos"
        | "gh-actions-lock"
        | "gh-cache"
        | "pip-xdg"
        | "pip-macos"
        | "yarn-xdg"
        | "yarn-macos"
        | "go-build-xdg"
        | "go-build-macos"
        | "typescript-cache"
        | "zig-cache"
        | "ruff-cache" => (0, "Developer caches"),
        _ => (3, "App caches"),
    }
}

fn action_section_key(action: &Action) -> (usize, &'static str) {
    if action.scope == Scope::Caches {
        if let Proof::CachePath { target_id, .. } = &action.proof {
            return cache_section(target_id);
        }
    }
    (0, action.scope.display_label())
}

fn build_group_rows(
    scope: Scope,
    key_prefix: &str,
    mut actions: Vec<&Action>,
    outcomes: &BTreeMap<crate::plan::ActionId, Outcome>,
    dry_run: bool,
    compact: bool,
    verbose: bool,
) -> Vec<Row> {
    let mut rows = Vec::new();
    if compact {
        // Keep every failure and tool result visible. Hundreds of successful
        // temporary-file deletions need just one summary row per section.
        for kind in [CleanupOutcome::Removed, CleanupOutcome::Unlinked] {
            let mut count = 0usize;
            let mut bytes = 0u64;
            let mut generations = 0usize;
            let mut item_sizes = BTreeMap::<&str, u64>::new();
            actions.retain(|a| {
                match (kind, outcomes.get(&a.id)) {
                    (CleanupOutcome::Removed, Some(Outcome::Removed { allocated, .. })) => {
                        bytes = bytes.saturating_add(*allocated);
                        if matches!(scope, Scope::Caches | Scope::System) {
                            let label = a
                                .display
                                .split_once(" (/")
                                .map_or(a.display.as_str(), |(name, _)| name);
                            let size = item_sizes.entry(label).or_default();
                            *size = size.saturating_add(*allocated);
                        }
                    }
                    (CleanupOutcome::Unlinked, Some(Outcome::Unlinked)) => {
                        generations += usize::from(matches!(a.proof, Proof::NixGeneration { .. }));
                    }
                    _ => return true,
                }
                count += 1;
                false
            });
            if count == 0 {
                continue;
            }
            let label = if scope == Scope::Nix {
                [
                    (generations, "generation"),
                    (count - generations, "GC root"),
                ]
                .into_iter()
                .filter(|(n, _)| *n > 0)
                .map(|(n, name)| count_label(n, name))
                .collect::<Vec<_>>()
                .join(" and ")
            } else if matches!(scope, Scope::Caches | Scope::System) && item_sizes.len() == 1 {
                let name = item_sizes.keys().next().copied().unwrap_or("items");
                if count == 1 {
                    sanitize_terminal(name)
                } else {
                    format!(
                        "{} ({})",
                        sanitize_terminal(name),
                        count_label(count, "item")
                    )
                }
            } else {
                count_label(count, "item")
            };
            let mut largest: Vec<_> = item_sizes.into_iter().collect();
            largest.sort_by_key(|(_, size)| std::cmp::Reverse(*size));
            let details = if matches!(scope, Scope::Caches | Scope::System) && largest.len() == 1 {
                Vec::new()
            } else {
                largest
                    .into_iter()
                    .take(5)
                    .map(|(label, size)| {
                        format!("{}  {}", sanitize_terminal(label), ui::human_bytes(size))
                    })
                    .collect()
            };
            rows.push(Row {
                key: format!("{key_prefix}-{kind:?}"),
                label,
                status: RowStatus::Removed,
                payload: RowPayload::Cleanup {
                    logical: None,
                    allocated: (kind == CleanupOutcome::Removed).then_some(bytes),
                    files: None,
                    shared_links: None,
                    unknown: false,
                    outcome: kind,
                    reason: None,
                    proof: None,
                },
                details,
            });
        }
    }
    for action in actions {
        let outcome = outcomes.get(&action.id);
        let mapped = map_action_outcome(action, outcome, dry_run);
        let label = if compact && mapped.outcome == CleanupOutcome::OwnerCompleted {
            action
                .display
                .split(" --store-dir ")
                .next()
                .unwrap_or(&action.display)
        } else {
            &action.display
        };
        let mut details = Vec::new();
        if verbose {
            details.push(format!("proof: {}", proof_tag(&action.proof)));
            details.push(format!("guards: {}", action.guards.len()));
        }
        if !compact {
            if let Some(owner) = &action.owner {
                details.push(sanitize_terminal(&owner.expected_effect));
            }
        }
        rows.push(Row {
            key: action.id.as_str().to_string(),
            label: sanitize_terminal(label),
            status: mapped.status,
            payload: RowPayload::Cleanup {
                logical: mapped.logical,
                allocated: mapped.allocated,
                files: mapped.files,
                shared_links: mapped.shared_links,
                unknown: action.estimate.unknown && mapped.allocated.is_none_or(|size| size == 0),
                outcome: mapped.outcome,
                reason: mapped.reason,
                proof: Some(proof_tag(&action.proof).to_string()),
            },
            details,
        });
    }
    rows
}

pub(super) fn build_report_model(
    plan: &Plan,
    outcomes: &BTreeMap<crate::plan::ActionId, Outcome>,
    accounting: &AccountingSummary,
    summary: Summary,
    verbose: bool,
) -> ReportModel {
    let dry_run = plan.policy.dry_run;
    let command = plan.command.as_str();
    let compact = use_compact_report(plan, verbose);
    let title = if compact {
        format!("coffee {command}")
    } else if dry_run {
        format!("coffee {command} (dry run) — {}", plan.id)
    } else {
        format!("coffee {command} — {}", plan.id)
    };

    let mut model = ReportModel::new(title, summary);

    // Build one group per planned scope in deterministic order.
    for &scope in &plan.scopes {
        let mut group = Group::new(
            scope.as_str(),
            if compact {
                scope.display_label()
            } else {
                scope.as_str()
            },
        );

        let mut actions: Vec<_> = plan.actions.iter().filter(|a| a.scope == scope).collect();
        if dry_run && !actions.is_empty() {
            let bytes = actions
                .iter()
                .fold(0u64, |sum, a| sum.saturating_add(a.estimate.allocated));
            let unknown = actions.iter().any(|a| a.estimate.unknown);
            let noun = if actions.len() == 1 {
                "action"
            } else {
                "actions"
            };
            let size = match (unknown, bytes) {
                (true, 0) => "unmeasured".into(),
                (true, _) => format!("{} + unmeasured", ui::human_bytes(bytes)),
                _ => ui::human_bytes(bytes),
            };
            group.label = format!("{} · {} {noun} · {size}", scope.as_str(), actions.len());
            if scope == Scope::Nix {
                let generations = actions
                    .iter()
                    .filter(|a| matches!(a.proof, Proof::NixGeneration { .. }))
                    .count();
                let roots = actions
                    .iter()
                    .filter(|a| matches!(a.target.kind, crate::plan::TargetKind::NixGcRoot { .. }))
                    .count();
                group.label = format!(
                    "nix · {} · {}",
                    count_label(generations, "generation"),
                    count_label(roots, "GC root")
                );
            }
            actions.sort_by_key(|a| {
                std::cmp::Reverse((
                    a.owner.is_some(),
                    matches!(a.proof, Proof::NixGeneration { .. }),
                    a.estimate.allocated,
                ))
            });
            if !verbose && actions.len() > 10 {
                group.hidden_count = actions.len() - 10;
                actions.truncate(10);
            }
        }
        if compact && plan.command == CommandKind::Clean && scope == Scope::Caches {
            if actions.is_empty() {
                model.groups.push(group);
                continue;
            }
            let mut sections: BTreeMap<(usize, &'static str), Vec<&Action>> = BTreeMap::new();
            for action in actions {
                sections
                    .entry(action_section_key(action))
                    .or_default()
                    .push(action);
            }
            for ((order, label), section_actions) in sections {
                let mut sub = Group::new(format!("{}-{order}", scope.as_str()), label);
                sub.rows = build_group_rows(
                    scope,
                    &sub.id,
                    section_actions,
                    outcomes,
                    dry_run,
                    compact,
                    verbose,
                );
                model.groups.push(sub);
            }
            continue;
        }
        let rows = build_group_rows(
            scope,
            scope.as_str(),
            actions,
            outcomes,
            dry_run,
            compact,
            verbose,
        );
        group.rows.extend(rows);

        if verbose {
            for excl in plan.exclusions.iter().filter(|e| e.scope == scope) {
                group.rows.push(exclusion_row(excl));
            }
        }

        model.groups.push(group);
    }

    if !verbose && plan.command == CommandKind::Clean {
        let mut busy = std::collections::BTreeSet::new();
        let mut count = 0;
        for exclusion in &plan.exclusions {
            if exclusion.scope == Scope::Caches
                && exclusion.reason == crate::plan::ExclusionReason::ActiveProcess
            {
                count += 1;
                if let Some((label, _)) = exclusion
                    .detail
                    .as_deref()
                    .and_then(|d| d.split_once(" held by "))
                {
                    busy.insert(sanitize_terminal(label));
                }
            }
        }
        if count > 0 {
            let total_apps = busy.len();
            let extra = total_apps.saturating_sub(4);
            let names = busy.into_iter().take(4).collect::<Vec<_>>().join(", ");
            let mut note = format!("Kept {} in use", count_label(count, "cache path"));
            if !names.is_empty() {
                let apps_label = count_label(total_apps, "cache");
                note.push_str(&format!(" ({apps_label}: {names}"));
                if extra > 0 {
                    note.push_str(&format!(" and {extra} more"));
                }
                note.push(')');
            }
            model.notes.push(note);
        }
    }

    if compact {
        if plan.actions.is_empty() && model.summary.status == "complete" {
            model.notes.push(if plan.command == CommandKind::Purge {
                "No eligible project artifacts. Use --dry-run --verbose to see exclusions.".into()
            } else {
                "Nothing eligible to clean.".into()
            });
        }
        if plan.command == CommandKind::Clean && !plan.actions.is_empty() {
            let empty = model
                .groups
                .iter()
                .filter(|g| g.rows.is_empty())
                .map(|g| g.label.as_str())
                .collect::<Vec<_>>();
            if !empty.is_empty() {
                model
                    .notes
                    .push(format!("Nothing eligible in: {}", empty.join(", ")));
            }
        }
        for warning in &plan.warnings {
            if warning.code != "process-probe-system-restricted" {
                model.notes.push(warning.message.clone());
            }
        }
        return model;
    }

    if dry_run && plan.actions.is_empty() {
        model
            .notes
            .push("No eligible actions in the selected scopes.".into());
    }
    if model.groups.iter().any(|g| g.hidden_count > 0) {
        model.notes.push(
            "Showing the largest actions per scope. Pass --verbose for the full plan.".into(),
        );
    }
    if dry_run {
        model
            .notes
            .push("preview only — nothing was deleted".to_string());
    }
    if accounting.planned.files > 0
        || accounting.planned.logical > 0
        || accounting.planned.allocated > 0
    {
        model.notes.push(format!(
            "planned: {} logical, {} allocated, {} item(s){}",
            ui::human_bytes(accounting.planned.logical),
            ui::human_bytes(accounting.planned.allocated),
            accounting.planned.files,
            if accounting.planned.shared_links > 0 {
                format!(", {} shared link(s)", accounting.planned.shared_links)
            } else {
                String::new()
            }
        ));
    }
    if accounting.removed_files > 0
        || accounting.removed_logical > 0
        || accounting.removed_allocated > 0
    {
        model.notes.push(format!(
            "removed logical: {}, allocated: {}, files: {}",
            ui::human_bytes(accounting.removed_logical),
            ui::human_bytes(accounting.removed_allocated),
            accounting.removed_files
        ));
    }
    if accounting.trashed_files > 0
        || accounting.trashed_logical > 0
        || accounting.trashed_allocated > 0
    {
        model.notes.push(format!(
            "moved to Trash (not freed): {} logical, {} allocated, {} item(s)",
            ui::human_bytes(accounting.trashed_logical),
            ui::human_bytes(accounting.trashed_allocated),
            accounting.trashed_files
        ));
    }
    if accounting.unlinked_count > 0 {
        model
            .notes
            .push(format!("unlinked {} symlink(s)", accounting.unlinked_count));
    }
    for delta in &accounting.observed_deltas {
        let sign = if delta.delta_bytes > 0 {
            "+"
        } else if delta.delta_bytes < 0 {
            "-"
        } else {
            ""
        };
        let mag = delta.delta_bytes.unsigned_abs().min(u64::MAX as u128) as u64;
        model.notes.push(format!(
            "observed free delta on {}: {sign}{} ({})",
            crate::report::sanitize_terminal(&delta.mount_point.display().to_string()),
            ui::human_bytes(mag),
            delta.caveat
        ));
    }
    if !plan.exclusions.is_empty() && !verbose {
        model.notes.push(format!(
            "{} candidate(s) excluded by safety guards (pass --verbose to list them)",
            plan.exclusions.len()
        ));
    }
    for warning in &plan.warnings {
        model.notes.push(crate::report::sanitize_terminal(
            &super::format::format_warning(warning),
        ));
    }

    model
}

pub(super) fn use_compact_report(plan: &Plan, verbose: bool) -> bool {
    !plan.policy.dry_run
        && !verbose
        && matches!(plan.command, CommandKind::Clean | CommandKind::Purge)
}

pub(super) fn next_steps_for(
    plan: &Plan,
    outcomes: &BTreeMap<crate::plan::ActionId, Outcome>,
    status: &str,
) -> Vec<String> {
    let mut steps = Vec::new();
    let has_code = |code: &str| plan.warnings.iter().any(|w| w.code == code);
    let any_failed = outcomes
        .values()
        .any(|o| matches!(o, Outcome::Failed { .. } | Outcome::TimedOut { .. }));
    let any_cancelled = outcomes
        .values()
        .any(|o| matches!(o, Outcome::Cancelled { .. }));

    if has_code("system-unavailable") {
        steps.push(
            "Run from a verified installed `coffee` binary with sudo access: coffee clean system"
                .into(),
        );
    }
    if has_code("system-limit") {
        steps
            .push("Run `coffee clean system` again to finish remaining macOS system files.".into());
    }
    if has_code("system-unreadable") {
        steps.push(
            "Inspect unreadable macOS system paths: coffee clean system --dry-run --verbose".into(),
        );
    }
    if has_code("process-probe-incomplete") || has_code("process-probe-failed") {
        steps.push("Close inaccessible or busy apps and rerun: coffee clean".into());
    }
    if has_code("nix-skipped") {
        steps.push("Check why Nix cleanup was skipped: coffee clean nix --dry-run".into());
    }
    if any_failed {
        steps.push("Close apps holding failed paths and rerun: coffee clean".into());
    }
    if any_cancelled || has_code("stopped") {
        steps.push("Rerun `coffee clean` to finish the remaining scopes.".into());
    }
    if status == "partial" && steps.is_empty() {
        steps.push("Inspect what stayed behind: coffee clean --dry-run --verbose".into());
    }
    steps
}

/// Keep file allocation separate from owner-reported bytes and from Trash.
/// Free-space deltas can reflect other processes and belong in the detailed report.
pub(super) fn render_compact(model: &ReportModel, next_steps: &[String], color: bool) -> String {
    let pal = ui::Palette::new(color);
    let mut out = String::new();
    let mut skipped = 0usize;
    let mut failed = 0usize;

    for group in &model.groups {
        for row in &group.rows {
            if let RowPayload::Cleanup { outcome, .. } = &row.payload {
                match outcome {
                    CleanupOutcome::Skipped => skipped += 1,
                    CleanupOutcome::Failed | CleanupOutcome::TimedOut => failed += 1,
                    _ => {}
                }
            }
        }
    }

    let summary = &model.summary;
    let status = match summary.status.as_str() {
        "complete" => pal.bold_green("Cleanup complete"),
        "partial" => pal.bold_yellow("Partial cleanup"),
        "cancelled" => pal.bold_yellow("Cancelled"),
        other => pal.bold_red(other),
    };
    out.push_str(&status);
    if summary.removed_allocated > 0 {
        let _ = write!(
            out,
            " · {} removed",
            ui::human_bytes(summary.removed_allocated)
        );
    }
    if let Some(bytes) = summary.owner_reported {
        let _ = write!(out, " · {} reported by tools", ui::human_bytes(bytes));
    }
    if summary.trashed_allocated > 0 {
        let _ = write!(
            out,
            " · {} moved to Trash",
            ui::human_bytes(summary.trashed_allocated)
        );
    }
    if failed > 0 {
        let _ = write!(out, " · {failed} failed");
    }
    if skipped > 0 {
        let _ = write!(out, " · {skipped} skipped");
    }
    out.push('\n');

    let mut label_width = 0usize;
    for group in &model.groups {
        for row in &group.rows {
            if let RowPayload::Cleanup {
                outcome,
                allocated: Some(_),
                ..
            } = &row.payload
            {
                let verb = outcome_verb(*outcome);
                label_width = label_width.max(verb.len() + ui::text::display_width(&row.label));
            }
            for detail in &row.details {
                if let Some((name, _)) = detail.rsplit_once("  ") {
                    label_width = label_width.max(2 + ui::text::display_width(name));
                }
            }
        }
    }
    let col = label_width.clamp(24, 48);

    for group in &model.groups {
        if group.rows.is_empty() {
            continue;
        }
        out.push('\n');
        let _ = writeln!(out, "{}", pal.bold(&group.label));
        for row in &group.rows {
            let RowPayload::Cleanup {
                outcome,
                allocated,
                reason,
                ..
            } = &row.payload
            else {
                continue;
            };
            let mark = match outcome {
                CleanupOutcome::Removed
                | CleanupOutcome::Unlinked
                | CleanupOutcome::Trashed
                | CleanupOutcome::OwnerCompleted => pal.green("✓"),
                CleanupOutcome::Skipped | CleanupOutcome::Cancelled => pal.yellow("–"),
                CleanupOutcome::Failed | CleanupOutcome::TimedOut => pal.red("✗"),
                CleanupOutcome::Planned => unreachable!("compact reports are execution only"),
            };
            let verb = outcome_verb(*outcome);
            let text = format!("{verb}{}", row.label);
            match outcome {
                CleanupOutcome::Removed
                | CleanupOutcome::Trashed
                | CleanupOutcome::OwnerCompleted => {
                    if let Some(size) = allocated {
                        let pad = col.saturating_sub(ui::text::display_width(&text)) + 2;
                        let _ = writeln!(
                            out,
                            "  {mark} {text}{}{}",
                            " ".repeat(pad),
                            pal.cyan(&ui::human_bytes(*size))
                        );
                    } else {
                        let _ = writeln!(out, "  {mark} {text}");
                    }
                }
                _ => {
                    if let Some(reason) = reason {
                        let _ = writeln!(out, "  {mark} {text}  {}", pal.dim(reason));
                    } else {
                        let _ = writeln!(out, "  {mark} {text}");
                    }
                }
            }
            for detail in &row.details {
                if let Some((name, size)) = detail.rsplit_once("  ") {
                    let pad = col.saturating_sub(2 + ui::text::display_width(name)) + 2;
                    let _ = writeln!(
                        out,
                        "      {}{}{}",
                        pal.dim(name),
                        " ".repeat(pad),
                        pal.dim(size)
                    );
                } else {
                    let _ = writeln!(out, "      {}", pal.dim(detail));
                }
            }
        }
    }

    if !model.notes.is_empty() {
        out.push('\n');
        let _ = writeln!(out, "{}", pal.bold("Notes"));
        for note in &model.notes {
            let _ = writeln!(
                out,
                "  {} {}",
                pal.dim("•"),
                pal.dim(&sanitize_terminal(note))
            );
        }
    }

    if !next_steps.is_empty() {
        out.push('\n');
        let _ = writeln!(out, "{}", pal.bold("Next steps"));
        for step in next_steps {
            let _ = writeln!(out, "  {} {}", pal.yellow("→"), sanitize_terminal(step));
        }
    }

    out
}

fn outcome_verb(outcome: CleanupOutcome) -> &'static str {
    match outcome {
        CleanupOutcome::Removed => "",
        CleanupOutcome::Unlinked => "Unlinked ",
        CleanupOutcome::Trashed => "Moved to Trash · ",
        CleanupOutcome::OwnerCompleted => "",
        CleanupOutcome::Skipped => "Skipped ",
        CleanupOutcome::Failed => "Failed · ",
        CleanupOutcome::TimedOut => "Timed out · ",
        CleanupOutcome::Cancelled => "Cancelled · ",
        CleanupOutcome::Planned => "",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::accounting::SizeEstimate;
    use crate::plan::{ActionKind, PolicySnapshot, TargetKind, TargetRef};
    use std::path::PathBuf;
    use std::time::SystemTime;

    fn cache_action(id: &str, target_id: &str, display: &str, allocated: u64) -> Action {
        Action {
            id: crate::plan::ActionId(id.into()),
            scope: Scope::Caches,
            kind: ActionKind::Remove,
            target: TargetRef {
                root: PathBuf::from("/Users/test"),
                relative: PathBuf::from(target_id),
                identity: crate::plan::FileIdentity {
                    dev: 1,
                    ino: 1,
                    mode: 0o040755,
                    size: allocated,
                    mtime_ns: 0,
                    ctime_ns: 0,
                },
                kind: TargetKind::Directory,
            },
            display: display.into(),
            estimate: SizeEstimate {
                logical: allocated,
                allocated,
                files: 1,
                ..Default::default()
            },
            proof: Proof::CachePath {
                target_id: target_id.into(),
                canonical_path: PathBuf::from(format!("/Users/test/{target_id}")),
            },
            guards: vec![crate::plan::Guard::NotWhitelisted {
                config_fingerprint: "fp".into(),
            }],
            sink: crate::plan::Sink::DirectDelete,
            owner: None,
            dependencies: Vec::new(),
            timeout: std::time::Duration::from_secs(30),
        }
    }

    fn policy() -> PolicySnapshot {
        PolicySnapshot {
            config_fingerprint: "fp".into(),
            config_version: 1,
            dry_run: false,
            permanent: false,
            allow_cloud: false,
            min_age_secs: None,
            max_depth: None,
            keep_generations: None,
            keep_since_secs: None,
        }
    }

    #[test]
    fn compact_report_groups_cache_sections_and_emits_next_steps_on_partial() {
        let actions = vec![
            cache_action(
                "a1",
                "cargo-registry-cache",
                "Cargo registry tarball cache (/x)",
                1024,
            ),
            cache_action("a2", "opencode-cache", "OpenCode cache (/y)", 2048),
            cache_action("a3", "chrome-cache-macos", "Google Chrome cache (/z)", 512),
            cache_action("a4", "mac-media", "Apple Media Services cache (/m)", 256),
        ];
        let plan = Plan::seal(
            CommandKind::Clean,
            vec![Scope::Caches, Scope::System, Scope::Tmp],
            policy(),
            actions,
            Vec::new(),
            vec![Warning {
                scope: Some(Scope::System),
                code: "system-protected".into(),
                message: "Skipped 1 macOS-protected system location (SIP, Data Vault, or Full Disk Access).".into(),
            }],
            SystemTime::UNIX_EPOCH,
        )
        .unwrap();

        let mut outcomes = BTreeMap::new();
        for action in &plan.actions {
            outcomes.insert(
                action.id.clone(),
                Outcome::Removed {
                    logical: action.estimate.logical,
                    allocated: action.estimate.allocated,
                    files: 1,
                    shared_links: 0,
                },
            );
        }
        let accounting = crate::accounting::summarize_run(&plan.actions, &outcomes, &[], &[]);
        let summary = build_summary(&accounting, RunStatusKind::Complete);
        let model = build_report_model(&plan, &outcomes, &accounting, summary, false);
        let steps = next_steps_for(&plan, &outcomes, "complete");
        let rendered = render_compact(&model, &steps, false);

        assert!(rendered.starts_with("Cleanup complete · "));
        assert!(rendered.contains("\nDeveloper caches\n"));
        assert!(rendered.contains("\nAI & editor caches\n"));
        assert!(rendered.contains("\nBrowser caches\n"));
        assert!(rendered.contains("\nmacOS caches\n"));
        assert!(rendered.contains("Nothing eligible in: macOS system, Temporary files"));
        assert!(!rendered.contains("[system]"));
        assert!(!rendered.contains("Next steps"));

        // A partial run surfaces actionable guidance tailored to warnings/failures.
        let mut partial_plan = plan.clone();
        partial_plan.warnings.push(Warning {
            scope: Some(Scope::System),
            code: "system-limit".into(),
            message: "System scan reached its limit.".into(),
        });
        let mut partial_outcomes = outcomes.clone();
        partial_outcomes.insert(
            partial_plan.actions[0].id.clone(),
            Outcome::Failed {
                error: "busy".into(),
                partial: false,
            },
        );
        let partial_summary = build_summary(&accounting, RunStatusKind::Partial);
        let partial_model = build_report_model(
            &partial_plan,
            &partial_outcomes,
            &accounting,
            partial_summary,
            false,
        );
        let partial_steps = next_steps_for(&partial_plan, &partial_outcomes, "partial");
        let partial_rendered = render_compact(&partial_model, &partial_steps, false);

        assert!(partial_rendered.starts_with("Partial cleanup · "));
        assert!(partial_rendered.contains("1 failed"));
        assert!(partial_rendered.contains("\nNext steps\n"));
        assert!(partial_rendered.contains("coffee clean system"));
        assert!(partial_rendered.contains("Close apps holding failed paths"));
    }
}
