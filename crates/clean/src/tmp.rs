//! Conservative cleanup of stale scratch files under `/tmp`.

use clap::Args;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};
use ui::{Colorize, Printer};

/// Default age guard: only remove `/tmp` entries older than a day.
pub const DEFAULT_MIN_AGE: u64 = 86_400;

/// Arguments for `coffee clean-tmp`.
#[derive(Debug, Args)]
pub struct TmpArgs {
    /// Preview cleanup without changing anything
    #[arg(long, default_value_t = false)]
    pub dry_run: bool,

    /// Suppress routine progress output
    #[arg(short, long, default_value_t = false)]
    pub quiet: bool,

    /// Only remove entries older than this many seconds (0 disables the guard)
    #[arg(long, default_value_t = DEFAULT_MIN_AGE)]
    pub min_age: u64,
}

const PROTECTED_PREFIXES: &[&str] = &[
    "tmux-",
    "aerospace",
    "zsh-fzf-tab",
    ".com.apple",
    "zombie-reaper",
    "system-cleanup",
    "coffee",
];

const PROTECTED_SUFFIXES: &[&str] = &[".sock"];
const PROTECTED_EXACT: &[&str] = &["powerlog"];
const JUNK_PREFIXES: &[&str] = &["nix-develop-", "nix-shell.", "chromalayer-vectors-"];
const JUNK_EXACT: &[&str] = &["dbg.rs", "msg.txt"];

/// Whether `name` must be left alone regardless of anything else.
pub fn is_protected(name: &str) -> bool {
    PROTECTED_EXACT.contains(&name)
        || PROTECTED_SUFFIXES.iter().any(|s| name.ends_with(s))
        || PROTECTED_PREFIXES.iter().any(|p| name.starts_with(p))
}

/// Whether `name` is stale clutter safe to delete. Protection always wins.
pub fn is_junk(name: &str) -> bool {
    !is_protected(name)
        && (JUNK_EXACT.contains(&name) || JUNK_PREFIXES.iter().any(|p| name.starts_with(p)))
}

fn is_old_enough(entry: &std::fs::DirEntry, cutoff: Option<SystemTime>) -> bool {
    // Underflow means `min_age` exceeds the clock epoch, so nothing is old enough.
    let Some(cutoff) = cutoff else {
        return false;
    };

    entry
        .metadata()
        .ok()
        .and_then(|meta| meta.modified().ok())
        .is_some_and(|modified| modified <= cutoff)
}

/// List deletable entries directly inside `dir`, sorted for stable output.
pub fn scan(dir: &Path, min_age: u64) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };

    let cutoff = SystemTime::now().checked_sub(Duration::from_secs(min_age));

    let mut junk: Vec<PathBuf> = entries
        .flatten()
        .filter(|entry| is_junk(&entry.file_name().to_string_lossy()))
        .filter(|entry| is_old_enough(entry, cutoff))
        .map(|entry| entry.path())
        .collect();

    junk.sort();
    junk
}

/// Total size of `paths`, ignoring anything that cannot be stat'ed.
pub fn total_size(paths: &[PathBuf]) -> u64 {
    paths.iter().map(|path| space::dir_size(path)).sum()
}

/// Outcome of a `/tmp` sweep.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct TmpStats {
    pub removed: usize,
    pub skipped: usize,
    pub failed: usize,
    pub bytes: u64,
}

impl TmpStats {
    pub fn accounted(&self) -> usize {
        self.removed + self.skipped
    }
}

/// Remove stale clutter from `/tmp`.
pub fn clean(dry_run: bool, quiet: bool, min_age: u64) -> TmpStats {
    let out = Printer::quiet(quiet);
    let mut stats = TmpStats::default();
    let tmp = Path::new("/tmp");

    if std::fs::read_dir(tmp).is_err() {
        out.failure("Failed to read /tmp");
        stats.failed += 1;
        return stats;
    }

    let measure_sizes = !quiet || dry_run;

    for path in scan(tmp, min_age) {
        let bytes = if measure_sizes {
            total_size(std::slice::from_ref(&path))
        } else {
            0
        };

        if dry_run {
            out.dry_run(format!("Would remove {}", path.display()));
            stats.skipped += 1;
            stats.bytes += bytes;
            continue;
        }

        let is_real_dir = std::fs::symlink_metadata(&path)
            .is_ok_and(|meta| !meta.file_type().is_symlink() && meta.is_dir());
        let removed = if is_real_dir {
            std::fs::remove_dir_all(&path)
        } else {
            std::fs::remove_file(&path)
        }
        .is_ok();

        if removed {
            out.ok(format!("Removed {}", path.display()));
            stats.removed += 1;
            stats.bytes += bytes;
        } else {
            stats.failed += 1;
            out.failure(format!("Failed to remove {}", path.display()));
        }
    }

    if stats.removed > 0 {
        out.line(format!(
            "  {} Cleaned {} stale /tmp item(s)",
            "✨".green(),
            stats.removed
        ));
    } else if dry_run {
        out.line(format!("  {} /tmp already clean", "✨".green()));
    }

    stats
}

/// CLI entrypoint for `coffee clean-tmp`.
pub fn run(args: &TmpArgs) -> bool {
    clean(args.dry_run, args.quiet, args.min_age).failed == 0
}

