//! Safe Trash sink wrapper used by the interactive `coffee analyze` explorer.
//!
//! Enforces `clean_core`'s full safety boundary before every Trash move:
//! - Hard denylist (lexical + physical paths, system roots, `$HOME`, `~/.ssh`, etc.)
//! - Cloud-synced paths (`is_cloud_path` / `is_cloud_path_physical`)
//! - User `[clean].whitelist` (fail-closed if `config.toml` cannot be parsed)
//! - Ownership (`uid == current_uid()`) and cloud dataless placeholder check
//! - Symlink refusal (never follows or removes symlink targets from explorer)
//! - Key material / credential filenames (`.env`, SSH keys, `*.pem`, etc.)
//! - Git/Hg/SVN repositories (never blindly Trashes a directory containing a repo)
//! - Active process holders via `LiveProcessProbe` (fail-closed on unreadable PIDs)
//! - Collision-safe, same-volume atomic Trash rename (never permanently deletes)

use clean_core::config::load_optional;
use clean_core::safety::deny::{DenyContext, Denylist};
use clean_core::safety::is_key_material_name;
use clean_core::safety::path::{capture_identity, current_uid, path_case_sensitive};
use clean_core::safety::process::{LiveProcessProbe, ProcessProbe};
use clean_core::safety::trash::{move_to_trash_beneath, resolve_user_trash_dir, TrashOptions};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// Maximum depth when scanning a candidate directory for nested VCS roots or key material.
const MAX_SENSITIVE_SCAN_DEPTH: usize = 16;

/// Maximum directory entries inspected during the pre-Trash sensitive-file scan.
const MAX_SENSITIVE_SCAN_ENTRIES: usize = 8_192;

/// Result of attempting to move one entry to Trash.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrashAttempt {
    Moved { allocated: u64 },
    Refused(String),
}

/// Result of running pre-confirmation safety checks on a batch of targets.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SafetyBatch {
    pub allowed: Vec<PathBuf>,
    pub blocked: Vec<(PathBuf, String)>,
}

/// Pre-check a set of selected paths before displaying the confirmation prompt.
/// Captures a single process snapshot for the batch so multi-select stays fast.
pub fn preflight_targets(targets: &[PathBuf], home: &Path) -> SafetyBatch {
    let cfg_path = clean_core::config::default_config_path().ok();
    let mut probe = LiveProcessProbe::default();
    let snap = probe.snapshot(true);
    let mut batch = SafetyBatch::default();
    for target in targets {
        match check_target_safety_with_snapshot(target, home, cfg_path.as_deref(), snap.as_ref()) {
            Ok(()) => batch.allowed.push(target.clone()),
            Err(reason) => batch.blocked.push((target.clone(), reason)),
        }
    }
    batch
}

/// Move `target` into the user's Trash after re-running all safety checks with a fresh probe.
pub fn move_to_trash(target: &Path, home: &Path) -> TrashAttempt {
    let trash_dir = resolve_user_trash_dir(home);
    let cfg_path = clean_core::config::default_config_path().ok();
    let mut probe = LiveProcessProbe::default();
    move_to_trash_with_probe(target, home, &trash_dir, cfg_path.as_deref(), &mut probe)
}

/// Testable core accepting an explicit Trash directory, config path, and process probe.
pub fn move_to_trash_with_probe(
    target: &Path,
    home: &Path,
    trash_dir: &Path,
    config_path: Option<&Path>,
    probe: &mut dyn ProcessProbe,
) -> TrashAttempt {
    if let Err(reason) = check_target_safety(target, home, config_path, probe) {
        return TrashAttempt::Refused(reason);
    }

    let Some(parent) = target.parent() else {
        return TrashAttempt::Refused("cannot move filesystem root to Trash".into());
    };
    let Some(leaf) = target.file_name() else {
        return TrashAttempt::Refused("cannot move unnamed path to Trash".into());
    };
    let Ok(parent_stat) = capture_identity(parent) else {
        return TrashAttempt::Refused("cannot inspect parent directory".into());
    };
    let Ok(target_stat) = capture_identity(target) else {
        return TrashAttempt::Refused("cannot inspect target entry".into());
    };

    let opts = TrashOptions {
        expected_root: Some(parent_stat.identity),
        expected_target: target_stat.identity,
        expected_uid: current_uid(),
        reject_symlink_target: true,
        measure_size: true,
        now: SystemTime::now(),
    };
    match move_to_trash_beneath(parent, Path::new(leaf), trash_dir, &opts) {
        Ok(receipt) => TrashAttempt::Moved {
            allocated: receipt.estimate.allocated,
        },
        Err(err) => TrashAttempt::Refused(err.message),
    }
}

