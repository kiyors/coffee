use super::*;
use crate::safety::path::{
    fstat_fd, fstatat_nofollow, open_dir_at_nofollow, open_root_no_follow, read_dir_entries,
    EntryStat, PathErrorKind,
};
use std::os::fd::{AsFd, BorrowedFd};

const DAY: u64 = 86_400;
const WEEK: u64 = 7 * DAY;

// Directories are boundaries, never deletion targets. In particular no
// blanket /tmp sweep, Software Update staging, active databases or backups.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Family {
    Cache,
    Crash,
    Log,
    Adobe,
    AdobeGc,
    Diagnostics,
    Power,
    Memory,
    Darwin,
    Simulator,
    Documentation,
}
use Family::*;

const ROOTS: &[(&str, Family, usize)] = &[
    ("/Library/Caches", Cache, 5),
    ("/Library/Logs/DiagnosticReports", Crash, 1),
    ("/private/var/log", Log, 3),
    ("/Library/Logs/Adobe", Adobe, 5),
    ("/Library/Logs/CreativeCloud", Adobe, 5),
    ("/Library/Logs", AdobeGc, 1),
    ("/private/var/db/diagnostics", Diagnostics, 5),
    ("/private/var/db/DiagnosticPipeline", Diagnostics, 5),
    ("/private/var/db/powerlog", Power, 5),
    (
        "/private/var/db/reportmemoryexception/MemoryLimitViolations",
        Memory,
        5,
    ),
    ("/private/var/folders/zz", Darwin, 9),
    ("/Library/Developer/CoreSimulator/Caches", Simulator, 10),
    (
        "/Library/Developer/Xcode/DocumentationCache",
        Documentation,
        8,
    ),
];

fn index(name: &str) -> bool {
    name.starts_with("DeveloperDocumentation") && name.ends_with(".index")
}

fn gpu(name: &str) -> bool {
    matches!(
        name,
        "com.apple.gpuarchiver" | "com.apple.metal" | "com.apple.metalfe"
    )
}

fn rule(family: Family, rel: &Path) -> Option<(&'static str, u64)> {
    let name = rel.file_name()?.to_str()?;
    let first = rel.iter().next()?.to_str()?;
    let ext = rel.extension().and_then(|s| s.to_str()).unwrap_or("");
    let log = matches!(ext, "log" | "gz" | "asl");
    let report = matches!(
        ext,
        "ips"
            | "crash"
            | "spin"
            | "diag"
            | "hang"
            | "panic"
            | "dpsub"
            | "cpu_resource"
            | "wakeups_resource"
    );
    let lower = name.to_ascii_lowercase();
    if name.starts_with('.')
        || matches!(
            ext,
            "lock" | "pid" | "plist" | "db" | "sqlite" | "sqlite3" | "keychain" | "keychain-db"
        )
        || lower.ends_with("-wal")
        || lower.ends_with("-shm")
        || lower.ends_with("-journal")
        || [
            "security",
            "audit",
            "auth.",
            "secure.",
            "install.log",
            "system.log",
            "firewall",
            "password",
        ]
        .iter()
        .any(|s| lower.starts_with(s))
    {
        return None;
    }
    Some(match family {
        Cache if first == "com.apple.iconservices.store" && rel.components().count() > 1 => {
            ("Icon services", WEEK)
        }
        Cache if matches!(ext, "cache" | "tmp" | "log") => ("System cache", WEEK),
        Crash if report => ("Crash reports", WEEK),
        Log if log => ("System logs", WEEK),
        Adobe if log || ext == "txt" => ("Adobe logs", WEEK),
        AdobeGc if name == "adobegc.log" => ("Adobe logs", WEEK),
        Diagnostics
            if log || report || matches!(ext, "tracev3" | "jsonl" | "logarchive" | "txt") =>
        {
            ("System diagnostics", WEEK)
        }
        Power if log || matches!(ext, "zip" | "bz2" | "xz" | "tgz") => {
            ("Archived power logs", WEEK)
        }
        Memory if report || matches!(ext, "json" | "txt" | "log") => {
            ("Memory violation reports", 30 * DAY)
        }
        Simulator => ("Simulator caches", WEEK),
        Documentation if index(first) => ("Old Xcode documentation", WEEK),
        Darwin => {
            let parts: Vec<_> = rel.iter().filter_map(|s| s.to_str()).collect();
            if parts.len() >= 4
                && parts[1] == "T"
                && parts[2..parts.len() - 1]
                    .iter()
                    .take(2)
                    .any(|s| *s == "com.apple.idleassetsd")
                && name.starts_with("CFNetworkDownload_")
                && name.ends_with(".tmp")
            {
                ("Interrupted wallpaper downloads", 3600)
            } else if parts.len() >= 5
                && parts[1] == "C"
                && parts[3..parts.len() - 1].iter().any(|s| gpu(s))
            {
                ("Metal shader caches", DAY)
            } else {
                return None;
            }
        }
        _ => return None,
    })
}

