//! Compatibility shim kept for `crates/doctor/src/system.rs`.
//!
//! Uses native `scopes::tmp` classification and `lstat` allocated bytes rather
//! than `space::dir_size`.

pub use crate::scopes::tmp::{is_junk, is_protected, DEFAULT_MIN_AGE};
use std::path::{Path, PathBuf};

/// Read-only listing of known junk entries in `dir` older than `min_age` seconds.
pub fn scan(dir: &Path, min_age: u64) -> Vec<PathBuf> {
    crate::scopes::tmp::scan_readonly(dir, min_age)
}

/// Allocated byte sum for `paths` using `lstat` (deduplicated by `(dev, ino)`).
pub fn total_size(paths: &[PathBuf]) -> u64 {
    let mut ledger = crate::accounting::InodeLedger::new();
    let mut est = crate::accounting::SizeEstimate::default();
    for path in paths {
        if let Ok(stat) = crate::safety::path::capture_identity(path) {
            if stat.is_dir() && !stat.is_symlink() {
                if let (Some(parent), Some(name)) = (path.parent(), path.file_name()) {
                    if let Ok((_, _, sub)) = crate::safety::path::inspect_with_ledger(
                        parent,
                        Path::new(name),
                        &mut ledger,
                    ) {
                        est = est.saturating_add(sub);
                    } else {
                        est.mark_unknown();
                    }
                }
            } else {
                ledger.record_entry(
                    &mut est,
                    stat.identity.dev,
                    stat.identity.ino,
                    stat.identity.size,
                    stat.allocated_bytes(),
                    stat.nlink,
                );
            }
        }
    }
    est.allocated
}
