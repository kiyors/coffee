//! Read-only Homebrew Cask probing and owner-command execution contract.
//!
//! Guarantees (plan sections 8.6 and 9.3):
//! - Fixed direct argv spawn (no shell, no glob expansion).
//! - Safe reduced environment (`PATH`, `HOME`, `LC_ALL=C`, `LANG=C`,
//!   `HOMEBREW_NO_AUTO_UPDATE=1`, `HOMEBREW_NO_ENV_HINTS=1`).
//! - Child executes in its own process group (`pgid == pid`); timeout or
//!   cancellation kills the entire group and reaps it.
//! - Bounded stdout/stderr capture (1 MiB per stream).
//! - NEVER passes `--zap` and NEVER runs `brew cleanup`.
//! - If Homebrew is installed and a probe fails/times out/is malformed, discovery
//!   fails closed so coffee never directly deletes a potentially cask-managed app.
//! - After `brew uninstall --cask <token>` exits 0, Homebrew installed state is
//!   probed afresh before reporting success; failure skips all dependent data actions.

use super::inventory::InstalledApp;
use clean::plan::{DryRunMode, OutputParser, OwnerCommand};
use clean::safety::proc_exec::{run_optional, BoundedRunOptions};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

/// Default timeout for read-only Homebrew probes.
pub const DEFAULT_BREW_PROBE_TIMEOUT: Duration = Duration::from_secs(30);
/// Default timeout for `brew uninstall --cask <token>`.
pub const DEFAULT_BREW_UNINSTALL_TIMEOUT: Duration = Duration::from_secs(10 * 60);
/// Maximum captured bytes per stdout/stderr stream.
pub const DEFAULT_BREW_MAX_OUTPUT: usize = 1024 * 1024;
/// Fixed fallback `PATH` for spawning Homebrew safely.
pub const BREW_FIXED_PATH: &str = "/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin";

/// Result of running one fixed Homebrew command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrewCommandOutput {
    pub exit_code: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub timed_out: bool,
    pub cancelled: bool,
    pub not_found: bool,
}

impl BrewCommandOutput {
    pub fn succeeded(&self) -> bool {
        !self.not_found && !self.timed_out && !self.cancelled && self.exit_code == Some(0)
    }

    pub fn stdout_lossy(&self) -> String {
        String::from_utf8_lossy(&self.stdout).into_owned()
    }

    pub fn stderr_lossy(&self) -> String {
        String::from_utf8_lossy(&self.stderr).into_owned()
    }
}

/// Injectable runner for Homebrew commands (enables hermetic fake-`brew` tests).
pub trait CaskRunner: Send + Sync {
    fn program(&self) -> &Path;
    fn run(
        &self,
        args: &[String],
        timeout: Duration,
        cancel: Option<&AtomicBool>,
    ) -> Result<BrewCommandOutput, String>;
}

/// Production Homebrew runner enforcing no-shell, safe env, process-group timeout,
/// bounded output, and hard rejection of `--zap` / `cleanup`.
#[derive(Debug, Clone)]
pub struct SystemCaskRunner {
    program: PathBuf,
    home: PathBuf,
}

impl SystemCaskRunner {
    pub fn new(program: PathBuf, home: PathBuf) -> Self {
        Self { program, home }
    }

    /// Resolve a default `brew` binary from standard macOS Homebrew prefixes
    /// without relying on arbitrary user PATH manipulation.
    pub fn discover(home: &Path) -> Self {
        for candidate in ["/opt/homebrew/bin/brew", "/usr/local/bin/brew"] {
            let p = Path::new(candidate);
            if p.is_file() {
                return Self::new(p.to_path_buf(), home.to_path_buf());
            }
        }
        Self::new(PathBuf::from("brew"), home.to_path_buf())
    }
}

impl CaskRunner for SystemCaskRunner {
    fn program(&self) -> &Path {
        &self.program
    }

