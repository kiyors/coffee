use super::*;

// ---------------------------------------------------------------------------
// User-side verification and sudo client
// ---------------------------------------------------------------------------

/// Metadata checked before passing the current executable to `sudo`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExecutableMeta {
    pub uid: u32,
    pub mode: u32,
    pub is_regular_file: bool,
}

/// Verify that the executable is safe to elevate via `sudo`:
/// - absolute path
/// - regular file (not a symlink, directory, or FIFO)
/// - owned by root (`uid == 0`)
/// - not group-writable or world-writable (`mode & 0o022 == 0`)
pub fn verify_executable_meta(path: &Path, meta: &ExecutableMeta) -> Result<(), String> {
    if !path.is_absolute() {
        return Err(format!(
            "coffee: refusing to elevate relative executable path `{}`; install coffee system-wide first",
            path.display()
        ));
    }
    if !meta.is_regular_file {
        return Err(format!(
            "coffee: refusing to elevate non-regular executable `{}`; install coffee system-wide (for example via a Nix profile)",
            path.display()
        ));
    }
    if meta.uid != 0 {
        return Err(format!(
            "coffee: refusing to run `sudo` on user-owned executable `{}` (uid {}); install coffee system-wide (for example via a root-owned Nix profile) before using --system or --all-users",
            path.display(),
            meta.uid
        ));
    }
    if meta.mode & 0o022 != 0 {
        return Err(format!(
            "coffee: refusing to run `sudo` on writable executable `{}` (mode {:04o}); remove group/world write permissions or reinstall system-wide",
            path.display(),
            meta.mode & 0o7777
        ));
    }
    Ok(())
}

/// Resolve `exe_path` to its physical executable and verify ownership/mode.
///
/// Resolving first supports launchers that are root-owned symlinks in a system
/// profile (`/run/current-system/sw/bin/coffee`): we verify and elevate the
/// resolved store path itself, never a user-modifiable link. The resolved path
/// must be an absolute, regular, root-owned file not writable by group/other.
pub fn verify_current_executable(exe_path: &Path) -> Result<PathBuf, String> {
    if !exe_path.is_absolute() {
        return Err(format!(
            "coffee: executable path `{}` must be absolute before elevation",
            exe_path.display()
        ));
    }
    let resolved = std::fs::canonicalize(exe_path).map_err(|err| {
        format!(
            "coffee: cannot resolve executable `{}` before elevation: {err}",
            exe_path.display()
        )
    })?;
    let stat = capture_identity(&resolved).map_err(|err| {
        format!(
            "coffee: cannot verify executable `{}` before elevation: {err}",
            resolved.display()
        )
    })?;
    let meta = ExecutableMeta {
        uid: stat.uid,
        mode: stat.identity.mode,
        is_regular_file: stat.is_file() && !stat.is_symlink(),
    };
    verify_executable_meta(&resolved, &meta)?;
    Ok(resolved)
}

/// Build the fixed `sudo` argv spec invoking the verified executable's hidden helper.
///
/// The isolated helper process cannot read the foreground terminal.
pub fn build_sudo_helper_spec(
    verified_exe: &Path,
    timeout: Duration,
) -> Result<CommandSpec, String> {
    if !verified_exe.is_absolute() {
        return Err(format!(
            "coffee: helper executable path `{}` must be absolute",
            verified_exe.display()
        ));
    }
    let exe_str = verified_exe.to_str().ok_or_else(|| {
        format!(
            "coffee: helper executable path `{}` is not valid UTF-8",
            verified_exe.display()
        )
    })?;
    let args = vec![
        "-n".into(),
        "--".into(),
        exe_str.into(),
        HELPER_SUBCOMMAND.into(),
    ];

    Ok(CommandSpec {
        program: resolve_sudo_program(),
        args,
        env: reduced_nix_env(None),
        timeout,
        max_output_bytes: MAX_HELPER_RESPONSE_BYTES,
    })
}