fn descend(family: Family, rel: &Path) -> bool {
    let Some(name) = rel.file_name().and_then(|s| s.to_str()) else {
        return false;
    };
    if name.starts_with('.')
        || matches!(
            name,
            "audit"
                | "security"
                | "Keychains"
                | "com.apple.SoftwareUpdate"
                | "com.apple.appstore"
                | "com.apple.appleseed"
                | "com.apple.AssetCache"
        )
        || name.ends_with(".app")
        || name.ends_with(".bundle")
        || name.ends_with(".mlmodelc")
    {
        return false;
    }
    match family {
        Documentation if rel.components().count() == 1 => index(name),
        Darwin => {
            let parts: Vec<_> = rel.iter().filter_map(|s| s.to_str()).collect();
            match parts.as_slice() {
                [_] | [_, "T" | "C"] | [_, "T", _] | [_, "C", ..] => true,
                [_, "T", a, b, ..] => {
                    *a == "com.apple.idleassetsd" || *b == "com.apple.idleassetsd"
                }
                _ => false,
            }
        }
        _ => true,
    }
}

struct Walker {
    scan: Scan,
    now: i128,
    deadline: Instant,
    uid: u32,
    visited: usize,
}

impl Walker {
    fn new(uid: u32) -> Self {
        Self {
            scan: Scan::default(),
            uid,
            visited: 0,
            now: SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos() as i128,
            deadline: Instant::now() + Duration::from_secs(80),
        }
    }

    fn record_error(&mut self, path: PathBuf, err: &crate::safety::path::PathSafetyError) {
        if err.is_permission_denied() {
            self.scan.protected.insert(path);
        } else {
            self.scan.unreadable.insert(path);
        }
    }

    fn root(&mut self, root: &Path, family: Family, depth: usize) {
        let fd = match open_root_no_follow(root) {
            Ok(fd) => fd,
            Err(e) if e.kind == PathErrorKind::NotFound => return,
            Err(e) => {
                self.record_error(root.into(), &e);
                return;
            }
        };
        let stat = match fstat_fd(fd.as_fd(), root) {
            Ok(stat) => stat,
            Err(e) => {
                self.record_error(root.into(), &e);
                return;
            }
        };
        if stat.uid != self.uid || stat.is_dataless() {
            return;
        }
        self.walk(fd.as_fd(), &stat, root, Path::new(""), family, depth);
    }

    fn walk(
        &mut self,
        fd: BorrowedFd<'_>,
        parent: &EntryStat,
        root: &Path,
        rel: &Path,
        family: Family,
        depth: usize,
    ) {
        let here = root.join(rel);
        let names = match read_dir_entries(fd, &here) {
            Ok(names) => names,
            Err(e) => {
                self.record_error(here, &e);
                return;
            }
        };
        // A missing timestamp could hide the latest index. Keep ties too.
        let newest = if family == Documentation && rel.as_os_str().is_empty() {
            let mut latest = None;
            for name in &names {
                if name.to_str().is_ok_and(index) {
                    let Ok(stat) = fstatat_nofollow(fd, name, &here) else {
                        return;
                    };
                    if stat.is_symlink() || stat.uid != self.uid {
                        return;
                    }
                    latest = Some(latest.unwrap_or(i128::MIN).max(stat.identity.mtime_ns));
                }
            }
            latest
        } else {
            None
        };
        for name in names {
            self.visited += 1;
            if self.scan.limited
                || self.visited > 300_000
                || self.scan.files.len() >= LIMIT
                || received_signal().is_some()
                || Instant::now() >= self.deadline
            {
                self.scan.limited = true;
                return;
            }
            let Ok(text) = name.to_str() else { continue };
            if text.chars().any(char::is_control)
                || super::super::sensitive_entry_name(text.as_ref()).is_some()
            {
                continue;
            }
            let relative = rel.join(text);
            let full = root.join(&relative);
            let st = match fstatat_nofollow(fd, &name, &full) {
                Ok(s) => s,
                Err(e) if e.kind == PathErrorKind::NotFound => continue,
                Err(e) => {
                    self.record_error(full, &e);
                    continue;
                }
            };
            if st.uid != self.uid
                || st.is_dataless()
                || st.is_unlink_protected()
                || st.identity.dev != parent.identity.dev
                || st.is_symlink()
                || newest.is_some_and(|mtime| st.identity.mtime_ns >= mtime)
            {
                continue;
            }
            if st.is_dir() && depth > 1 && descend(family, &relative) {
                let child = match open_dir_at_nofollow(fd, &name, &full) {
                    Ok(child) => child,
                    Err(e) => {
                        self.record_error(full, &e);
                        continue;
                    }
                };
                if fstat_fd(child.as_fd(), &full)
                    .is_ok_and(|s| s.uid == self.uid && s.identity.matches_node(&st.identity))
                {
                    self.walk(child.as_fd(), &st, root, &relative, family, depth - 1);
                }
            } else if st.is_file() && st.nlink == 1 && st.identity.mode & 0o6111 == 0 {
                let Some((label, age)) = rule(family, &relative) else {
                    continue;
                };
                let mtime = st.identity.mtime_ns;
                if mtime <= 0 || self.now - mtime < i128::from(age) * 1_000_000_000 {
                    continue;
                }
                self.scan.files.push(File {
                    path: full,
                    label: label.into(),
                    identity: st.identity,
                    parent: parent.identity,
                    estimate: SizeEstimate {
                        logical: st.identity.size,
                        allocated: st.allocated_bytes(),
                        files: 1,
                        ..Default::default()
                    },
                });
            }
        }
    }
}

