//! Owner-command runner implementing the section 8.6 contract for Nix store
//! commands (`nix store gc` and `nix-store --optimise`).
//!
//! Guarantees:
//! - Direct spawn with fixed argv; never invokes a shell.
//! - Reduced fixed environment (`PATH`, `LC_ALL=C`, `LANG=C`).
//! - Child executes in its own process group (`pgid == pid`).
//! - Timeout and cancellation kill the entire process group and reap it.
//! - Bounded stdout/stderr capture (default 1 MiB per stream); excess is drained
//!   so pipes never deadlock.
//! - Zero fallback deletion on failure, timeout, or unparsable output.

use super::assert_no_forbidden_nix_command;
use crate::safety::proc_exec::{received_signal, run_bounded, BoundedRunOptions};
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

/// Default timeout for Nix owner commands (30 minutes).
pub const DEFAULT_OWNER_TIMEOUT: Duration = Duration::from_secs(30 * 60);

/// Default per-stream capture limit (1 MiB).
pub const DEFAULT_MAX_OUTPUT_BYTES: usize = 1024 * 1024;

/// Fixed minimal `PATH` for owner commands.
pub const FIXED_PATH: &str =
    "/run/current-system/sw/bin:/nix/var/nix/profiles/default/bin:/usr/bin:/bin:/usr/sbin:/sbin";

/// Grace period between `SIGTERM` and `SIGKILL` when aborting a process group.
const KILL_GRACE: Duration = Duration::from_millis(200);

/// Fully specified owner-command invocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandSpec {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    pub timeout: Duration,
    pub max_output_bytes: usize,
}

impl CommandSpec {
    /// Build a command spec with the reduced fixed Nix environment.
    pub fn nix(program: PathBuf, args: Vec<String>, timeout: Duration) -> Self {
        Self {
            program,
            args,
            env: reduced_nix_env(None),
            timeout,
            max_output_bytes: DEFAULT_MAX_OUTPUT_BYTES,
        }
    }
}

/// Reduced fixed environment passed to owner commands (no inherited user/coffee env).
pub fn reduced_nix_env(path_override: Option<&str>) -> Vec<(String, String)> {
    vec![
        (
            "PATH".to_string(),
            path_override.unwrap_or(FIXED_PATH).to_string(),
        ),
        ("LC_ALL".to_string(), "C".to_string()),
        ("LANG".to_string(), "C".to_string()),
    ]
}

/// Captured bounded result of an owner command execution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandOutput {
    pub exit_code: Option<i32>,
    pub signal: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub stdout_truncated: bool,
    pub stderr_truncated: bool,
    pub timed_out: bool,
    pub cancelled: bool,
    pub elapsed: Duration,
}

impl CommandOutput {
    pub fn succeeded(&self) -> bool {
        !self.timed_out && !self.cancelled && self.exit_code == Some(0) && self.signal.is_none()
    }

    pub fn stdout_lossy(&self) -> String {
        String::from_utf8_lossy(&self.stdout).into_owned()
    }

    pub fn stderr_lossy(&self) -> String {
        String::from_utf8_lossy(&self.stderr).into_owned()
    }
}

/// Abstraction over running owner commands so tests can inject fake runners.
pub trait OwnerCommandRunner: Send + Sync {
    fn run(&self, spec: &CommandSpec, cancel: Option<&AtomicBool>)
        -> Result<CommandOutput, String>;
}

/// Production owner-command runner enforcing no-shell, reduced env, process-group
/// isolation, timeout/cancellation group kill, and bounded output capture.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemCommandRunner;

