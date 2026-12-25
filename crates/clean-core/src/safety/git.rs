//! Read-only Git safety probes for project purge (plan sections 8.4 and 9.2).
//!
//! Guarantees:
//! - Spawns fixed argv `git` directly (never a shell).
//! - Clears the environment to a minimal safe set:
//!   `GIT_TERMINAL_PROMPT=0`, `GIT_OPTIONAL_LOCKS=0`, `LC_ALL=C`, `LANG=C`, `PATH`.
//! - Passes `--no-pager -c core.fsmonitor=false -c core.hooksPath=/dev/null` on every call.
//! - Uses literal pathspecs (`:(literal)...`) so glob characters in directory names never widen matches.
//! - Runs children in their own process group; timeout/cancel kills the group and reaps it.
//! - Fails closed: errors, timeouts, or unreadable probes return `Err` so the caller keeps the candidate.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

/// Default timeout for a single read-only Git probe.
pub const DEFAULT_GIT_TIMEOUT: Duration = Duration::from_secs(10);

/// Fixed safe `PATH` for Git invocation (excludes user shims where possible).
const GIT_FIXED_PATH: &str = "/run/current-system/sw/bin:/usr/bin:/bin:/usr/local/bin";

/// Result of one Git invocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitOutput {
    pub exit_code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub timed_out: bool,
    pub cancelled: bool,
    pub truncated: bool,
}

impl GitOutput {
    pub fn succeeded(&self) -> bool {
        !self.timed_out && !self.cancelled && !self.truncated && self.exit_code == Some(0)
    }
}

/// Read-only Git command runner abstraction so tests can inject deterministic responses.
pub trait GitRunner: Send + Sync {
    fn run(
        &self,
        repo_dir: &Path,
        args: &[String],
        timeout: Duration,
        cancel: Option<&AtomicBool>,
    ) -> Result<GitOutput, String>;
}

/// Production Git runner enforcing reduced env, no hooks/fsmonitor/prompts, and process-group timeout.
#[derive(Debug, Clone)]
pub struct SystemGitRunner {
    program: PathBuf,
}

mod runner;

/// Build the mandatory read-only prefix arguments for every Git invocation.
pub fn fixed_git_prefix() -> Vec<String> {
    vec![
        "--no-pager".to_string(),
        "-c".to_string(),
        "core.fsmonitor=false".to_string(),
        "-c".to_string(),
        "core.hooksPath=/dev/null".to_string(),
    ]
}

/// Build the mandatory reduced environment for every Git invocation.
pub fn reduced_git_env() -> [(&'static str, &'static str); 7] {
    [
        ("PATH", GIT_FIXED_PATH),
        ("GIT_TERMINAL_PROMPT", "0"),
        ("GIT_OPTIONAL_LOCKS", "0"),
        ("GIT_CONFIG_NOSYSTEM", "1"),
        ("GIT_CONFIG_GLOBAL", "/dev/null"),
        ("LC_ALL", "C"),
        ("LANG", "C"),
    ]
}

/// Outcome of the read-only Git safety check for one purge candidate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GitVerdict {
    /// Candidate is not inside any Git repository.
    OutsideRepo,
    /// Candidate is inside a Git repo, has no tracked content, and `ignored` records
    /// whether `git check-ignore` confirmed it as ignored.
    Clean {
        repo_root: PathBuf,
        relative_path: PathBuf,
        ignored: bool,
    },
    /// Candidate contains Git-tracked files (must be kept).
    Tracked { repo_root: PathBuf, sample: String },
    /// Probe failed, timed out, was cancelled, or returned ambiguous output (fail closed: keep).
    Unknown { reason: String },
}