fn check_target_safety(
    target: &Path,
    home: &Path,
    config_path: Option<&Path>,
    probe: &mut dyn ProcessProbe,
) -> Result<(), String> {
    let snap = probe.snapshot(true);
    check_target_safety_with_snapshot(target, home, config_path, snap.as_ref())
}

fn check_target_safety_with_snapshot(
    target: &Path,
    home: &Path,
    config_path: Option<&Path>,
    snap: Result<
        &clean_core::safety::process::ProcessSnapshot,
        &clean_core::safety::process::ProcessProbeError,
    >,
) -> Result<(), String> {
    let Some(parent) = target.parent() else {
        return Err("cannot move filesystem root to Trash".into());
    };
    let Some(leaf) = target.file_name() else {
        return Err("cannot move unnamed path to Trash".into());
    };

    let target_stat =
        capture_identity(target).map_err(|_| "cannot inspect target entry".to_string())?;
    if target_stat.is_symlink() {
        return Err("refused to move symlink target from explorer".into());
    }

    let denylist = Denylist::for_home(home);
    let deny_ctx = DenyContext::default();
    if let Some(hit) = denylist.check(target, deny_ctx) {
        return Err(format!("protected path: {hit}"));
    }
    if denylist.is_cloud_path(target) {
        return Err("cloud-synced path kept safe".into());
    }

    let physical_opt = std::fs::canonicalize(parent).ok().map(|p| p.join(leaf));
    if let Some(ref physical) = physical_opt {
        if let Some(hit) = denylist.check(physical, deny_ctx) {
            return Err(format!("protected path: {hit}"));
        }
        if denylist.is_cloud_path_physical(physical) {
            return Err("cloud-synced path kept safe".into());
        }
        if let Some(cfg_path) = config_path {
            check_whitelist(target, Some(physical), parent, cfg_path, home)?;
        }
    } else if let Some(cfg_path) = config_path {
        check_whitelist(target, None, parent, cfg_path, home)?;
    }

    if target_stat.uid != current_uid() {
        return Err(format!(
            "owned by uid {} (expected {})",
            target_stat.uid,
            current_uid()
        ));
    }
    if target_stat.is_dataless() {
        return Err("cloud dataless placeholder kept safe".into());
    }

    if is_key_material_name(leaf) {
        return Err("credential, key material, or repository metadata kept safe".into());
    }
    if target_stat.is_dir() {
        let mut visited = 0usize;
        if let Some(reason) = scan_sensitive_descendants(target, 0, &mut visited) {
            return Err(reason);
        }
    }

    let snap = snap.map_err(|err| format!("process check failed closed: {err}"))?;
    if !snap.unreadable_pids().is_empty() {
        return Err("process inventory incomplete; close busy apps and retry".into());
    }
    let holders = match physical_opt {
        Some(ref physical) if physical != target => snap.holders_for_paths(&[target, physical]),
        _ => snap.holders_for_path(target),
    };
    if !holders.is_empty() {
        let summary = holders
            .iter()
            .take(3)
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(", ");
        return Err(format!("in use by active process: {summary}"));
    }

    Ok(())
}

fn check_whitelist(
    lexical: &Path,
    physical: Option<&Path>,
    parent: &Path,
    cfg_path: &Path,
    home: &Path,
) -> Result<(), String> {
    let snap = load_optional(cfg_path, home)
        .map_err(|err| format!("cannot verify whitelist: {}", err.message))?;
    let case_sensitive = path_case_sensitive(parent);
    if let Some(hit) = snap.whitelist.check(lexical, case_sensitive) {
        return Err(format!("whitelisted: {hit}"));
    }
    if let Some(phys) = physical {
        if let Some(hit) = snap.whitelist.check(phys, case_sensitive) {
            return Err(format!("whitelisted: {hit}"));
        }
    }
    Ok(())
}

