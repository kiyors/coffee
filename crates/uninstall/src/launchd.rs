//! User LaunchAgent exact plist matching and deferred system launchd reporting.
//!
//! Rules (plan sections 8.4, 9.3, and 9.10):
//! - Reuses `purge::launchd::LaunchAgentSnapshot` for directory drift verification.
//! - User LaunchAgents under `~/Library/LaunchAgents/*.plist` are eligible for
//!   removal ONLY with an exact `Label` match (equal to the app's bundle ID or
//!   an owned embedded extension ID) OR when `Program` / `ProgramArguments[0]`
//!   resolves physically strictly inside the app bundle.
//! - Even matched user LaunchAgents pass through the family/sibling guard before
//!   removal; if blocked, they are retained and reported as second-order references.
//! - System LaunchDaemons (`/Library/LaunchDaemons`, `/System/Library/LaunchDaemons`),
//!   system LaunchAgents (`/Library/LaunchAgents`, `/System/Library/LaunchAgents`),
//!   login items, and background task management entries are DEFERRED: report-only,
//!   never mutated.

use super::inventory::InstalledApp;
use super::plist::parse_plist_file;
use clean::apps::launchd::LaunchAgentSnapshot;
use clean::plan::FileIdentity;
use clean::safety::deny::{normalize_lexical, resolve_physical_best_effort};
use clean::safety::path::capture_identity;
use std::fs;
use std::path::{Path, PathBuf};

/// One user LaunchAgent plist matched to an app being uninstalled.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatchedLaunchAgent {
    pub dir: PathBuf,
    pub relative: PathBuf,
    pub path: PathBuf,
    pub identity: FileIdentity,
    pub owner_uid: u32,
    pub label: Option<String>,
    pub match_reason: String,
}

/// Deferred system-level launchd/login/BTM reference (review-only, never mutated).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeferredReference {
    pub path: PathBuf,
    pub kind: &'static str,
    pub detail: String,
}

/// Result of inspecting user LaunchAgents and deferred system locations for an app.
#[derive(Debug, Clone)]
pub struct AppLaunchdInspection {
    pub snapshot: LaunchAgentSnapshot,
    pub user_agents: Vec<MatchedLaunchAgent>,
    pub deferred: Vec<DeferredReference>,
    pub incomplete: bool,
    pub warnings: Vec<String>,
}

/// Default deferred system launchd directories checked read-only for reporting.
pub const SYSTEM_LAUNCHD_DIRS: &[(&str, &str)] = &[
    ("/Library/LaunchAgents", "system-launch-agent"),
    ("/Library/LaunchDaemons", "system-launch-daemon"),
    ("/System/Library/LaunchAgents", "apple-launch-agent"),
    ("/System/Library/LaunchDaemons", "apple-launch-daemon"),
];

