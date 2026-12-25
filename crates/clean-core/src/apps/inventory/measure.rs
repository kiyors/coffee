use super::*;
use crate::safety::path::{open_dir_at_nofollow, read_dir_entries};
use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::os::fd::{AsFd, BorrowedFd};

/// Measure a directory tree without following symlinks, deduplicating hardlinks
/// and guarding against directory cycles.
///
/// Marks `estimate.unknown = true` on any permission failure (such as Full Disk
/// Access denial) or unreadable directory instead of aborting discovery.
pub fn measure_dir_fda_safe(dir: &Path) -> SizeEstimate {
    let mut estimate = SizeEstimate::default();
    let mut ledger = InodeLedger::new();
    let mut seen_dirs = BTreeSet::new();
    let Ok(root_fd) = open_root_no_follow(dir) else {
        estimate.mark_unknown();
        return estimate;
    };
    let Ok(root_stat) = fstat_fd(root_fd.as_fd(), dir) else {
        estimate.mark_unknown();
        return estimate;
    };
    seen_dirs.insert((root_stat.identity.dev, root_stat.identity.ino));
    measure_fd_recursive(
        root_fd.as_fd(),
        dir,
        root_stat.identity.dev,
        &mut ledger,
        &mut estimate,
        &mut seen_dirs,
    );
    estimate
}

fn measure_fd_recursive(
    dir_fd: BorrowedFd<'_>,
    dir: &Path,
    expected_dev: u64,
    ledger: &mut InodeLedger,
    estimate: &mut SizeEstimate,
    seen_dirs: &mut BTreeSet<(u64, u64)>,
) {
    let Ok(entries) = read_dir_entries(dir_fd, dir) else {
        estimate.mark_unknown();
        return;
    };
    for c_name in entries {
        let name = OsStr::from_bytes(c_name.as_bytes());
        let child_path = dir.join(name);
        let Ok(stat) = fstatat_nofollow(dir_fd, &c_name, &child_path) else {
            estimate.mark_unknown();
            continue;
        };
        if stat.identity.dev != expected_dev {
            estimate.mark_unknown();
            continue;
        }
        if stat.is_dir() && !stat.is_symlink() {
            if !seen_dirs.insert((stat.identity.dev, stat.identity.ino)) {
                estimate.mark_unknown();
                continue;
            }
            let Ok(sub_fd) = open_dir_at_nofollow(dir_fd, &c_name, &child_path) else {
                estimate.mark_unknown();
                continue;
            };
            let Ok(sub_stat) = fstat_fd(sub_fd.as_fd(), &child_path) else {
                estimate.mark_unknown();
                continue;
            };
            if !stat.identity.matches_node(&sub_stat.identity) {
                estimate.mark_unknown();
                continue;
            }
            measure_fd_recursive(
                sub_fd.as_fd(),
                &child_path,
                expected_dev,
                ledger,
                estimate,
                seen_dirs,
            );
        } else {
            ledger.record_entry(
                estimate,
                stat.identity.dev,
                stat.identity.ino,
                stat.identity.size,
                stat.allocated_bytes(),
                stat.nlink,
            );
        }
    }
}

/// Measure an app's Library container with Full Disk Access fail-closed handling.
/// Returns `SizeEstimate { unknown: true, .. }` when permission is denied or unreadable.
pub fn measure_container_fda_safe(path: &Path) -> SizeEstimate {
    measure_dir_fda_safe(path)
}

/// Returns true for macOS item-replacement or temporary staging directory names.
pub fn is_item_replacement_or_temp_name(name: &str) -> bool {
    name == ".DocumentRevisions-V100"
        || name == "TemporaryItems"
        || name == "NSItemReplacement"
        || name.ends_with(".item-replacement")
        || name.starts_with("(A Document Being Saved By ")
        || name.starts_with(".tmp")
}

/// Reject network-volume paths and alternate macOS installation trees.
pub fn is_rejected_root_path(path: &Path) -> bool {
    let s = path.to_string_lossy();
    if s.starts_with("/Volumes/") && s != "/Volumes/Data" && !s.starts_with("/Volumes/Data/") {
        return true;
    }
    path.components().any(|c| {
        let seg = c.as_os_str();
        seg == "Previous System" || seg == "macOS Install Data"
    }) || s.starts_with("/net/")
}

pub(super) fn compute_snapshot_id(apps: &[InstalledApp], incomplete: bool) -> String {
    let mut hasher = Sha256::new();
    hasher.update(u64::from(incomplete).to_le_bytes());
    hasher.update(u64::try_from(apps.len()).unwrap_or(0).to_le_bytes());
    for app in apps {
        hasher.update(app.path.as_os_str().as_bytes());
        hasher.update(b"\0");
        if let Some(id) = &app.bundle_id {
            hasher.update(id.as_bytes());
        }
        hasher.update(b"\0");
        hasher.update(app.identity.dev.to_le_bytes());
        hasher.update(app.identity.ino.to_le_bytes());
        hasher.update(b"\n");
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(16);
    for byte in &digest[..8] {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    format!("inv-{hex}")
}
