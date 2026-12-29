use super::*;
use std::sync::atomic::{AtomicBool, Ordering};

/// Cached live process probe adapted to the M4 purge `ProcessProbe` trait.
#[derive(Default)]
pub struct LivePurgeProbe {
    inner: Mutex<Option<LiveProcessProbe>>,
}

impl LivePurgeProbe {
    pub(super) fn snapshot(&self, refresh: bool) -> Result<ProcessSnapshot, String> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| "coffee: process probe lock poisoned".to_string())?;
        let probe = guard.get_or_insert_with(LiveProcessProbe::default);
        probe.snapshot(refresh).map_err(|e| e.message)
    }

    fn check(
        &self,
        refresh: bool,
        target: &Path,
        project: Option<&Path>,
        _kind: &str,
    ) -> Result<ProcessVerdict, String> {
        let snap = self.snapshot(refresh)?;
        if !snap.unreadable_pids().is_empty() {
            return Ok(ProcessVerdict::Unknown(format!(
                "process probe could not inspect {} current-user process(es); keeping candidate",
                snap.unreadable_pids().len()
            )));
        }
        let mut details = Vec::new();
        for holder in snap.holders_for_target(target, &[]) {
            details.push(holder.to_string());
        }
        if let Some(project) = project {
            if project != target {
                for holder in snap.holders_for_target(project, &[]) {
                    let s = holder.to_string();
                    if !details.contains(&s) {
                        details.push(s);
                    }
                }
            }
        }
        if !details.is_empty() {
            Ok(ProcessVerdict::Held(details.join("; ")))
        } else {
            Ok(ProcessVerdict::Clear {
                snapshot_id: snap.snapshot_id().to_string(),
            })
        }
    }
}

impl ProcessProbe for LivePurgeProbe {
    fn holds(
        &self,
        target: &Path,
        project: Option<&Path>,
        kind: &str,
    ) -> Result<ProcessVerdict, String> {
        self.check(false, target, project, kind)
    }
}

pub(super) struct PurgeDeleteSink<'a> {
    pub(super) expected_roots: &'a BTreeMap<PathBuf, FileIdentity>,
    pub(super) whitelist: &'a Whitelist,
    pub(super) denylist: &'a Denylist,
    pub(super) allow_cloud: bool,
}

impl DeleteSink for PurgeDeleteSink<'_> {
    fn delete(
        &self,
        action: &Action,
        expected_uid: u32,
        timeout: Duration,
        cancel: Option<&AtomicBool>,
    ) -> Result<clean::safety::path::DeleteReport, DeleteError> {
        if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
            return Err(DeleteError::Cancelled { partial: false });
        }
        if SignalGuard::received().is_some() {
            return Err(DeleteError::Cancelled { partial: false });
        }
        if !matches!(action.sink, clean::plan::Sink::DirectDelete) {
            return Err(DeleteError::Failed {
                error: format!(
                    "coffee: purge executor only supports DirectDelete sink for `{}`",
                    action.id
                ),
                partial: false,
            });
        }

        let start = Instant::now();
        let deadline = start.checked_add(timeout);
        let case_sensitive = path_case_sensitive(&action.target.root);
        let root_ref = &action.target.root;
        let deny_ctx = DenyContext {
            allow_cloud: self.allow_cloud,
            ..DenyContext::default()
        };
        let cancelled = std::cell::Cell::new(false);
        let signal_hit = std::cell::Cell::new(false);
        let timed_out = std::cell::Cell::new(false);

        let root_phys = clean::safety::deny::resolve_physical_best_effort(root_ref);
        let wl_empty = self.whitelist.is_empty();
        let guard = |rel: &Path, _is_symlink: bool| -> Option<String> {
            if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
                cancelled.set(true);
                return Some("cleanup cancelled".to_string());
            }
            if SignalGuard::received().is_some() {
                signal_hit.set(true);
                return Some("cleanup cancelled by signal".to_string());
            }
            if deadline.is_some_and(|limit| Instant::now() >= limit) {
                timed_out.set(true);
                return Some("cleanup action timed out".to_string());
            }
            if let Some(name) = rel.file_name() {
                if clean::scopes::sensitive_entry_name(name).is_some() {
                    return Some("repository or credential entry".into());
                }
            }
            let child_full = root_phys.join(rel);
            if let Some(hit) = self.denylist.check_physical(&child_full, deny_ctx) {
                return Some(hit.to_string());
            }
            if !wl_empty {
                if let Some(hit) = self.whitelist.check_physical(&child_full, case_sensitive) {
                    return Some(hit.to_string());
                }
            }

            None
        };

        let report = clean::safety::path::delete_verified_beneath(
            root_ref,
            &action.target.relative,
            &DeleteOptions {
                expected_root: self.expected_roots.get(root_ref).copied(),
                expected_target: action.target.identity,
                expected_uid,
                guard: Some(&guard),
            },
        );

        match report {
            Ok(ok) => Ok(ok),
            Err(err) => {
                if cancelled.get() || signal_hit.get() {
                    Err(DeleteError::Cancelled {
                        partial: err.partial,
                    })
                } else if timed_out.get() || start.elapsed() >= timeout {
                    Err(DeleteError::TimedOut {
                        partial: err.partial,
                    })
                } else if crate::execute::is_skip_path_error(err.kind) && !err.partial {
                    Err(DeleteError::Skipped {
                        reason: err.message,
                    })
                } else {
                    Err(DeleteError::Failed {
                        error: err.message,
                        partial: err.partial,
                    })
                }
            }
        }
    }
}