pub(super) fn probe(program: &str, args: &[&str]) -> Result<Vec<u8>, String> {
    let mut cmd = Command::new(program);
    cmd.args(args)
        .current_dir("/")
        .env_clear()
        .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin");
    let result = run_bounded(
        cmd,
        BoundedRunOptions::new(Duration::from_secs(12), 16 * 1024 * 1024, program),
    )?;
    if !result.success
        || result.stdout_truncated
        || result.stderr_truncated
        || !result.stderr.is_empty()
        || result.timed_out
        || result.cancelled
        || result.stdout.is_empty()
    {
        return Err(format!(
            "coffee: incomplete system process check ({program}). Close busy apps and retry."
        ));
    }
    Ok(result.stdout)
}

// lsof's device/inode output avoids parsing or passing privileged filenames.
// A global snapshot also covers processes belonging to other accounts.
fn open_files(output: &[u8]) -> Result<BTreeSet<(u64, u64)>, String> {
    let mut files = BTreeSet::new();
    let mut device = None;
    let err = "coffee: incomplete open-file inventory. Retry system cleanup.";
    for line in output.split(|b| *b == b'\n') {
        match line {
            [b'f' | b'p', ..] => device = None,
            [b'D', value @ ..] => {
                let value = std::str::from_utf8(value).map_err(|_| err)?;
                device =
                    Some(u64::from_str_radix(value.trim_start_matches("0x"), 16).map_err(|_| err)?);
            }
            [b'i', value @ ..] => {
                if let Some(dev) = device.take() {
                    files.insert((
                        dev,
                        std::str::from_utf8(value)
                            .map_err(|_| err)?
                            .parse()
                            .map_err(|_| err)?,
                    ));
                }
            }
            _ => {}
        }
    }
    if files.is_empty() {
        return Err(err.into());
    }
    Ok(files)
}

pub(super) fn collect() -> Result<Scan, String> {
    let mut walker = Walker::new(0);
    let ps = probe("/bin/ps", &["-axo", "comm="])?;
    let ps = String::from_utf8_lossy(&ps);
    for &(root, family, depth) in ROOTS {
        if matches!(family, Simulator | Documentation)
            && [
                "Xcode",
                "Simulator",
                "xcodebuild",
                "simctl",
                "CoreSimulator",
            ]
            .iter()
            .any(|name| ps.contains(name))
        {
            continue;
        }
        walker.root(Path::new(root), family, depth);
    }
    if !walker.scan.limited {
        special::discover(&mut walker.scan, &ps, walker.deadline);
    }
    if !walker.scan.files.is_empty() {
        let busy = open_files(&probe("/usr/sbin/lsof", &["-nP", "-FDi"])?)?;
        let before = walker.scan.files.len();
        walker
            .scan
            .files
            .retain(|f| !busy.contains(&(f.identity.dev, f.identity.ino)));
        walker.scan.busy = before - walker.scan.files.len();
    }
    Ok(walker.scan)
}

