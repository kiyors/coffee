//! Accurate directory analysis with `scan_status` and allocated-byte accounting.

use serde::Serialize;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

/// Hard recursion guard so pathological directory trees cannot overflow the stack.
pub const MAX_SCAN_DEPTH: usize = 128;

/// Completeness of a directory or entry measurement.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ScanStatus {
    Complete,
    Partial,
    Unavailable,
}

impl ScanStatus {
    fn merge(&mut self, other: Self) {
        if other != Self::Complete {
            *self = Self::Partial;
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Complete => "complete",
            Self::Partial => "partial",
            Self::Unavailable => "unavailable",
        }
    }
}

/// One immediate child entry in an [`AnalysisReport`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AnalysisEntry {
    pub scan_status: ScanStatus,
    pub name: String,
    pub path: PathBuf,
    /// Allocated bytes on disk (`blocks * 512` on Unix; apparent size elsewhere).
    pub size: u64,
    /// Apparent logical file size sum (hardlinks counted once per entry).
    pub apparent: u64,
    pub is_dir: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_access: Option<String>,
}

/// Complete JSON-serializable analysis result for one directory or overview.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AnalysisReport {
    pub scan_status: ScanStatus,
    pub path: PathBuf,
    pub overview: bool,
    pub entries: Vec<AnalysisEntry>,
    pub total_size: u64,
    pub total_files: u64,
    pub duration_ms: u64,
}

#[derive(Default)]
struct Accum {
    allocated: u64,
    apparent: u64,
    files: u64,
    status: Option<ScanStatus>,
    links: HashSet<(u64, u64)>,
}

impl Accum {
    fn mark_partial(&mut self) {
        self.status = Some(ScanStatus::Partial);
    }

    fn status(&self) -> ScanStatus {
        self.status.unwrap_or(ScanStatus::Complete)
    }

    fn record_meta(&mut self, meta: &std::fs::Metadata) {
        self.files = self.files.saturating_add(1);
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let allocated = meta.blocks().saturating_mul(512);
            if meta.nlink() > 1 && !self.links.insert((meta.dev(), meta.ino())) {
                return;
            }
            self.allocated = self.allocated.saturating_add(allocated);
            self.apparent = self.apparent.saturating_add(meta.len());
        }
        #[cfg(not(unix))]
        {
            self.allocated = self.allocated.saturating_add(meta.len());
            self.apparent = self.apparent.saturating_add(meta.len());
        }
    }
}

fn display_dir(path: &Path) -> &Path {
    path.parent().unwrap_or(path)
}

#[allow(clippy::too_many_arguments)]
fn measure_tree(
    path: &Path,
    depth: usize,
    stay_on_dev: Option<u64>,
    acc: &mut Accum,
    running_files: &mut u64,
    running_bytes: &mut u64,
    on_progress: &mut dyn FnMut(u64, u64, &Path),
) {
    if depth >= MAX_SCAN_DEPTH {
        acc.mark_partial();
        return;
    }
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        acc.mark_partial();
        return;
    };
    if let Some(root_dev) = stay_on_dev {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if meta.dev() != root_dev {
                return;
            }
        }
        #[cfg(not(unix))]
        let _ = root_dev;
    }
    if meta.file_type().is_symlink() || !meta.is_dir() {
        let prev = acc.allocated;
        acc.record_meta(&meta);
        *running_bytes = running_bytes.saturating_add(acc.allocated.saturating_sub(prev));
        *running_files = running_files.saturating_add(1);
        if (*running_files).is_multiple_of(128) {
            on_progress(*running_files, *running_bytes, display_dir(path));
        }
        return;
    }
    if depth <= 4 {
        on_progress(*running_files, *running_bytes, path);
    }
    let Ok(entries) = std::fs::read_dir(path) else {
        acc.mark_partial();
        return;
    };
    for entry in entries {
        match entry {
            Ok(ent) => measure_tree(
                &ent.path(),
                depth + 1,
                stay_on_dev,
                acc,
                running_files,
                running_bytes,
                on_progress,
            ),
            Err(_) => acc.mark_partial(),
        }
    }
}

fn format_iso8601(time: SystemTime) -> Option<String> {
    let secs = time.duration_since(UNIX_EPOCH).ok()?.as_secs();
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let hour = rem / 3600;
    let min = (rem % 3600) / 60;
    let sec = rem % 60;
    // Howard Hinnant's civil-from-days algorithm (public domain).
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    Some(format!(
        "{year:04}-{m:02}-{d:02}T{hour:02}:{min:02}:{sec:02}Z"
    ))
}

