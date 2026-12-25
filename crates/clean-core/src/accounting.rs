//! Logical vs. allocated byte accounting, hardlink deduplication, and
//! per-filesystem / APFS-container observed free-space deltas.
//!
//! Deliberately avoids `space::total_free()` (cross-volume sum) and
//! `space::dir_size()` (apparent length only).

use crate::plan::ActionId;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;

/// Caveat attached to every observed filesystem free-space delta.
pub const FREE_DELTA_CAVEAT: &str =
    "observed free-space delta can include concurrent writes, snapshots, or Trash moves";

/// Size estimate attached to a planned action and collected during traversal.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SizeEstimate {
    /// Sum of unique `st_size` values (apparent/logical size).
    pub logical: u64,
    /// Sum of unique `st_blocks * 512` values (actual block allocation).
    pub allocated: u64,
    /// Number of filesystem entries counted (each hardlink entry is counted).
    pub files: u64,
    /// Number of entries with `nlink > 1` (deleting one link may not free blocks).
    pub shared_links: u64,
    /// True when at least one stat failed or a probe was incomplete.
    pub unknown: bool,
}

impl SizeEstimate {
    /// Mark this estimate as incomplete/unknown.
    pub const fn mark_unknown(&mut self) {
        self.unknown = true;
    }

    /// Combine two non-overlapping estimates (does not deduplicate shared inodes
    /// across separate estimates; use [`InodeLedger`] when walking).
    pub const fn saturating_add(self, other: Self) -> Self {
        Self {
            logical: self.logical.saturating_add(other.logical),
            allocated: self.allocated.saturating_add(other.allocated),
            files: self.files.saturating_add(other.files),
            shared_links: self.shared_links.saturating_add(other.shared_links),
            unknown: self.unknown || other.unknown,
        }
    }
}

/// Deduplicates hardlinked `(dev, ino)` pairs within a plan while tracking
/// entries whose `nlink > 1`. Single-link entries (`nlink == 1`) cannot
/// collide, so they increment `unique_count` without allocating a map entry.
#[derive(Debug, Default, Clone)]
pub struct InodeLedger {
    seen_shared: HashSet<(u64, u64)>,
    unique_count: usize,
    track_shared: bool,
    shared: Vec<(u64, u64, u64, u64)>,
}

impl InodeLedger {
    pub fn new() -> Self {
        Self {
            seen_shared: HashSet::new(),
            unique_count: 0,
            track_shared: false,
            shared: Vec::new(),
        }
    }

    /// Create a ledger that records per-inode byte counts for [`reconcile_links`].
    pub(crate) fn new_tracking_shared() -> Self {
        Self {
            seen_shared: HashSet::new(),
            unique_count: 0,
            track_shared: true,
            shared: Vec::new(),
        }
    }

    /// Record a single entry's stat values into `estimate`.
    ///
    /// - `files` increments for every entry.
    /// - `shared_links` increments whenever `nlink > 1`.
    /// - `logical` and `allocated` are added once per unique `(dev, ino)` pair.
    pub fn record_entry(
        &mut self,
        estimate: &mut SizeEstimate,
        dev: u64,
        ino: u64,
        logical_bytes: u64,
        allocated_bytes: u64,
        nlink: u64,
    ) {
        estimate.files = estimate.files.saturating_add(1);
        if nlink > 1 {
            estimate.shared_links = estimate.shared_links.saturating_add(1);
            if !self.seen_shared.insert((dev, ino)) {
                return;
            }
            if self.track_shared {
                self.shared.push((dev, ino, logical_bytes, allocated_bytes));
            }
        }
        self.unique_count = self.unique_count.saturating_add(1);
        estimate.logical = estimate.logical.saturating_add(logical_bytes);
        estimate.allocated = estimate.allocated.saturating_add(allocated_bytes);
    }

    pub fn unique_inodes(&self) -> usize {
        self.unique_count
    }
}

/// Pool identifier used to prevent double-counting volumes that share storage.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(tag = "pool", rename_all = "kebab-case")]
pub enum VolumeKey {
    /// macOS APFS container UUID/reference shared by multiple APFS volumes.
    ApfsContainer { id: String },
    /// Linux / non-APFS filesystem device ID (`st_dev`).
    Device { dev: u64 },
}

/// A point-in-time free-space observation for one volume or container.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VolumeSample {
    pub key: VolumeKey,
    pub mount_point: PathBuf,
    pub available_bytes: u64,
    pub total_bytes: u64,
}

/// Signed free-space delta for a single filesystem or APFS container.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VolumeDelta {
    pub key: VolumeKey,
    pub mount_point: PathBuf,
    pub available_before: u64,
    pub available_after: u64,
    /// Signed byte delta (`after - before`); negative values are preserved.
    pub delta_bytes: i128,
    pub caveat: String,
}

/// Compute per-filesystem / per-APFS-container deltas without summing across volumes.
///
/// If multiple samples share the same [`VolumeKey`] (such as APFS volumes inside
/// one container), only the first sample per key is kept so free space is never
/// double-counted.
pub fn compute_volume_deltas(before: &[VolumeSample], after: &[VolumeSample]) -> Vec<VolumeDelta> {
    let mut before_by_key: BTreeMap<&VolumeKey, &VolumeSample> = BTreeMap::new();
    for sample in before {
        before_by_key.entry(&sample.key).or_insert(sample);
    }
    let mut after_by_key: BTreeMap<&VolumeKey, &VolumeSample> = BTreeMap::new();
    for sample in after {
        after_by_key.entry(&sample.key).or_insert(sample);
    }

    let mut deltas = Vec::new();
    for (key, b) in before_by_key {
        if let Some(a) = after_by_key.get(key) {
            let delta = i128::from(a.available_bytes) - i128::from(b.available_bytes);
            deltas.push(VolumeDelta {
                key: key.clone(),
                mount_point: b.mount_point.clone(),
                available_before: b.available_bytes,
                available_after: a.available_bytes,
                delta_bytes: delta,
                caveat: FREE_DELTA_CAVEAT.to_string(),
            });
        }
    }
    deltas
}

/// Bytes reported directly by an owner command (kept separate from native removals).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwnerReportedBytes {
    pub action_id: ActionId,
    pub reported_bytes: Option<u64>,
    pub detail: String,
}

/// Complete accounting separation for a cleanup run.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountingSummary {
    pub planned: SizeEstimate,
    pub removed_logical: u64,
    pub removed_allocated: u64,
    pub removed_files: u64,
    pub removed_shared_links: u64,
    /// Trash moves are tracked separately and never counted as freed bytes.
    pub trashed_logical: u64,
    pub trashed_allocated: u64,
    pub trashed_files: u64,
    pub unlinked_count: u64,
    pub owner_reported: Vec<OwnerReportedBytes>,
    pub observed_deltas: Vec<VolumeDelta>,
}
mod reconcile;
mod volume;

pub use reconcile::summarize_run;
#[doc(hidden)]
pub use reconcile::{reconcile_links, reconcile_outcomes};
pub use volume::{
    parse_apfs_container_plist, probe_apfs_containers, probe_statvfs, sample_plan_volumes,
    sample_volume,
};

#[cfg(test)]
mod tests;
