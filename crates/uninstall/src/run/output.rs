use super::*;
use serde::Serialize;

use ui::text::sanitize_terminal;

#[derive(Debug, Serialize)]
struct ListJsonApp {
    name: String,
    path: String,
    bundle_id: Option<String>,
    version: Option<String>,
    allocated_bytes: Option<u64>,
    protected: bool,
}

#[derive(Debug, Serialize)]
struct ListJsonDoc {
    schema_version: u32,
    command: &'static str,
    status: &'static str,
    apps: Vec<ListJsonApp>,
    incomplete: bool,
    warnings: Vec<String>,
}

pub(super) fn resolve_queries(
    queries: &[String],
    apps: &[InstalledApp],
) -> Result<Vec<InstalledApp>, String> {
    let mut selected_indices = BTreeSet::new();
    let mut errors = Vec::new();

    for query in queries {
        match match_app_query(query, apps) {
            MatchOutcome::Matched(indices) if indices.len() > 1 => {
                let list = indices
                    .into_iter()
                    .map(|i| sanitize_terminal(&apps[i].path.to_string_lossy()))
                    .collect::<Vec<_>>()
                    .join(", ");
                errors.push(format!(
                    "coffee: ambiguous application match ({list}); specify an exact .app path"
                ));
            }
            MatchOutcome::Matched(indices) => {
                for idx in indices {
                    selected_indices.insert(idx);
                }
            }
            MatchOutcome::Ambiguous { query, paths } => {
                let list = paths
                    .iter()
                    .map(|p| sanitize_terminal(&p.to_string_lossy()))
                    .collect::<Vec<_>>()
                    .join(", ");
                errors.push(format!(
                    "coffee: `{}` matched multiple apps ambiguously ({list}); pass an exact .app path or bundle ID",
                    sanitize_terminal(&query)
                ));
            }
            MatchOutcome::NotFound { query } => {
                errors.push(format!(
                    "coffee: no installed app matched `{}`; run `coffee uninstall --list` to see installed apps",
                    sanitize_terminal(&query)
                ));
            }
        }
    }

    if !errors.is_empty() {
        return Err(errors.join("\n"));
    }

    Ok(selected_indices
        .into_iter()
        .map(|i| apps[i].clone())
        .collect())
}

pub(super) fn render_app_list(
    apps: &[InstalledApp],
    incomplete: bool,
    errors: &[String],
    as_json: bool,
    quiet: bool,
    use_color: bool,
) {
    if as_json {
        let doc = ListJsonDoc {
            schema_version: report::CLEAN_JSON_SCHEMA_VERSION,
            command: CommandKind::Uninstall.as_str(),
            status: if incomplete { "partial" } else { "complete" },
            apps: apps
                .iter()
                .map(|app| ListJsonApp {
                    name: sanitize_terminal(&app.display_name),
                    path: app.path.to_string_lossy().into_owned(),
                    bundle_id: app.bundle_id.clone(),
                    version: app.version_label(),
                    allocated_bytes: (!app.estimate.unknown).then_some(app.estimate.allocated),
                    protected: app.protected,
                })
                .collect(),
            incomplete,
            warnings: errors.to_vec(),
        };
        if let Ok(text) = serde_json::to_string_pretty(&doc) {
            println!("{text}");
        }
        return;
    }

    if quiet {
        return;
    }

    let pal = ui::Palette::new(use_color);
    for app in apps {
        let name = super::display_app_name(&app.display_name);
        let id = app
            .bundle_id
            .as_deref()
            .map(sanitize_terminal)
            .unwrap_or_else(|| "-".to_string());
        let size = if app.estimate.unknown {
            pal.dim("unmeasured")
        } else {
            ui::human_bytes(app.estimate.allocated)
        };
        let protected = if app.protected {
            format!(" {}", pal.yellow("[protected]"))
        } else {
            String::new()
        };
        let name_styled = if app.protected { pal.dim(&name) } else { name };
        println!(
            "{name_styled}\t{}\t{size}\t{}{protected}",
            pal.dim(&id),
            sanitize_terminal(&app.path.to_string_lossy())
        );
    }
    for err in errors {
        eprintln!("{err}");
    }
}

pub(super) fn emit_status(msg: &str, as_json: bool, status: RunStatusKind) {
    report::emit_status(
        CommandKind::Uninstall,
        &[Scope::Uninstall],
        msg,
        as_json,
        status,
    );
}