fn scan_sensitive_descendants(dir: &Path, depth: usize, visited: &mut usize) -> Option<String> {
    if depth >= MAX_SENSITIVE_SCAN_DEPTH {
        return Some("directory too deep to verify safe removal".into());
    }
    let read = match std::fs::read_dir(dir) {
        Ok(read) => read,
        Err(_) => return Some("contains unreadable directory; kept safe".into()),
    };
    for item in read {
        *visited += 1;
        if *visited > MAX_SENSITIVE_SCAN_ENTRIES {
            // Stop walking large trees rather than stalling the UI; warn/refuse safely.
            return Some("too many files to verify free of repositories/keys".into());
        }
        let Ok(entry) = item else {
            return Some("contains unreadable entry; kept safe".into());
        };
        let name = entry.file_name();
        if matches!(name.to_str(), Some(".git" | ".hg" | ".svn")) {
            return Some("contains a version-control repository; kept safe".into());
        }
        if is_key_material_name(&name) {
            return Some(format!(
                "contains sensitive file `{}`; kept safe",
                name.to_string_lossy()
            ));
        }
        let path = entry.path();
        if let Ok(meta) = std::fs::symlink_metadata(&path) {
            if meta.is_dir() && !meta.file_type().is_symlink() {
                if let Some(reason) = scan_sensitive_descendants(&path, depth + 1, visited) {
                    return Some(reason);
                }
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use clean_core::safety::process::{ProcessRecord, ProcessSnapshot, StaticProcessProbe};
    use std::fs;

    #[test]
    fn move_to_trash_enforces_denylist_whitelist_vcs_keys_symlinks_and_holders() {
        let raw_base =
            std::env::temp_dir().join(format!("coffee-space-trash-{}", std::process::id()));
        let _ = fs::remove_dir_all(&raw_base);
        fs::create_dir_all(&raw_base).unwrap();
        let base = fs::canonicalize(&raw_base).unwrap();
        let home = base.join("home");
        let trash = base.join("Trash");
        let work = home.join("work");
        fs::create_dir_all(&work).unwrap();
        fs::create_dir_all(&trash).unwrap();

        let cfg = base.join("config.toml");
        fs::write(
            &cfg,
            "version = 1\n\n[clean]\nwhitelist = [\"~/work/keep.bin\"]\n",
        )
        .unwrap();

        let mut idle = StaticProcessProbe::with_snapshot(ProcessSnapshot::from_records(Vec::new()));

        // Whitelisted file is refused.
        let keep = work.join("keep.bin");
        fs::write(&keep, b"stay").unwrap();
        assert!(matches!(
            move_to_trash_with_probe(&keep, &home, &trash, Some(&cfg), &mut idle),
            TrashAttempt::Refused(msg) if msg.contains("whitelisted")
        ));
        assert!(keep.exists());

        // Home directory itself is refused by Denylist.
        assert!(matches!(
            move_to_trash_with_probe(&home, &home, &trash, Some(&cfg), &mut idle),
            TrashAttempt::Refused(msg) if msg.contains("protected path")
        ));
        assert!(home.exists());

        // Key material (.env) is refused.
        let env_file = work.join(".env");
        fs::write(&env_file, b"SECRET=1").unwrap();
        assert!(matches!(
            move_to_trash_with_probe(&env_file, &home, &trash, Some(&cfg), &mut idle),
            TrashAttempt::Refused(msg) if msg.contains("credential")
        ));
        assert!(env_file.exists());

        // Directory containing a .git repository is refused.
        let repo = work.join("repo");
        fs::create_dir_all(repo.join(".git")).unwrap();
        assert!(matches!(
            move_to_trash_with_probe(&repo, &home, &trash, Some(&cfg), &mut idle),
            TrashAttempt::Refused(msg) if msg.contains("repository")
        ));
        assert!(repo.exists());

        // Symlink target is refused.
        let link = work.join("link");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&keep, &link).unwrap();
        assert!(matches!(
            move_to_trash_with_probe(&link, &home, &trash, Some(&cfg), &mut idle),
            TrashAttempt::Refused(msg) if msg.contains("symlink")
        ));

        // File held by an active process is refused.
        let busy_file = work.join("open.db");
        fs::write(&busy_file, b"data").unwrap();
        let mut busy_probe =
            StaticProcessProbe::with_snapshot(ProcessSnapshot::from_records(vec![ProcessRecord {
                pid: 4242,
                open_fds: vec![busy_file.clone()],
                ..Default::default()
            }]));
        assert!(matches!(
            move_to_trash_with_probe(&busy_file, &home, &trash, Some(&cfg), &mut busy_probe),
            TrashAttempt::Refused(msg) if msg.contains("in use")
        ));
        assert!(busy_file.exists());

        // Incomplete process snapshot fails closed.
        let file = work.join("old.bin");
        fs::write(&file, vec![0u8; 4096]).unwrap();
        let mut incomplete =
            StaticProcessProbe::with_snapshot(ProcessSnapshot::from_records_with_unreadable(
                Vec::new(),
                vec![9999],
                std::time::Instant::now(),
            ));
        assert!(matches!(
            move_to_trash_with_probe(&file, &home, &trash, Some(&cfg), &mut incomplete),
            TrashAttempt::Refused(msg) if msg.contains("incomplete")
        ));
        assert!(file.exists());

        // Regular unblocked file moves to Trash safely.
        let moved = move_to_trash_with_probe(&file, &home, &trash, Some(&cfg), &mut idle);
        assert!(matches!(moved, TrashAttempt::Moved { .. }), "{moved:?}");
        assert!(!file.exists());
        assert!(trash.join("old.bin").exists());

        let _ = fs::remove_dir_all(&base);
    }
}