fn measure_entry(
    path: PathBuf,
    name: String,
    stay_on_dev: Option<u64>,
    running_files: &mut u64,
    running_bytes: &mut u64,
    on_progress: &mut dyn FnMut(u64, u64, &Path),
) -> (AnalysisEntry, u64) {
    on_progress(*running_files, *running_bytes, &path);
    let Ok(meta) = std::fs::symlink_metadata(&path) else {
        return (
            AnalysisEntry {
                scan_status: ScanStatus::Unavailable,
                name,
                path,
                size: 0,
                apparent: 0,
                is_dir: false,
                last_access: None,
            },
            0,
        );
    };
    let is_dir = meta.is_dir() && !meta.file_type().is_symlink();
    let last_access = if is_dir {
        None
    } else {
        meta.accessed().ok().and_then(format_iso8601)
    };
    let mut acc = Accum::default();
    if is_dir {
        if let Ok(read) = std::fs::read_dir(&path) {
            for child in read {
                match child {
                    Ok(ent) => measure_tree(
                        &ent.path(),
                        1,
                        stay_on_dev,
                        &mut acc,
                        running_files,
                        running_bytes,
                        on_progress,
                    ),
                    Err(_) => acc.mark_partial(),
                }
            }
        } else {
            return (
                AnalysisEntry {
                    scan_status: ScanStatus::Unavailable,
                    name,
                    path,
                    size: 0,
                    apparent: 0,
                    is_dir: true,
                    last_access: None,
                },
                0,
            );
        }
    } else {
        acc.record_meta(&meta);
        *running_bytes = running_bytes.saturating_add(acc.allocated);
        *running_files = running_files.saturating_add(1);
    }
    let files = acc.files;
    (
        AnalysisEntry {
            scan_status: acc.status(),
            name,
            path,
            size: acc.allocated,
            apparent: acc.apparent,
            is_dir,
            last_access,
        },
        files,
    )
}

fn sort_entries(entries: &mut [AnalysisEntry]) {
    entries.sort_by(|a, b| b.size.cmp(&a.size).then_with(|| a.name.cmp(&b.name)));
}

/// Analyze immediate children of `path`, reporting allocated bytes and `scan_status`.
pub fn scan_dir(path: &Path) -> AnalysisReport {
    let mut noop = |_: u64, _: u64, _: &Path| {};
    scan_dir_with_progress(path, &mut noop)
}

/// Like [`scan_dir`], invoking `on_progress(files_seen, bytes_seen, active_dir)` during traversal.
pub fn scan_dir_with_progress(
    path: &Path,
    on_progress: &mut dyn FnMut(u64, u64, &Path),
) -> AnalysisReport {
    let start = Instant::now();
    let read = match std::fs::read_dir(path) {
        Ok(read) => read,
        Err(_) => {
            return AnalysisReport {
                scan_status: ScanStatus::Unavailable,
                path: path.to_path_buf(),
                overview: false,
                entries: Vec::new(),
                total_size: 0,
                total_files: 0,
                duration_ms: start.elapsed().as_millis() as u64,
            };
        }
    };

    let mut scan_status = ScanStatus::Complete;
    let mut entries = Vec::new();
    let mut total_size = 0u64;
    let mut total_files = 0u64;
    let mut running_files = 0u64;
    let mut running_bytes = 0u64;

    for item in read {
        let Ok(ent) = item else {
            scan_status.merge(ScanStatus::Partial);
            continue;
        };
        let child_path = ent.path();
        let name = ent.file_name().to_string_lossy().into_owned();
        let (entry, files) = measure_entry(
            child_path,
            name,
            None,
            &mut running_files,
            &mut running_bytes,
            on_progress,
        );
        scan_status.merge(entry.scan_status);
        total_size = total_size.saturating_add(entry.size);
        total_files = total_files.saturating_add(files);
        entries.push(entry);
    }
    sort_entries(&mut entries);

    AnalysisReport {
        scan_status,
        path: path.to_path_buf(),
        overview: false,
        entries,
        total_size,
        total_files,
        duration_ms: start.elapsed().as_millis() as u64,
    }
}

/// Candidate top-level directories for the machine-wide overview (external drives skipped).
pub fn overview_roots(home: &Path) -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    #[cfg(target_os = "macos")]
    {
        for rel in [
            "Library",
            "Downloads",
            "Documents",
            "Desktop",
            "Developer",
            "Movies",
            "Pictures",
            "Music",
            ".cache",
            ".local",
            ".cargo",
            ".npm",
            ".t3",
        ] {
            candidates.push(home.join(rel));
        }
        candidates.push(PathBuf::from("/Applications"));
        candidates.push(PathBuf::from("/nix/store"));
        candidates.push(PathBuf::from("/private/tmp"));
    }
    #[cfg(not(target_os = "macos"))]
    {
        for rel in [
            "Downloads",
            "Documents",
            "Desktop",
            "Videos",
            "Pictures",
            "Music",
            ".cache",
            ".local",
            ".cargo",
            ".npm",
            ".t3",
        ] {
            candidates.push(home.join(rel));
        }
        candidates.push(PathBuf::from("/nix/store"));
        candidates.push(PathBuf::from("/tmp"));
    }
    let mut seen = HashSet::new();
    candidates
        .into_iter()
        .filter(|p| p.is_dir())
        .filter(|p| {
            let key = std::fs::canonicalize(p).unwrap_or_else(|_| p.clone());
            seen.insert(key)
        })
        .collect()
}