/// Format an actionable error message when `sudo` fails to authenticate.
pub fn classify_sudo_failure(exit_code: Option<i32>, stderr: &str, is_tty: bool) -> String {
    let lower = stderr.to_ascii_lowercase();
    let needs_pw = lower.contains("password is required")
        || lower.contains("a terminal is required")
        || lower.contains("no tty present")
        || lower.contains("sorry, try again");
    if needs_pw && !is_tty {
        return "coffee: sudo requires authentication and no TTY is available; rerun from an interactive terminal (note: --yes never bypasses sudo)".into();
    }
    if needs_pw {
        return "coffee: sudo authentication failed; retry interactively (coffee never handles sudo passwords)".into();
    }
    let trimmed = stderr.trim();
    if trimmed.is_empty() {
        format!("coffee: privileged __nix-helper failed (exit code {exit_code:?})")
    } else {
        format!("coffee: privileged __nix-helper failed (exit code {exit_code:?}): {trimmed}")
    }
}

/// Parse and validate a [`HelperResponse`] returned on stdout by `__nix-helper`.
pub fn parse_helper_response(stdout: &[u8]) -> Result<HelperResponse, String> {
    let resp: HelperResponse = serde_json::from_slice(stdout)
        .map_err(|err| format!("coffee: failed to parse __nix-helper response JSON: {err}"))?;
    if resp.schema_version != HELPER_PROTOCOL_VERSION {
        return Err(format!(
            "coffee: unsupported __nix-helper response schema version {}; expected {HELPER_PROTOCOL_VERSION}",
            resp.schema_version
        ));
    }
    Ok(resp)
}

/// Invoke the verified `coffee __nix-helper` via `sudo` with JSON on stdin.
///
/// Never handles sudo passwords, never bypasses sudo with `--yes`, enforces a
/// timeout, streams stdin concurrently so large payloads cannot deadlock, and
/// bounds stdout/stderr capture.
pub fn invoke_helper(
    exe_path: &Path,
    request: &HelperRequest,
    is_tty: bool,
    timeout: Duration,
) -> Result<HelperResponse, String> {
    request.validate()?;
    let verified = verify_current_executable(exe_path)?;
    let spec = build_sudo_helper_spec(&verified, timeout)?;
    let payload = serde_json::to_vec(request)
        .map_err(|err| format!("coffee: failed to serialize __nix-helper request JSON: {err}"))?;

    let mut cmd = Command::new(&spec.program);
    cmd.args(&spec.args)
        .env_clear()
        .envs(spec.env.iter().map(|(k, v)| (k.as_str(), v.as_str())));

    let mut opts = crate::safety::proc_exec::BoundedRunOptions::new(
        timeout,
        spec.max_output_bytes,
        "__nix-helper",
    );
    opts.stdin_bytes = Some(payload);
    let out = crate::safety::proc_exec::run_bounded(cmd, opts)?;

    if out.cancelled {
        return Err("coffee: interrupted while waiting for the Nix helper".into());
    }
    if out.timed_out {
        return Err(format!(
            "coffee: privileged __nix-helper timed out after {}s",
            timeout.as_secs()
        ));
    }
    if out.stdout_truncated {
        return Err(format!(
            "coffee: privileged __nix-helper response exceeded {} bytes; narrow the scope and rerun",
            spec.max_output_bytes
        ));
    }

    // If stdout contains a valid HelperResponse, prefer it even on nonzero exit
    // (since StalePlan=1, Partial=1, Refused=4, Error=2 all return structured JSON).
    if !out.stdout.is_empty() {
        if let Ok(resp) = parse_helper_response(&out.stdout) {
            return Ok(resp);
        }
    }

    if !out.success {
        let stderr_str = String::from_utf8_lossy(&out.stderr);
        return Err(classify_sudo_failure(out.exit_code, &stderr_str, is_tty));
    }

    parse_helper_response(&out.stdout)
}

/// Injectable client abstraction for the privileged `__nix-helper` boundary.
pub trait NixHelperClient: Sync {
    /// Send a read-only `plan` request to the helper and return its structured response.
    fn plan(&self, request: &HelperRequest) -> Result<HelperResponse, String>;

    /// Send an `execute` request carrying sealed expected identities.
    fn execute(&self, request: &HelperRequest) -> Result<HelperResponse, String>;
}

/// Production helper client invoking the verified current executable via `sudo`.
#[derive(Debug, Clone)]
pub struct SudoHelperClient {
    exe_path: PathBuf,
    is_tty: bool,
    timeout: Duration,
}

