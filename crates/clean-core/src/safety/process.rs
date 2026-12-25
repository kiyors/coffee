//! Platform process-holder probes (cwd, open descriptors, mappings, executable, arguments).
//!
//! Matches literally against target paths (never substring matching on arbitrary
//! command lines). Relative command arguments are resolved against the process's
//! `cwd`. On macOS this uses `libproc` and `sysctl(KERN_PROCARGS2)`; on Linux it
//! reads `/proc`. Failed or timed-out probes fail closed so callers keep targets.

use crate::safety::deny::{normalize_lexical, resolve_physical_best_effort};
use sha2::{Digest, Sha256};
use std::collections::{BTreeSet, HashMap};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Maximum time a live snapshot probe may run before failing closed.
pub const DEFAULT_PROBE_TIMEOUT: Duration = Duration::from_secs(3);

/// Bounded reuse window for a captured process snapshot during discovery.
pub const DEFAULT_SNAPSHOT_TTL: Duration = Duration::from_secs(2);

/// Error returned when a current-user process snapshot cannot be captured reliably.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessProbeError {
    pub kind: ProcessProbeErrorKind,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProcessProbeErrorKind {
    Timeout,
    PermissionDenied,
    Io,
}

impl ProcessProbeError {
    pub fn timeout(timeout: Duration) -> Self {
        Self {
            kind: ProcessProbeErrorKind::Timeout,
            message: format!(
                "coffee: process probe timed out after {:.1}s; keeping targets until active holders can be checked",
                timeout.as_secs_f64()
            ),
        }
    }

    pub fn permission(detail: impl Into<String>) -> Self {
        Self {
            kind: ProcessProbeErrorKind::PermissionDenied,
            message: format!(
                "coffee: process probe denied: {}; keeping targets until active holders can be checked",
                detail.into()
            ),
        }
    }

    pub fn io(detail: impl Into<String>) -> Self {
        Self {
            kind: ProcessProbeErrorKind::Io,
            message: format!(
                "coffee: process probe failed: {}; keeping targets until active holders can be checked",
                detail.into()
            ),
        }
    }
}

impl fmt::Display for ProcessProbeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ProcessProbeError {}

/// How a live process holds or owns a target.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum HolderKind {
    Executable,
    Cwd,
    OpenFd,
    Mapping,
    Argument,
    OwnerProcess,
}

impl HolderKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Executable => "executable",
            Self::Cwd => "cwd",
            Self::OpenFd => "open-fd",
            Self::Mapping => "mapping",
            Self::Argument => "argument",
            Self::OwnerProcess => "owner-process",
        }
    }
}

/// Evidence that a live process holds or owns a candidate target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessHolder {
    pub pid: u32,
    pub kind: HolderKind,
    pub detail: String,
}

impl fmt::Display for ProcessHolder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "pid {} ({}): {}",
            self.pid,
            self.kind.as_str(),
            self.detail
        )
    }
}

/// Captured path and argv facts for one current-user process.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProcessRecord {
    pub pid: u32,
    pub exe: Option<PathBuf>,
    pub cwd: Option<PathBuf>,
    pub open_fds: Vec<PathBuf>,
    pub mappings: Vec<PathBuf>,
    pub args: Vec<String>,
}

type PathResolveCache = Arc<Mutex<HashMap<PathBuf, (PathBuf, PathBuf)>>>;

/// Point-in-time snapshot of current-user processes.
#[derive(Debug, Clone)]
pub struct ProcessSnapshot {
    snapshot_id: String,
    captured_at: Instant,
    processes: Vec<ProcessRecord>,
    unreadable_pids: Vec<u32>,
    restricted_system_pids: Vec<u32>,
    resolve_cache: PathResolveCache,
}

mod matcher;
mod snapshot;

use matcher::{argument_path_candidates, compute_snapshot_id, path_holds_target};

/// Trait implemented by live OS probes and deterministic test doubles.
pub trait ProcessProbe {
    fn snapshot(&mut self, force_refresh: bool) -> Result<ProcessSnapshot, ProcessProbeError>;
}

/// Cached live process probe that reuses a snapshot for at most `ttl`.
pub struct LiveProcessProbe {
    ttl: Duration,
    timeout: Duration,
    cached: Option<ProcessSnapshot>,
}

impl LiveProcessProbe {
    pub fn new(ttl: Duration, timeout: Duration) -> Self {
        Self {
            ttl,
            timeout,
            cached: None,
        }
    }
}

impl Default for LiveProcessProbe {
    fn default() -> Self {
        Self::new(DEFAULT_SNAPSHOT_TTL, DEFAULT_PROBE_TIMEOUT)
    }
}

impl ProcessProbe for LiveProcessProbe {
    fn snapshot(&mut self, force_refresh: bool) -> Result<ProcessSnapshot, ProcessProbeError> {
        if !force_refresh {
            if let Some(ref snap) = self.cached {
                if snap.is_fresh(self.ttl) {
                    return Ok(snap.clone());
                }
            }
        }
        let fresh = probe_live(self.timeout)?;
        self.cached = Some(fresh.clone());
        Ok(fresh)
    }
}

/// Deterministic test probe that returns a fixed snapshot or error.
#[derive(Debug, Clone)]
pub struct StaticProcessProbe {
    result: Result<ProcessSnapshot, ProcessProbeError>,
}

impl StaticProcessProbe {
    pub fn with_snapshot(snapshot: ProcessSnapshot) -> Self {
        Self {
            result: Ok(snapshot),
        }
    }

    pub fn with_error(error: ProcessProbeError) -> Self {
        Self { result: Err(error) }
    }
}

impl ProcessProbe for StaticProcessProbe {
    fn snapshot(&mut self, _force_refresh: bool) -> Result<ProcessSnapshot, ProcessProbeError> {
        self.result.clone()
    }
}

/// Capture a live snapshot of current-user processes (excluding the current process).
pub fn probe_live(timeout: Duration) -> Result<ProcessSnapshot, ProcessProbeError> {
    let deadline = Instant::now()
        .checked_add(timeout)
        .unwrap_or_else(|| Instant::now() + Duration::from_secs(86_400));
    let uid = crate::safety::path::current_uid();
    let self_pid = std::process::id();

    #[cfg(target_os = "macos")]
    {
        macos::probe_macos(uid, self_pid, deadline, timeout)
    }

    #[cfg(target_os = "linux")]
    {
        linux::probe_linux(uid, self_pid, deadline, timeout)
    }

    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = (uid, self_pid, deadline, timeout);
        Err(ProcessProbeError::io(
            "process probing is not implemented on this platform",
        ))
    }
}

#[cfg(target_os = "macos")]
mod macos;

#[cfg(target_os = "linux")]
mod linux;

#[cfg(test)]
mod tests;