impl OwnerCommandRunner for SystemCommandRunner {
    fn run(
        &self,
        spec: &CommandSpec,
        cancel: Option<&AtomicBool>,
    ) -> Result<CommandOutput, String> {
        assert_no_forbidden_nix_command(&spec.program, &spec.args)?;

        if received_signal().is_some()
            || cancel.is_some_and(|flag| flag.load(std::sync::atomic::Ordering::Relaxed))
        {
            return Ok(CommandOutput {
                exit_code: None,
                signal: None,
                stdout: Vec::new(),
                stderr: Vec::new(),
                stdout_truncated: false,
                stderr_truncated: false,
                timed_out: false,
                cancelled: true,
                elapsed: Duration::ZERO,
            });
        }

        let mut cmd = Command::new(&spec.program);
        cmd.args(&spec.args)
            .env_clear()
            .envs(spec.env.iter().map(|(k, v)| (k.as_str(), v.as_str())));

        let label = format!("owner command `{}`", spec.program.display());
        let mut opts = BoundedRunOptions::new(spec.timeout, spec.max_output_bytes, &label);
        opts.kill_grace = KILL_GRACE;
        opts.cancel = cancel;

        let out = run_bounded(cmd, opts)?;
        Ok(CommandOutput {
            exit_code: out.exit_code,
            signal: out.signal,
            stdout: out.stdout,
            stderr: out.stderr,
            stdout_truncated: out.stdout_truncated,
            stderr_truncated: out.stderr_truncated,
            timed_out: out.timed_out,
            cancelled: out.cancelled,
            elapsed: out.elapsed,
        })
    }
}

/// Parse reported freed bytes from `nix store gc` output.
///
/// Recognizes lines such as `42 store paths deleted, 123.45 MiB freed`.
/// - Returns `Ok(None)` when no summary line is present (for example empty output).
/// - Returns `Ok(Some(bytes))` when a valid summary line is present.
/// - Returns `Err` when a summary line is present but cannot be parsed cleanly.
pub fn parse_nix_store_gc_output(stdout: &[u8], stderr: &[u8]) -> Result<Option<u64>, String> {
    let mut parsed: Option<u64> = None;

    for stream in [stdout, stderr] {
        let text = String::from_utf8_lossy(stream);
        for line in text.lines() {
            let trimmed = line.trim();
            let rest = trimmed
                .split_once("store paths deleted,")
                .or_else(|| trimmed.split_once("store path deleted,"))
                .map(|(_, rest)| rest);
            if let Some(rest) = rest {
                let freed_part = rest.trim().strip_suffix("freed").ok_or_else(|| {
                    format!("coffee: unparsable `nix store gc` summary line: `{trimmed}`")
                })?;
                let bytes = parse_size_with_unit(freed_part.trim()).ok_or_else(|| {
                    format!("coffee: unparsable byte count in `nix store gc` summary: `{trimmed}`")
                })?;
                parsed = Some(bytes);
            }
        }
    }

    Ok(parsed)
}

fn parse_size_with_unit(input: &str) -> Option<u64> {
    let mut parts = input.split_whitespace();
    let num_str = parts.next()?;
    let unit = parts.next().unwrap_or("B");
    if parts.next().is_some() {
        return None;
    }
    // Reject signs and scientific notation (`+10`, `-0.0`, `1e3`).
    if num_str.is_empty()
        || !num_str.bytes().all(|b| b.is_ascii_digit() || b == b'.')
        || num_str.bytes().filter(|&b| b == b'.').count() > 1
        || num_str == "."
    {
        return None;
    }

    let value: f64 = num_str.parse().ok()?;
    if !value.is_finite() || value < 0.0 {
        return None;
    }

    let multiplier: f64 = match unit {
        "B" | "bytes" => 1.0,
        "KiB" => 1024.0,
        "MiB" => 1024.0 * 1024.0,
        "GiB" => 1024.0 * 1024.0 * 1024.0,
        "TiB" => 1024.0 * 1024.0 * 1024.0 * 1024.0,
        "PiB" => 1024.0 * 1024.0 * 1024.0 * 1024.0 * 1024.0,
        "KB" => 1000.0,
        "MB" => 1000.0 * 1000.0,
        "GB" => 1000.0 * 1000.0 * 1000.0,
        "TB" => 1000.0 * 1000.0 * 1000.0 * 1000.0,
        "PB" => 1000.0 * 1000.0 * 1000.0 * 1000.0 * 1000.0,
        _ => return None,
    };

    let bytes = (value * multiplier).round();
    if !bytes.is_finite() || bytes < 0.0 || bytes >= (u64::MAX as f64) {
        return None;
    }
    Some(bytes as u64)
}

#[cfg(test)]
mod tests;