impl SudoHelperClient {
    /// Construct a client for a pre-resolved executable path.
    pub fn new(exe_path: PathBuf, is_tty: bool, timeout: Duration) -> Self {
        Self {
            exe_path,
            is_tty,
            timeout,
        }
    }

    /// Authenticate before the progress renderer starts. Each invocation rechecks the executable.
    pub fn from_current_exe(is_tty: bool, timeout: Duration) -> Result<Self, String> {
        let exe_path = std::env::current_exe().map_err(|err| {
            format!(
                "coffee: cannot resolve current executable for `{HELPER_SUBCOMMAND}`: {err}; install coffee on PATH and rerun"
            )
        })?;
        let exe_path = verify_current_executable(&exe_path)?;
        if is_tty {
            // A password prompt in the helper's separate process group can
            // stop on SIGTTIN. Only sudo itself reads the foreground terminal.
            let status = Command::new(resolve_sudo_program())
                .arg("-v")
                .env_clear()
                .envs(reduced_nix_env(None))
                .stdout(std::process::Stdio::null())
                .status()
                .map_err(|e| format!("coffee: cannot validate sudo credentials ({e}). Use --user-only to skip system cleanup."))?;
            if !status.success() {
                return Err("coffee: sudo validation failed. Retry or use --user-only to skip system cleanup.".into());
            }
        }
        Ok(Self::new(exe_path, is_tty, timeout))
    }
}

impl NixHelperClient for SudoHelperClient {
    fn plan(&self, request: &HelperRequest) -> Result<HelperResponse, String> {
        if request.mode != HelperMode::Plan {
            return Err(
                "coffee: internal error: helper `plan` client received a non-plan request".into(),
            );
        }
        invoke_helper(&self.exe_path, request, self.is_tty, self.timeout)
    }

    fn execute(&self, request: &HelperRequest) -> Result<HelperResponse, String> {
        if request.mode != HelperMode::Execute {
            return Err(
                "coffee: internal error: helper `execute` client received a non-execute request"
                    .into(),
            );
        }
        invoke_helper(&self.exe_path, request, self.is_tty, self.timeout)
    }
}

/// Maximum accepted `__nix-helper` request size on stdin (4 MiB).
const MAX_HELPER_REQUEST_BYTES: u64 = 4 * 1024 * 1024;

/// Production entry point for the hidden `coffee __nix-helper` subcommand.
///
/// Reads a bounded JSON request from stdin, uses fixed production paths only,
/// writes one JSON response document to stdout, and returns the helper exit code.
pub fn run_nix_helper_stdio() -> i32 {
    let _signals = crate::safety::proc_exec::SignalGuard::install();
    let mut input = Vec::new();
    let read_result = io::stdin()
        .lock()
        .take(MAX_HELPER_REQUEST_BYTES + 1)
        .read_to_end(&mut input);
    if let Err(err) = read_result {
        let resp = HelperResponse::error(
            HelperMode::Plan,
            HelperStatus::Error,
            format!("coffee: failed to read `{HELPER_SUBCOMMAND}` request from stdin: {err}"),
        );
        return emit_helper_response(&resp);
    }
    if input.len() as u64 > MAX_HELPER_REQUEST_BYTES {
        let resp = HelperResponse::error(
            HelperMode::Plan,
            HelperStatus::Error,
            format!(
                "coffee: `{HELPER_SUBCOMMAND}` request exceeds the {} byte limit",
                MAX_HELPER_REQUEST_BYTES
            ),
        );
        return emit_helper_response(&resp);
    }

    let runner = SystemCommandRunner;
    let env = HelperEnv::production(&runner, DEFAULT_OWNER_TIMEOUT);
    let (resp, _code) = handle_helper_json(&input, &env);
    emit_helper_response(&resp)
}

fn emit_helper_response(resp: &HelperResponse) -> i32 {
    match serde_json::to_string(resp) {
        Ok(text) => {
            let mut stdout = io::stdout().lock();
            if stdout
                .write_all(text.as_bytes())
                .and_then(|_| stdout.write_all(b"\n"))
                .and_then(|_| stdout.flush())
                .is_err()
            {
                return 2;
            }
            resp.status.exit_code()
        }
        Err(err) => {
            eprintln!("coffee: failed to serialize `{HELPER_SUBCOMMAND}` response: {err}");
            2
        }
    }
}
