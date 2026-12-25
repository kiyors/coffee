use super::*;
use clap::Parser;
use clean::config::{self, Config, DEFAULT_PROJECT_ROOTS};
use clean::plan::{ExclusionReason, Outcome, PolicySnapshot, Proof, Scope};
use clean::safety::whitelist::Whitelist;
use std::collections::BTreeSet;
use std::ffi::CString;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

static TEST_DIR_COUNTER: AtomicUsize = AtomicUsize::new(0);

/// Isolated temporary directory cleaned up via `delete_verified_beneath`.
pub(crate) struct TestDir {
    path: PathBuf,
}

impl TestDir {
    pub(crate) fn new(prefix: &str) -> Self {
        let id = TEST_DIR_COUNTER.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let base = std::env::temp_dir();
        let base = fs::canonicalize(&base).unwrap_or(base);
        let path = base.join(format!(
            "coffee-purge-{prefix}-{}-{nanos}-{id}",
            std::process::id()
        ));
        fs::create_dir_all(&path).expect("create test temp dir");
        Self { path }
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        if self.path.symlink_metadata().is_err() {
            return;
        }
        let (Some(parent), Some(name)) = (self.path.parent(), self.path.file_name()) else {
            return;
        };
        if let Ok(stat) = clean::safety::path::capture_identity(&self.path) {
            let _ = clean::safety::path::delete_verified_beneath(
                parent,
                Path::new(name),
                &clean::safety::path::DeleteOptions {
                    expected_root: None,
                    expected_target: stat.identity,
                    expected_uid: clean::safety::path::current_uid(),
                    guard: None,
                },
            );
        }
    }
}

const ONE_DAY_SECS: u64 = 86_400;

/// Set a file or directory's mtime to `unix_secs` via POSIX `utimensat` (`AT_SYMLINK_NOFOLLOW`).
fn set_mtime(path: &Path, unix_secs: i64) {
    let c_path = CString::new(path.as_os_str().as_bytes()).expect("valid path");
    let ts = libc::timespec {
        tv_sec: unix_secs,
        tv_nsec: 0,
    };
    let times = [ts, ts];
    let rc = unsafe {
        libc::utimensat(
            libc::AT_FDCWD,
            c_path.as_ptr(),
            times.as_ptr(),
            libc::AT_SYMLINK_NOFOLLOW,
        )
    };
    assert_eq!(rc, 0, "utimensat failed for {}", path.display());
}

fn old_time(now: SystemTime) -> i64 {
    let secs = now.duration_since(UNIX_EPOCH).unwrap().as_secs() as i64;
    secs - (14 * ONE_DAY_SECS as i64)
}

fn recent_time(now: SystemTime) -> i64 {
    let secs = now.duration_since(UNIX_EPOCH).unwrap().as_secs() as i64;
    secs - 600
}

fn future_time(now: SystemTime) -> i64 {
    let secs = now.duration_since(UNIX_EPOCH).unwrap().as_secs() as i64;
    secs + 3600
}

fn write_old_file(path: &Path, content: &[u8], mtime_secs: i64) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent");
    }
    fs::write(path, content).expect("write file");
    set_mtime(path, mtime_secs);
}

#[derive(Default)]
struct FakeGitRunner {
    mode: GitFakeMode,
    calls: Mutex<Vec<(PathBuf, Vec<String>)>>,
}

#[derive(Default, Clone)]
enum GitFakeMode {
    #[default]
    OutsideRepo,
    CleanIgnored {
        repo_root: PathBuf,
    },
    CleanNotIgnored {
        repo_root: PathBuf,
    },
    Tracked {
        repo_root: PathBuf,
        sample: String,
    },
    Timeout,
    Error(String),
}