#[cfg(test)]
pub(super) fn fixture(root: &Path) -> Scan {
    let mut walker = Walker::new(current_uid());
    walker.root(root, Cache, 5);
    walker.scan
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::safety::path::test_helpers::TestDir;
    use std::fs;

    #[test]
    fn family_retention_and_exclusions() {
        for (family, name, age) in [
            (Cache, "foo/a.tmp", WEEK),
            (Cache, "a.cache", WEEK),
            (Log, "legacy.log.gz", WEEK),
            (Crash, "kernel.ips", WEEK),
            (Diagnostics, "Persist/a.tracev3", WEEK),
            (Power, "old.gz", WEEK),
            (Memory, "a.diag", 30 * DAY),
            (
                Darwin,
                "abc/T/com.apple.idleassetsd/CFNetworkDownload_part.tmp",
                3600,
            ),
            (Darwin, "abc/C/vendor/com.apple.metal/archive", DAY),
            (Simulator, "dyld/cache", WEEK),
            (AdobeGc, "adobegc.log", WEEK),
        ] {
            assert_eq!(rule(family, Path::new(name)).unwrap().1, age, "{name}");
        }
        for (family, name) in [
            (Cache, "personal.zip"),
            (Power, "active.db"),
            (Power, "active.db-wal"),
            (Crash, "report.plist"),
            (Log, "security.log"),
            (Log, "audit.log.gz"),
            (Darwin, "abc/T/com.other/CFNetworkDownload_x.tmp"),
            (Darwin, "abc/T/com.apple.idleassetsd/assets.tmp"),
            (Darwin, "abc/C/vendor/other/archive"),
            (Documentation, "other.index"),
        ] {
            assert!(rule(family, Path::new(name)).is_none(), "{name}");
        }
        assert!(!descend(Cache, Path::new("com.apple.SoftwareUpdate")));
        assert!(!descend(Darwin, Path::new("abc/0")));
    }

    #[test]
    fn files_are_confined_and_owner_checked() {
        let dir = TestDir::new("system-bounds");
        let root = dir.path();
        for rel in [
            "one/old.cache",
            "one/linked.tmp",
            "one/recent.tmp",
            "one/a/b/c/d/deep.cache",
            "one/.git/test.cache",
            "one/com.apple.SoftwareUpdate/a.tmp",
        ] {
            let file = root.join(rel);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            let f = fs::File::create(file).unwrap();
            if !rel.contains("recent") {
                f.set_modified(SystemTime::now() - Duration::from_secs(10 * DAY))
                    .unwrap();
            }
        }
        fs::hard_link(root.join("one/linked.tmp"), root.join("saved")).unwrap();
        std::os::unix::fs::symlink(root.join("one/old.cache"), root.join("alias.log")).unwrap();
        std::os::unix::fs::symlink(root.join("one"), root.join("alias")).unwrap();
        let result = fixture(root);
        assert_eq!(result.files.len(), 1, "{:?}", result.files);
        assert_eq!(result.files[0].path, root.join("one/old.cache"));
        let mut wrong = Walker::new(current_uid() + 1);
        wrong.root(root, Cache, 5);
        assert!(wrong.scan.files.is_empty());
    }

    #[test]
    fn lsof_uses_device_and_inode_and_rejects_missing_or_invalid_data() {
        let files = open_files(b"p30\nf0\nD0xab\ni17\nf1\ni23\n").unwrap();
        assert_eq!(files, BTreeSet::from([(171, 17)]));
        assert!(open_files(b"p31\nf1\n").is_err());
        assert!(open_files(b"p22\nf2\nD0xyes\ni1\n").is_err());
    }

    #[test]
    fn xcode_keeps_newest_and_equally_recent_indexes() {
        let dir = TestDir::new("system-docs");
        let mut walker = Walker::new(current_uid());
        for (name, days) in [
            ("DeveloperDocumentation.index", 25),
            ("DeveloperDocumentation1.index", 15),
            ("DeveloperDocumentation2.index", 15),
            ("foreign.index", 90),
        ] {
            fs::File::create(dir.path().join(name))
                .unwrap()
                .set_modified(
                    SystemTime::UNIX_EPOCH + Duration::from_secs(2_000_000_000 - days * DAY),
                )
                .unwrap();
        }
        walker.now = 2_000_000_000 * 1_000_000_000;
        walker.root(dir.path(), Documentation, 8);
        assert_eq!(walker.scan.files.len(), 1);
        assert!(walker.scan.files[0]
            .path
            .ends_with("DeveloperDocumentation.index"));
    }
}
