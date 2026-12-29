//! macOS maintenance uses a separate privilege boundary from Nix. The client
//! can subtract protected files from a scan, never supply paths to root.
use super::{exclude, DiscoveryOutput};
use crate::accounting::SizeEstimate;
use crate::engine::{ExecuteOptions, PlanBuildInput};
use crate::plan::{
    Action, ActionId, ActionKind, ExclusionReason, FileIdentity, Guard, Outcome, Plan, Proof,
    Scope, Sink, TargetKind, TargetRef, Warning,
};
use crate::privilege::{resolve_sudo_program, verify_current_executable};
use crate::safety::path::{current_uid, delete_verified_beneath, DeleteOptions};
use crate::safety::process::ProcessSnapshot;
use crate::safety::whitelist::Whitelist;
use common::proc_exec::{received_signal, run_bounded, BoundedRunOptions, SignalGuard};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::time::{Duration, Instant, SystemTime};

mod scan;
mod special;
#[cfg(test)]
mod tests;

const LIMIT: usize = 8192;
const TIMEOUT: Duration = Duration::from_secs(120);
const HELPER: &str = "__system-helper";

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    version: u8,
    // None is read-only. Execution accepts only digests from a sealed plan.
    approved: Option<BTreeSet<String>>,
}

impl Request {
    fn validate(&self) -> Result<(), String> {
        if self.version != 1
            || self.approved.as_ref().is_some_and(|ids| {
                ids.is_empty()
                    || ids.len() > LIMIT
                    || ids
                        .iter()
                        .any(|id| id.len() != 64 || !id.bytes().all(|b| b.is_ascii_hexdigit()))
            })
        {
            return Err(
                "coffee: invalid system cleanup request. Rerun coffee clean system.".into(),
            );
        }
        Ok(())
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct File {
    path: PathBuf,
    label: String,
    parent: FileIdentity,
    identity: FileIdentity,
    estimate: SizeEstimate,
}

impl File {
    fn token(&self) -> String {
        // Siblings can change the parent timestamps between the two scans.
        let bytes = serde_json::to_vec(&(
            &self.path,
            &self.label,
            self.parent.dev,
            self.parent.ino,
            self.parent.mode,
            self.identity,
            self.estimate,
        ))
        .expect("only UTF-8 paths are included");
        format!("{:x}", Sha256::digest(bytes))
    }
}

#[derive(Default, Serialize, Deserialize)]
struct Scan {
    files: Vec<File>,
    #[serde(default)]
    protected: BTreeSet<PathBuf>,
    unreadable: BTreeSet<PathBuf>,
    busy: usize,
    limited: bool,
}

#[derive(Serialize, Deserialize)]
enum Reply {
    Preview(Scan),
    Applied(BTreeMap<String, Outcome>),
}

fn apply(
    scan: Scan,
    approved: &BTreeSet<String>,
    uid: u32,
) -> Result<BTreeMap<String, Outcome>, String> {
    // Only locally enumerated entries are used for deletion. Fail before the
    // first unlink if a file changed, became busy or lost its eligibility.
    let files: BTreeMap<_, _> = scan.files.into_iter().map(|f| (f.token(), f)).collect();
    if !approved.iter().all(|id| files.contains_key(id)) {
        return Err(
            "coffee: system files changed or became busy. Kept the batch. Rerun clean system."
                .into(),
        );
    }
    let mut results = BTreeMap::new();
    for token in approved {
        let file = &files[token];
        let outcome = if received_signal().is_some() {
            Outcome::Cancelled { partial: false }
        } else {
            let options = DeleteOptions {
                expected_root: Some(file.parent),
                expected_target: file.identity,
                expected_uid: uid,
                guard: None,
            };
            let parent = file.path.parent().expect("fixed parent");
            let leaf = Path::new(file.path.file_name().expect("regular file"));
            if file.identity.is_dir() && !special::installer_eligible(&file.path, &file.identity) {
                results.insert(
                    token.clone(),
                    Outcome::Skipped {
                        reason: "installer eligibility changed".into(),
                    },
                );
                continue;
            }
            match delete_verified_beneath(parent, leaf, &options) {
                Ok(d) => Outcome::Removed {
                    logical: d.estimate.logical,
                    allocated: d.estimate.allocated,
                    files: d.estimate.files,
                    shared_links: d.estimate.shared_links,
                },
                Err(e) => Outcome::Failed {
                    error: e.message,
                    partial: e.partial,
                },
            }
        };
        results.insert(token.clone(), outcome);
    }
    Ok(results)
}

fn handle() -> Result<(), String> {
    if current_uid() != 0 {
        return Err("coffee: use coffee clean system from your normal account.".into());
    }
    let _signals = SignalGuard::install();
    let mut input = Vec::new();
    std::io::stdin()
        .lock()
        .take(1024 * 1024 + 1)
        .read_to_end(&mut input)
        .map_err(|e| e.to_string())?;
    if input.len() > 1024 * 1024 {
        return Err("coffee: system request too large. Rerun cleanup.".into());
    }
    let request: Request = serde_json::from_slice(&input)
        .map_err(|_| "coffee: malformed system request. Rerun cleanup.")?;
    request.validate()?;
    let scan = scan::collect()?;
    let reply = match request.approved {
        None => Reply::Preview(scan),
        Some(ids) => Reply::Applied(apply(scan, &ids, 0)?),
    };
    serde_json::to_writer(std::io::stdout().lock(), &reply).map_err(|e| e.to_string())
}

/// Hidden entry point. Neither the environment nor stdin selects roots or ages.
pub fn run_helper() -> ExitCode {
    match handle() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{}", ui::text::sanitize_terminal(&e));
            ExitCode::FAILURE
        }
    }
}

