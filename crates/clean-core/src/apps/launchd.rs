//! macOS LaunchAgent plist snapshot and reference guard (plan sections 8.4 and 9.2).
//!
//! Snapshots `~/Library/LaunchAgents` plist metadata `(path, size, mtime_ns, sha256)`
//! without ever logging plist contents. Any unreadable plist or drift between
//! planning and recheck fails closed and keeps the candidate.
//!
//! On non-macOS platforms, the guard is a clean no-op that records its status.

use sha2::{Digest, Sha256};
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

/// Metadata fingerprint of one LaunchAgent plist (contents are never stored or logged).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlistFingerprint {
    pub path: PathBuf,
    pub size: u64,
    pub mtime_ns: i128,
    pub content_hash: String,
}

/// Extracted text tokens from a plist used solely for literal path/project matching.
#[derive(Debug, Clone)]
struct PlistEntry {
    fingerprint: PlistFingerprint,
    decoded_strings: Vec<String>,
}

/// Snapshot of a user's `LaunchAgents` directory.
#[derive(Debug, Clone)]
pub struct LaunchAgentSnapshot {
    pub dir: PathBuf,
    pub enforced: bool,
    entries: Vec<PlistEntry>,
    /// Combined digest over all `(path, size, mtime_ns, content_hash)` tuples.
    pub snapshot_hash: String,
    /// Non-empty when the directory or any plist could not be read.
    pub error: Option<String>,
}

/// Outcome of checking a candidate against a [`LaunchAgentSnapshot`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LaunchdVerdict {
    /// No LaunchAgent references the candidate or project.
    Clear {
        snapshot_hash: String,
        checked_plists: usize,
    },
    /// At least one LaunchAgent plist references the candidate or project path.
    Referenced { plist_path: PathBuf },
    /// Snapshot was unreadable or changed since planning (fail closed: keep).
    Unknown { reason: String },
}

impl LaunchAgentSnapshot {
    /// Snapshot the platform's default user LaunchAgents directory.
    ///
    /// On macOS this reads `<home>/Library/LaunchAgents`.
    /// On Linux / other non-macOS platforms this returns a non-enforced snapshot.
    pub fn capture_default(home: &Path) -> Self {
        #[cfg(target_os = "macos")]
        {
            Self::capture_dir(&home.join("Library").join("LaunchAgents"))
        }
        #[cfg(not(target_os = "macos"))]
        {
            Self::disabled(home.join("Library").join("LaunchAgents"))
        }
    }

    /// Return a non-enforced snapshot (used on non-macOS hosts).
    pub fn disabled(dir: PathBuf) -> Self {
        Self {
            dir,
            enforced: false,
            entries: Vec::new(),
            snapshot_hash: "not-applicable".to_string(),
            error: None,
        }
    }

    /// Snapshot an explicit `LaunchAgents` directory (used by macOS and unit tests).
    pub fn capture_dir(dir: &Path) -> Self {
        let mut entries = Vec::new();
        let read = match fs::read_dir(dir) {
            Ok(rd) => rd,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return Self {
                    dir: dir.to_path_buf(),
                    enforced: true,
                    entries,
                    snapshot_hash: hash_fingerprints(&[]),
                    error: None,
                };
            }
            Err(err) => {
                return Self {
                    dir: dir.to_path_buf(),
                    enforced: true,
                    entries,
                    snapshot_hash: String::new(),
                    error: Some(format!(
                        "coffee: failed to read LaunchAgents directory `{}`: {err}",
                        dir.display()
                    )),
                };
            }
        };

        let mut paths = Vec::new();
        for item in read {
            match item {
                Ok(entry) => {
                    let path = entry.path();
                    if path
                        .extension()
                        .and_then(|e| e.to_str())
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("plist"))
                    {
                        paths.push(path);
                    }
                }
                Err(err) => {
                    return Self {
                        dir: dir.to_path_buf(),
                        enforced: true,
                        entries,
                        snapshot_hash: String::new(),
                        error: Some(format!(
                            "coffee: failed to enumerate LaunchAgents directory `{}`: {err}",
                            dir.display()
                        )),
                    };
                }
            }
        }
        paths.sort();

        for path in paths {
            match read_plist_entry(&path) {
                Ok(entry) => entries.push(entry),
                Err(err) => {
                    return Self {
                        dir: dir.to_path_buf(),
                        enforced: true,
                        entries: Vec::new(),
                        snapshot_hash: String::new(),
                        error: Some(err),
                    };
                }
            }
        }

        let fps: Vec<&PlistFingerprint> = entries.iter().map(|e| &e.fingerprint).collect();
        let snapshot_hash = hash_fingerprints(&fps);
        Self {
            dir: dir.to_path_buf(),
            enforced: true,
            entries,
            snapshot_hash,
            error: None,
        }
    }

    /// Return the metadata fingerprints (without any plist content).
    pub fn fingerprints(&self) -> Vec<&PlistFingerprint> {
        self.entries.iter().map(|e| &e.fingerprint).collect()
    }

    /// Verify whether the LaunchAgents directory still matches this snapshot's hash.
    pub fn verify_unchanged(&self) -> Result<(), String> {
        if !self.enforced {
            return Ok(());
        }
        if let Some(ref err) = self.error {
            return Err(err.clone());
        }
        let fresh = Self::capture_dir(&self.dir);
        if let Some(err) = fresh.error {
            return Err(err);
        }
        if fresh.snapshot_hash != self.snapshot_hash {
            return Err(format!(
                "coffee: LaunchAgents directory `{}` changed since planning; keeping candidate",
                self.dir.display()
            ));
        }
        Ok(())
    }

    /// Check whether any plist references `candidate` or (optionally) its owning `project`.
    ///
    /// Performs a literal path/boundary match so `/tmp/foo` does not falsely match `/tmp/foobar`.
    pub fn check_paths(&self, candidate: &Path, project: Option<&Path>) -> LaunchdVerdict {
        if !self.enforced {
            return LaunchdVerdict::Clear {
                snapshot_hash: self.snapshot_hash.clone(),
                checked_plists: 0,
            };
        }
        if let Some(ref err) = self.error {
            return LaunchdVerdict::Unknown {
                reason: err.clone(),
            };
        }

        let mut needles = Vec::new();
        push_path_needle(&mut needles, candidate);
        if let Some(proj) = project {
            push_path_needle(&mut needles, proj);
        }

        for entry in &self.entries {
            for text in &entry.decoded_strings {
                for needle in &needles {
                    if contains_path_reference(text, needle) {
                        return LaunchdVerdict::Referenced {
                            plist_path: entry.fingerprint.path.clone(),
                        };
                    }
                }
            }
        }

        LaunchdVerdict::Clear {
            snapshot_hash: self.snapshot_hash.clone(),
            checked_plists: self.entries.len(),
        }
    }
}

mod plist;

use plist::{contains_path_reference, hash_fingerprints, push_path_needle, read_plist_entry};