/// Scan a machine-wide overview without crossing into mounted external drives.
pub fn scan_overview(home: &Path) -> AnalysisReport {
    let mut noop = |_: u64, _: u64, _: &Path| {};
    scan_overview_with_progress(home, &mut noop)
}

/// Like [`scan_overview`], invoking `on_progress(files_seen, bytes_seen, active_dir)` during traversal.
pub fn scan_overview_with_progress(
    home: &Path,
    on_progress: &mut dyn FnMut(u64, u64, &Path),
) -> AnalysisReport {
    let start = Instant::now();
    let roots = overview_roots(home);
    let mut scan_status = ScanStatus::Complete;
    let mut entries = Vec::new();
    let mut total_size = 0u64;
    let mut total_files = 0u64;
    let mut running_files = 0u64;
    let mut running_bytes = 0u64;

    for root in roots {
        #[cfg(unix)]
        let stay_on_dev = {
            use std::os::unix::fs::MetadataExt;
            std::fs::symlink_metadata(&root).ok().map(|m| m.dev())
        };
        #[cfg(not(unix))]
        let stay_on_dev = None;

        let name = if let Ok(rel) = root.strip_prefix(home) {
            format!("~/{}", rel.display())
        } else {
            root.display().to_string()
        };
        let (entry, files) = measure_entry(
            root,
            name,
            stay_on_dev,
            &mut running_files,
            &mut running_bytes,
            on_progress,
        );
        scan_status.merge(entry.scan_status);
        total_size = total_size.saturating_add(entry.size);
        total_files = total_files.saturating_add(files);
        entries.push(entry);
    }
    sort_entries(&mut entries);

    AnalysisReport {
        scan_status,
        path: home.to_path_buf(),
        overview: true,
        entries,
        total_size,
        total_files,
        duration_ms: start.elapsed().as_millis() as u64,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("coffee-space-scan-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create scratch");
        dir
    }

    #[test]
    fn scan_dir_sorts_entries_dedups_hardlinks_and_skips_symlinks() {
        let dir = scratch("basic");
        fs::create_dir_all(dir.join("big")).unwrap();
        let f = dir.join("big/data");
        fs::write(&f, vec![1u8; 8192]).unwrap();
        #[cfg(unix)]
        fs::hard_link(&f, dir.join("big/hardlink")).unwrap();
        fs::write(dir.join("small.txt"), vec![2u8; 512]).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(dir.join("big"), dir.join("link")).unwrap();

        let report = scan_dir(&dir);
        assert_eq!(report.scan_status, ScanStatus::Complete);
        assert!(!report.overview);
        assert_eq!(report.entries.len(), 3);
        assert_eq!(report.entries[0].name, "big");
        assert!(report.entries[0].is_dir);
        assert_eq!(report.entries[0].apparent, 8192);
        let link = report.entries.iter().find(|e| e.name == "link").unwrap();
        assert!(!link.is_dir);
        let small = report
            .entries
            .iter()
            .find(|e| e.name == "small.txt")
            .unwrap();
        assert!(small.last_access.is_some());

        let json = serde_json::to_value(&report).expect("serialize");
        assert_eq!(json["scan_status"], "complete");
        assert_eq!(json["overview"], false);
        assert!(json["entries"].is_array());
        assert!(json["duration_ms"].is_u64());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn scan_dir_reports_unavailable_for_missing_path() {
        let report = scan_dir(Path::new("/definitely/missing-coffee-space-dir"));
        assert_eq!(report.scan_status, ScanStatus::Unavailable);
        assert!(report.entries.is_empty());
        assert_eq!(report.total_size, 0);
    }

    #[test]
    fn format_iso8601_formats_epoch_and_modern_date() {
        assert_eq!(
            format_iso8601(UNIX_EPOCH).as_deref(),
            Some("1970-01-01T00:00:00Z")
        );
        let ts = UNIX_EPOCH + std::time::Duration::from_secs(1_767_000_000);
        let s = format_iso8601(ts).unwrap();
        assert!(s.ends_with('Z') && s.len() == 20, "{s}");
    }
}