fn invoke(approved: Option<BTreeSet<String>>) -> Result<Reply, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let verified = verify_current_executable(&exe)?;
    let request = Request {
        version: 1,
        approved,
    };
    request.validate()?;
    let mut cmd = Command::new(resolve_sudo_program());
    cmd.args(["-n", "--"])
        .arg(verified)
        .arg(HELPER)
        .current_dir("/")
        .env_clear()
        .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin");
    let mut opts = BoundedRunOptions::new(TIMEOUT, 16 * 1024 * 1024, HELPER);
    opts.stdin_bytes = Some(serde_json::to_vec(&request).map_err(|e| e.to_string())?);
    let out = run_bounded(cmd, opts)?;
    if !out.success || out.stdout_truncated || out.timed_out || out.cancelled {
        let detail = ui::text::sanitize_terminal(&String::from_utf8_lossy(&out.stderr));
        return Err(format!(
            "coffee: macOS system helper did not complete. Retry clean system from a terminal. {}",
            detail.trim()
        ));
    }
    serde_json::from_slice(&out.stdout)
        .map_err(|_| "coffee: incomplete system helper response. Rerun clean system -n.".into())
}

fn protected(whitelist: &Whitelist, path: &Path) -> bool {
    // Whitelist already protects ancestors and descendants of a match.
    whitelist.check_physical(path, None).is_some()
        || path.strip_prefix("/private/var").is_ok_and(|rel| {
            whitelist
                .check_physical(&Path::new("/var").join(rel), None)
                .is_some()
        })
}

fn note(out: &mut DiscoveryOutput, code: &str, message: String) {
    out.warnings.push(Warning {
        scope: Some(Scope::System),
        code: code.into(),
        message,
    });
}