impl GitRunner for FakeGitRunner {
    fn run(
        &self,
        repo_dir: &Path,
        args: &[String],
        _timeout: Duration,
        _cancel: Option<&AtomicBool>,
    ) -> Result<GitOutput, String> {
        self.calls
            .lock()
            .unwrap()
            .push((repo_dir.to_path_buf(), args.to_vec()));

        let cmd = args.first().map(String::as_str).unwrap_or("");
        match &self.mode {
            GitFakeMode::OutsideRepo => Ok(GitOutput {
                exit_code: Some(128),
                stdout: String::new(),
                stderr: "fatal: not a git repository (or any of the parent directories): .git"
                    .into(),
                timed_out: false,
                cancelled: false,
                truncated: false,
            }),
            GitFakeMode::CleanIgnored { repo_root } => match cmd {
                "rev-parse" => Ok(GitOutput {
                    exit_code: Some(0),
                    stdout: format!("{}\n", repo_root.display()),
                    stderr: String::new(),
                    timed_out: false,
                    cancelled: false,
                    truncated: false,
                }),
                "ls-files" => Ok(GitOutput {
                    exit_code: Some(0),
                    stdout: String::new(),
                    stderr: String::new(),
                    timed_out: false,
                    cancelled: false,
                    truncated: false,
                }),
                "check-ignore" => Ok(GitOutput {
                    exit_code: Some(0),
                    stdout: String::new(),
                    stderr: String::new(),
                    timed_out: false,
                    cancelled: false,
                    truncated: false,
                }),
                other => Err(format!("unexpected git subcommand: {other}")),
            },
            GitFakeMode::CleanNotIgnored { repo_root } => match cmd {
                "rev-parse" => Ok(GitOutput {
                    exit_code: Some(0),
                    stdout: format!("{}\n", repo_root.display()),
                    stderr: String::new(),
                    timed_out: false,
                    cancelled: false,
                    truncated: false,
                }),
                "ls-files" => Ok(GitOutput {
                    exit_code: Some(0),
                    stdout: String::new(),
                    stderr: String::new(),
                    timed_out: false,
                    cancelled: false,
                    truncated: false,
                }),
                "check-ignore" => Ok(GitOutput {
                    exit_code: Some(1),
                    stdout: String::new(),
                    stderr: String::new(),
                    timed_out: false,
                    cancelled: false,
                    truncated: false,
                }),
                other => Err(format!("unexpected git subcommand: {other}")),
            },
            GitFakeMode::Tracked { repo_root, sample } => match cmd {
                "rev-parse" => Ok(GitOutput {
                    exit_code: Some(0),
                    stdout: format!("{}\n", repo_root.display()),
                    stderr: String::new(),
                    timed_out: false,
                    cancelled: false,
                    truncated: false,
                }),
                "ls-files" => Ok(GitOutput {
                    exit_code: Some(0),
                    stdout: format!("{sample}\0"),
                    stderr: String::new(),
                    timed_out: false,
                    cancelled: false,
                    truncated: false,
                }),
                other => Err(format!("unexpected git subcommand: {other}")),
            },
            GitFakeMode::Timeout => Ok(GitOutput {
                exit_code: None,
                stdout: String::new(),
                stderr: String::new(),
                timed_out: true,
                cancelled: false,
                truncated: false,
            }),
            GitFakeMode::Error(msg) => Err(msg.clone()),
        }
    }
}

struct HoldingProcessProbe {
    held_substring: String,
}

impl ProcessProbe for HoldingProcessProbe {
    fn holds(
        &self,
        target: &Path,
        project: Option<&Path>,
        _kind: &str,
    ) -> Result<ProcessVerdict, String> {
        let hit = target.to_string_lossy().contains(&self.held_substring)
            || project.is_some_and(|p| p.to_string_lossy().contains(&self.held_substring));
        if hit {
            Ok(ProcessVerdict::Held(format!(
                "pid 4242 holds {}",
                self.held_substring
            )))
        } else {
            Ok(ProcessVerdict::Clear {
                snapshot_id: "fake-snap".into(),
            })
        }
    }
}

struct UnknownProcessProbe;

impl ProcessProbe for UnknownProcessProbe {
    fn holds(
        &self,
        _target: &Path,
        _project: Option<&Path>,
        _kind: &str,
    ) -> Result<ProcessVerdict, String> {
        Ok(ProcessVerdict::Unknown("proc enumeration failed".into()))
    }
}

fn default_ctx<'a>(
    home: &'a Path,
    whitelist: &'a Whitelist,
    enabled_targets: &'a BTreeSet<&'static str>,
    now: SystemTime,
    process_probe: &'a dyn ProcessProbe,
    git_runner: &'a dyn GitRunner,
    launchd: &'a LaunchAgentSnapshot,
) -> DiscoveryContext<'a> {
    DiscoveryContext {
        home,
        whitelist,
        config_fingerprint: "sha256:test",
        min_age: Duration::from_secs(7 * ONE_DAY_SECS),
        max_depth: 6,
        include_empty: false,
        allow_cloud: false,
        enabled_targets,
        now,
        action_timeout: Duration::from_secs(30),
        audit_timeout: Duration::from_secs(30),
        git_timeout: Duration::from_secs(5),
        process_probe,
        git_runner,
        launchd,
        cancel: None,
    }
}

fn sample_policy(dry_run: bool) -> PolicySnapshot {
    PolicySnapshot {
        config_fingerprint: "sha256:test".into(),
        config_version: config::CONFIG_VERSION,
        dry_run,
        permanent: true,
        allow_cloud: false,
        min_age_secs: Some(7 * ONE_DAY_SECS),
        max_depth: Some(6),
        keep_generations: None,
        keep_since_secs: None,
    }
}

fn all_enabled_set() -> BTreeSet<&'static str> {
    enabled_targets().map(|e| e.name).collect()
}

fn one_root(path: &Path) -> EffectiveRoot {
    let phys = path.canonicalize().expect("canon root");
    EffectiveRoot {
        lexical: path.to_path_buf(),
        physical: phys,
        is_cloud: false,
        source: RootSource::Cli,
    }
}

#[derive(Parser)]
struct TestCli {
    #[command(flatten)]
    purge: PurgeArgs,
}
mod cli;
mod execution;
mod git;
mod node;
mod proofs;
mod traversal;