    fn run(
        &self,
        args: &[String],
        timeout: Duration,
        cancel: Option<&AtomicBool>,
    ) -> Result<BrewCommandOutput, String> {
        validate_brew_args(args)?;

        let mut cmd = Command::new(&self.program);
        cmd.args(args)
            .env_clear()
            .env("PATH", BREW_FIXED_PATH)
            .env("HOME", &self.home)
            .env("LC_ALL", "C")
            .env("LANG", "C")
            .env("HOMEBREW_NO_AUTO_UPDATE", "1")
            .env("HOMEBREW_NO_ENV_HINTS", "1")
            .env("HOMEBREW_NO_INSTALL_CLEANUP", "1");

        let mut opts = BoundedRunOptions::new(timeout, DEFAULT_BREW_MAX_OUTPUT, "Homebrew");
        opts.cancel = cancel;
        let Some(out) = run_optional(cmd, opts)? else {
            return Ok(BrewCommandOutput {
                exit_code: None,
                stdout: Vec::new(),
                stderr: Vec::new(),
                timed_out: false,
                cancelled: false,
                not_found: true,
            });
        };
        if out.stdout_truncated || out.stderr_truncated {
            return Err(
                "coffee: incomplete Homebrew output; check installed casks manually".into(),
            );
        }
        Ok(BrewCommandOutput {
            exit_code: out.exit_code,
            stdout: out.stdout,
            stderr: out.stderr,
            timed_out: out.timed_out,
            cancelled: out.cancelled,
            not_found: false,
        })
    }
}

/// Reject forbidden Homebrew flags/subcommands (`--zap`, `cleanup`).
pub fn validate_brew_args(args: &[String]) -> Result<(), String> {
    if args.iter().any(|a| a == "--zap" || a.starts_with("--zap=")) {
        return Err(
            "coffee: refused `--zap` on Homebrew cask uninstall (can delete user documents)"
                .to_string(),
        );
    }
    if args.iter().any(|a| a == "cleanup") {
        return Err("coffee: refused `brew cleanup` (deferred in v1)".to_string());
    }
    Ok(())
}

/// Validate a Homebrew cask token strictly before placing it in argv.
pub fn is_valid_cask_token(token: &str) -> bool {
    !token.is_empty()
        && token.len() <= 128
        && token.as_bytes()[0].is_ascii_alphanumeric()
        && token.bytes().all(|b| {
            b.is_ascii_lowercase()
                || b.is_ascii_digit()
                || matches!(b, b'-' | b'_' | b'@' | b'.' | b'+')
        })
}

/// Information about one installed Homebrew cask.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledCask {
    pub token: String,
    pub version: Option<String>,
    /// Exact `.app` bundle basenames declared in `brew info --json=v2` artifacts (if available).
    pub app_bundles: Vec<String>,
}

/// Outcome of probing Homebrew installed casks read-only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CaskInventory {
    /// Homebrew is not installed on this machine.
    Unavailable,
    /// Complete read-only snapshot of installed casks.
    Available(Vec<InstalledCask>),
    /// Homebrew was present, but probing failed/timed out/returned malformed output.
    ProbeFailed { reason: String },
}

impl CaskInventory {
    /// Find the proven cask token managing `app`, if any.
    pub fn find_cask_for_app<'a>(&'a self, app: &InstalledApp) -> Option<&'a InstalledCask> {
        let Self::Available(casks) = self else {
            return None;
        };
        let bundle_file_name = app
            .path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default();

        // A token can name a CLI, and a second copy of the app may be
        // installed in the user's home. Neither proves cask ownership.
        if app.relative.components().count() != 1 || app.root.file_name()? != "Applications" {
            return None;
        }
        let mut owners = casks
            .iter()
            .filter(|c| c.app_bundles.iter().any(|b| b == bundle_file_name));
        let first = owners.next()?;
        owners.next().is_none().then_some(first)
    }

    pub fn contains_token(&self, token: &str) -> bool {
        matches!(self, Self::Available(casks) if casks.iter().any(|c| c.token == token))
    }
}

mod execute;
mod probe;

pub use execute::{build_cask_uninstall_owner_command, execute_cask_uninstall};
pub use probe::{parse_brew_cask_info_json, parse_brew_list_cask_versions, probe_installed_casks};