pub(crate) fn discover(input: &PlanBuildInput<'_>, processes: &ProcessSnapshot) -> DiscoveryOutput {
    let mut out = DiscoveryOutput::default();
    let mut local = false;
    let result = match invoke(None) {
        Ok(Reply::Preview(scan)) => Ok(scan),
        Err(_) if input.dry_run => {
            local = true;
            note(&mut out, "system-preview", "Limited to readable macOS files. For a full preview, run `sudo -v` and rerun `coffee clean system --dry-run`.".into());
            scan::collect()
        }
        Err(error) => Err(error),
        _ => Err("coffee: expected a system preview. Retry clean system.".into()),
    };
    let scan = match result {
        Ok(scan) => scan,
        Err(message) => {
            out.incomplete = true;
            note(&mut out, "system-unavailable", message);
            return out;
        }
    };
    if let Some(count) = special::snapshots() {
        note(
            &mut out,
            "local-snapshots",
            format!("Kept {count} local snapshots. Review with tmutil listlocalsnapshots /."),
        );
    }
    if !scan.protected.is_empty() {
        let count = scan.protected.len();
        let noun = if count == 1 { "location" } else { "locations" };
        note(
            &mut out,
            "system-protected",
            format!(
                "Skipped {count} macOS-protected system {noun} (SIP, Data Vault, or Full Disk Access). Run `coffee clean system --dry-run --verbose` to inspect."
            ),
        );
        for path in scan.protected {
            exclude(
                &mut out,
                Scope::System,
                path,
                ExclusionReason::UnknownProbe,
                "macOS-protected (SIP, Data Vault, or Full Disk Access)",
            );
        }
    }
    if !scan.unreadable.is_empty() {
        out.incomplete = !local;
        let count = scan.unreadable.len();
        let noun = if count == 1 { "location" } else { "locations" };
        note(
            &mut out,
            "system-unreadable",
            format!(
                "Could not inspect {count} system {noun} due to an I/O error. Run `coffee clean system --dry-run --verbose` to inspect."
            ),
        );
        for path in scan.unreadable {
            exclude(
                &mut out,
                Scope::System,
                path,
                ExclusionReason::UnknownProbe,
                "macOS denied or interrupted inspection",
            );
        }
    }
    if scan.limited {
        out.incomplete = true;
        note(
            &mut out,
            "system-limit",
            "System scan reached its limit. Rerun clean system for remaining files.".into(),
        );
    }
    if scan.busy > 0 {
        let noun = if scan.busy == 1 { "file" } else { "files" };
        note(
            &mut out,
            "system-busy",
            format!("Kept {} open system {noun}.", scan.busy),
        );
    }
    for f in scan.files {
        if protected(&input.config.whitelist, &f.path) {
            exclude(
                &mut out,
                Scope::System,
                f.path,
                ExclusionReason::Whitelisted,
                "protected by coffee whitelist",
            );
            continue;
        }
        if !processes.holders_for_target(&f.path, &[]).is_empty() {
            exclude(
                &mut out,
                Scope::System,
                f.path,
                ExclusionReason::ActiveProcess,
                "file in use",
            );
            continue;
        }
        let token = f.token();
        out.actions.push(Action {
            id: ActionId(format!("system-{}", out.actions.len())),
            scope: Scope::System,
            kind: ActionKind::Remove,
            target: TargetRef {
                root: f.path.parent().unwrap().into(),
                relative: f.path.file_name().unwrap().into(),
                identity: f.identity,
                kind: if f.identity.is_dir() {
                    TargetKind::Directory
                } else {
                    TargetKind::RegularFile
                },
            },
            display: format!("{} ({})", f.label, f.path.display()),
            estimate: f.estimate,
            proof: Proof::CachePath {
                target_id: f.label,
                canonical_path: f.path,
            },
            guards: vec![
                Guard::NotWhitelisted {
                    config_fingerprint: input.config.fingerprint.clone(),
                },
                Guard::TargetSpecific {
                    name: "system-identity".into(),
                    evidence: token,
                },
            ],
            sink: Sink::DirectDelete,
            owner: None,
            dependencies: vec![],
            timeout: TIMEOUT,
        });
    }
    out
}

fn authorize(
    plan: &Plan,
    opts: &ExecuteOptions<'_>,
) -> Result<BTreeMap<ActionId, Outcome>, String> {
    opts.config
        .verify_unchanged(opts.home)
        .map_err(|e| e.message)?;
    let mut ids = BTreeMap::new();
    for action in plan.actions.iter().filter(|a| a.scope == Scope::System) {
        if protected(&opts.config.whitelist, &action.target.full_path()) {
            return Err("coffee: system whitelist changed. Rerun cleanup.".into());
        }
        let token = action
            .guards
            .iter()
            .find_map(|g| match g {
                Guard::TargetSpecific { name, evidence } if name == "system-identity" => {
                    Some(evidence.clone())
                }
                _ => None,
            })
            .ok_or("coffee: missing system file identity. Rerun cleanup.")?;
        ids.insert(token, action.id.clone());
    }
    let Reply::Applied(mut results) = invoke(Some(ids.keys().cloned().collect()))? else {
        return Err("coffee: expected system cleanup results. Check clean system -n.".into());
    };
    ids.into_iter()
        .map(|(key, id)| {
            results
                .remove(&key)
                .map(|v| (id, v))
                .ok_or_else(|| "coffee: missing system result. Check clean system -n.".into())
        })
        .collect()
}

pub(crate) fn execute(plan: &Plan, opts: &ExecuteOptions<'_>) -> BTreeMap<ActionId, Outcome> {
    authorize(plan, opts).unwrap_or_else(|error| {
        plan.actions
            .iter()
            .filter(|a| a.scope == Scope::System)
            .enumerate()
            .map(|(i, a)| {
                (
                    a.id.clone(),
                    if i == 0 {
                        Outcome::Failed {
                            error: error.clone(),
                            partial: true,
                        }
                    } else {
                        Outcome::Skipped {
                            reason: "system batch stopped".into(),
                        }
                    },
                )
            })
            .collect()
    })
}