/// Inspect user LaunchAgents (and optionally system launchd dirs) for references to `app`.
pub fn inspect_app_launchd(
    home: &Path,
    app: &InstalledApp,
    user_agents_dir: Option<&Path>,
    system_dirs: &[(&Path, &'static str)],
) -> AppLaunchdInspection {
    let dir = user_agents_dir
        .map(Path::to_path_buf)
        .unwrap_or_else(|| home.join("Library/LaunchAgents"));
    let snapshot = LaunchAgentSnapshot::capture_dir(&dir);

    let mut user_agents = Vec::new();
    let mut warnings = Vec::new();
    let mut incomplete = false;

    if let Some(ref err) = snapshot.error {
        incomplete = true;
        warnings.push(err.clone());
    } else if dir.is_dir() {
        let mut paths = Vec::new();
        match fs::read_dir(&dir) {
            Ok(rd) => {
                for item in rd {
                    match item {
                        Ok(entry) => {
                            let path = entry.path();
                            if path.extension().and_then(|e| e.to_str()) == Some("plist") {
                                paths.push(path);
                            }
                        }
                        Err(err) => {
                            incomplete = true;
                            warnings.push(format!(
                                "coffee: failed to enumerate LaunchAgents dir `{}`: {err}",
                                dir.display()
                            ));
                        }
                    }
                }
            }
            Err(err) => {
                incomplete = true;
                warnings.push(format!(
                    "coffee: failed to read LaunchAgents dir `{}`: {err}",
                    dir.display()
                ));
            }
        }
        paths.sort();

        for plist_path in paths {
            if let Ok(stat) = capture_identity(&plist_path) {
                if stat.is_symlink() || !stat.is_file() {
                    continue;
                }
                if let Some((label, reason)) = match_plist_to_app(&plist_path, app) {
                    if let Ok(rel) = plist_path.strip_prefix(&dir) {
                        user_agents.push(MatchedLaunchAgent {
                            dir: dir.clone(),
                            relative: rel.to_path_buf(),
                            path: plist_path,
                            identity: stat.identity,
                            owner_uid: stat.uid,
                            label,
                            match_reason: reason,
                        });
                    }
                }
            }
        }
    }

    let mut deferred = Vec::new();
    for &(sys_dir, kind) in system_dirs {
        let Ok(rd) = fs::read_dir(sys_dir) else {
            continue;
        };
        let mut paths: Vec<PathBuf> = rd
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("plist"))
            .collect();
        paths.sort();
        for plist_path in paths {
            if let Some((_, reason)) = match_plist_to_app(&plist_path, app) {
                deferred.push(DeferredReference {
                    path: plist_path,
                    kind,
                    detail: format!("{reason}; deferred for manual/administrator review"),
                });
            }
        }
    }

    // Note embedded login items inside the bundle are removed with the bundle itself;
    // external BTM / login item registrations are deferred and review-only.
    let btm_dir = home.join("Library/Application Support/com.apple.backgroundtaskmanagementagent");
    if btm_dir.exists() {
        // Never mutate or parse opaque BTM database directly; note only if user has LaunchAgents/daemons.
        if !deferred.is_empty() {
            warnings.push(
                "coffee: login items and Background Task Management entries are deferred; review System Settings -> Login Items after uninstall".to_string(),
            );
        }
    }

    AppLaunchdInspection {
        snapshot,
        user_agents,
        deferred,
        incomplete,
        warnings,
    }
}

/// Strictly match a LaunchAgent/LaunchDaemon plist to `app`:
/// 1. Exact `Label` match against `app.owned_bundle_ids()`.
/// 2. Exact `Program` or `ProgramArguments[0]` path strictly inside `app.physical_path`
///    (or `app.path`).
pub fn match_plist_to_app(
    plist_path: &Path,
    app: &InstalledApp,
) -> Option<(Option<String>, String)> {
    let plist = parse_plist_file(plist_path).ok()?;
    let label = plist.get_str("Label").map(str::to_string);
    let owned_ids = app.owned_bundle_ids();

    if let Some(ref lbl) = label {
        if owned_ids.iter().any(|id| id == lbl) {
            return Some((
                label.clone(),
                format!("exact LaunchAgent Label match `{lbl}`"),
            ));
        }
    }

    let app_lex = normalize_lexical(&app.path);
    let app_phys = normalize_lexical(&app.physical_path);

    let mut exe_candidates = Vec::new();
    if let Some(prog) = plist.get_str("Program") {
        exe_candidates.push(prog);
    }
    if let Some(args) = plist.get_string_array("ProgramArguments") {
        if let Some(first) = args.first() {
            exe_candidates.push(*first);
        }
    }

    for raw in exe_candidates {
        let p = Path::new(raw);
        if !p.is_absolute() {
            continue;
        }
        let lex = normalize_lexical(p);
        let phys = resolve_physical_best_effort(&lex);
        let inside_lex = lex != app_lex && lex.starts_with(&app_lex);
        let inside_phys = phys != app_phys && phys.starts_with(&app_phys);
        if inside_lex || inside_phys {
            return Some((
                label,
                format!("exact LaunchAgent executable path `{raw}` inside app bundle"),
            ));
        }
    }

    None
}