/// Inspect `candidate` using read-only Git probes.
///
/// The candidate itself must be an existing directory strictly inside its scan root.
/// Physical paths are used so symlinked ancestors cannot confuse repo containment.
pub fn check_candidate_git(
    runner: &dyn GitRunner,
    candidate_phys: &Path,
    timeout: Duration,
    cancel: Option<&AtomicBool>,
) -> GitVerdict {
    let Some(parent_phys) = candidate_phys.parent() else {
        return GitVerdict::Unknown {
            reason: "candidate has no parent directory".into(),
        };
    };

    // Step 1: check if parent is inside a Git working tree and resolve its physical root.
    let top_args = vec!["rev-parse".to_string(), "--show-toplevel".to_string()];
    let top = match runner.run(parent_phys, &top_args, timeout, cancel) {
        Ok(out) => out,
        Err(err) => return GitVerdict::Unknown { reason: err },
    };
    if top.cancelled {
        return GitVerdict::Unknown {
            reason: "git probe cancelled".into(),
        };
    }
    if top.timed_out {
        return GitVerdict::Unknown {
            reason: "git rev-parse timed out".into(),
        };
    }
    if top.truncated {
        return GitVerdict::Unknown {
            reason: "git rev-parse output truncated".into(),
        };
    }
    if top.exit_code != Some(0) {
        let stderr_lc = top.stderr.to_ascii_lowercase();
        // Only treat the standard "not inside any repository" message as OutsideRepo.
        // A broken `.git` file/worktree emits `fatal: not a git repository: /path/to/gitdir`
        // without "(or any of the parent directories)" and must fail closed as Unknown.
        if top.exit_code == Some(128)
            && stderr_lc.contains("not a git repository (or any of the parent directories)")
        {
            return GitVerdict::OutsideRepo;
        }
        return GitVerdict::Unknown {
            reason: format!(
                "git rev-parse failed (exit {:?}): {}",
                top.exit_code,
                top.stderr.trim()
            ),
        };
    }

    let raw_root = top.stdout.strip_suffix('\n').unwrap_or(&top.stdout);
    if raw_root.is_empty() {
        return GitVerdict::Unknown {
            reason: "git rev-parse returned empty repository root".into(),
        };
    }
    let repo_root = match std::fs::canonicalize(raw_root) {
        Ok(p) => p,
        Err(err) => {
            return GitVerdict::Unknown {
                reason: format!("failed to canonicalize git root `{raw_root}`: {err}"),
            };
        }
    };

    let Ok(rel) = candidate_phys.strip_prefix(&repo_root) else {
        return GitVerdict::Unknown {
            reason: format!(
                "candidate `{}` is not physically beneath reported git root `{}`",
                candidate_phys.display(),
                repo_root.display()
            ),
        };
    };
    if rel.as_os_str().is_empty() {
        return GitVerdict::Unknown {
            reason: "candidate equals the git repository root".into(),
        };
    }
    let rel_str = match rel.to_str() {
        Some(s) => s.to_string(),
        None => {
            return GitVerdict::Unknown {
                reason: "candidate path is not valid UTF-8 for git pathspec".into(),
            };
        }
    };
    let literal_spec = format!(":(literal){rel_str}");

    // Step 2: check for tracked content under the candidate using a literal pathspec.
    let ls_args = vec![
        "ls-files".to_string(),
        "-z".to_string(),
        "--".to_string(),
        literal_spec,
    ];
    let ls = match runner.run(&repo_root, &ls_args, timeout, cancel) {
        Ok(out) => out,
        Err(err) => return GitVerdict::Unknown { reason: err },
    };
    if ls.cancelled {
        return GitVerdict::Unknown {
            reason: "git ls-files cancelled".into(),
        };
    }
    if ls.timed_out {
        return GitVerdict::Unknown {
            reason: "git ls-files timed out".into(),
        };
    }
    if ls.truncated {
        return GitVerdict::Unknown {
            reason: "git ls-files output truncated".into(),
        };
    }
    if !ls.succeeded() {
        return GitVerdict::Unknown {
            reason: format!(
                "git ls-files failed (exit {:?}): {}",
                ls.exit_code,
                ls.stderr.trim()
            ),
        };
    }
    if let Some(first_tracked) = ls.stdout.split('\0').find(|s| !s.is_empty()) {
        return GitVerdict::Tracked {
            repo_root,
            sample: first_tracked.to_string(),
        };
    }

    // Step 3: check whether Git considers the candidate ignored.
    let ign_args = vec![
        "check-ignore".to_string(),
        "-q".to_string(),
        "--".to_string(),
        // check-ignore rejects pathspec magic. A leading ./ makes a leading
        // colon in a real filename unambiguous without changing the path.
        format!("./{rel_str}"),
    ];
    let ign = match runner.run(&repo_root, &ign_args, timeout, cancel) {
        Ok(out) => out,
        Err(err) => return GitVerdict::Unknown { reason: err },
    };
    if ign.cancelled || ign.timed_out || ign.truncated {
        return GitVerdict::Unknown {
            reason: "git check-ignore did not complete cleanly".into(),
        };
    }
    let ignored = match ign.exit_code {
        Some(0) => true,
        Some(1) => false,
        other => {
            return GitVerdict::Unknown {
                reason: format!(
                    "git check-ignore failed (exit {other:?}): {}",
                    ign.stderr.trim()
                ),
            };
        }
    };

    GitVerdict::Clean {
        repo_root,
        relative_path: rel.to_path_buf(),
        ignored,
    }
}