#[cfg(test)]
mod tests {
    use super::{is_junk, is_protected, scan, TmpStats};
    use std::path::PathBuf;
    use std::time::{Duration, SystemTime};

    const TWO_DAYS: u64 = 2 * 24 * 60 * 60;

    #[test]
    fn accounted_reports_one_count_for_live_runs_and_previews() {
        let live = TmpStats {
            removed: 3,
            ..Default::default()
        };
        assert_eq!(live.accounted(), 3);

        let preview = TmpStats {
            skipped: 3,
            ..Default::default()
        };
        assert_eq!(preview.accounted(), 3);

        assert_eq!(TmpStats::default().accounted(), 0);
    }

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "coffee-tmp-test-{}-{}-{name}",
            std::process::id(),
            line!()
        ));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    fn names_of(paths: &[PathBuf]) -> Vec<String> {
        paths
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect()
    }

    fn backdate(path: &std::path::Path, age: Duration) {
        let when = SystemTime::now() - age;
        std::fs::File::options()
            .write(true)
            .open(path)
            .expect("open for backdating")
            .set_modified(when)
            .expect("backdate mtime");
    }

    #[test]
    fn build_scratch_artefacts_are_junk() {
        assert!(is_junk("nix-develop-abc123"));
        assert!(is_junk("nix-shell.9f8e"));
        assert!(is_junk("chromalayer-vectors-deadbeef"));
        assert!(is_junk("dbg.rs"));
        assert!(is_junk("msg.txt"));
    }

    #[test]
    fn sockets_and_daemons_are_protected() {
        assert!(is_protected("tmux-1000/default"));
        assert!(is_protected("aerospace-501"));
        assert!(is_protected("powerlog"));
        assert!(is_protected("zsh-fzf-tab-status"));
        assert!(is_protected(".com.apple.dbus"));
    }

    #[test]
    fn this_tools_own_launchd_logs_are_protected() {
        assert!(is_protected("zombie-reaper.out"));
        assert!(is_protected("zombie-reaper.err"));
        assert!(is_protected("system-cleanup.out"));
        assert!(is_protected("system-cleanup.err"));
    }

    #[test]
    fn unix_sockets_are_protected() {
        assert!(is_protected("listener.sock"));
        assert!(is_protected("varlock.sock"));
    }

    #[test]
    fn protection_always_beats_a_junk_prefix() {
        assert!(!is_junk("tmux-1000/nix-shell.9f8e"));
    }

    #[test]
    fn unrelated_files_are_untouched() {
        for name in [
            "ds_store",
            "foo.txt",
            "nix-build-cache",
            "ssh-abcDEFG",
            "com.apple.Safari",
        ] {
            assert!(!is_junk(name), "{name} should not be deleted");
        }
    }

    #[test]
    fn scan_only_returns_classified_junk() {
        let dir = temp_dir("scan-only-returns-classified-junk");

        std::fs::write(dir.join("dbg.rs"), b"x").expect("write junk file");
        std::fs::write(dir.join("keep-me.txt"), b"x").expect("write keeper");
        std::fs::write(dir.join("listener.sock"), b"x").expect("write socket");

        let names = names_of(&scan(&dir, 0));
        assert_eq!(names, ["dbg.rs"]);

        std::fs::remove_dir_all(&dir).expect("clean up temp dir");
    }

    #[test]
    fn the_age_guard_spares_freshly_created_scratch_dirs() {
        let dir = temp_dir("age-guard-spares-fresh-entries");

        std::fs::write(dir.join("nix-develop-abc123"), b"x").expect("write fresh scratch dir");

        assert!(names_of(&scan(&dir, 86_400)).is_empty());
        assert_eq!(names_of(&scan(&dir, 0)), ["nix-develop-abc123"]);

        std::fs::remove_dir_all(&dir).expect("clean up temp dir");
    }

    #[test]
    fn the_age_guard_removes_entries_older_than_the_threshold() {
        let dir = temp_dir("age-guard-removes-old-entries");

        let old = dir.join("nix-shell.9f8e");
        std::fs::write(&old, b"x").expect("write old scratch entry");
        backdate(&old, Duration::from_secs(TWO_DAYS));

        assert_eq!(names_of(&scan(&dir, 86_400)), ["nix-shell.9f8e"]);

        std::fs::remove_dir_all(&dir).expect("clean up temp dir");
    }

    #[test]
    fn protected_entries_are_never_returned_regardless_of_age() {
        let dir = temp_dir("protected-entries-never-returned");

        let socket = dir.join("system-cleanup.sock");
        std::fs::write(&socket, b"x").expect("write protected file");
        backdate(&socket, Duration::from_secs(TWO_DAYS));

        assert_eq!(scan(&dir, 86_400), [] as [std::path::PathBuf; 0]);

        std::fs::remove_dir_all(&dir).expect("clean up temp dir");
    }

    #[test]
    fn an_absurd_age_guard_keeps_everything() {
        let dir = temp_dir("absurd-age-guard-keeps-everything");

        std::fs::write(dir.join("dbg.rs"), b"x").expect("write junk file");

        assert_eq!(scan(&dir, u64::MAX), [] as [std::path::PathBuf; 0]);

        std::fs::remove_dir_all(&dir).expect("clean up temp dir");
    }
}
