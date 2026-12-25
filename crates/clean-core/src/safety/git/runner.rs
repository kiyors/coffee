use super::*;
use crate::safety::proc_exec::{run_bounded, BoundedRunOptions};

/// Maximum captured stdout/stderr per Git probe (256 KiB).
const MAX_GIT_OUTPUT_BYTES: usize = 256 * 1024;

/// Grace period between SIGTERM and SIGKILL when aborting a timed-out probe.
const KILL_GRACE: Duration = Duration::from_millis(150);

impl Default for SystemGitRunner {
    fn default() -> Self {
        Self {
            program: resolve_git_program(),
        }
    }
}

impl SystemGitRunner {
    pub fn with_program(program: PathBuf) -> Self {
        Self { program }
    }
}

fn resolve_git_program() -> PathBuf {
    for candidate in [
        "/run/current-system/sw/bin/git",
        "/usr/bin/git",
        "/bin/git",
        "/usr/local/bin/git",
    ] {
        let p = Path::new(candidate);
        if p.is_file() {
            return p.to_path_buf();
        }
    }
    PathBuf::from("git")
}

impl GitRunner for SystemGitRunner {
    fn run(
        &self,
        repo_dir: &Path,
        args: &[String],
        timeout: Duration,
        cancel: Option<&AtomicBool>,
    ) -> Result<GitOutput, String> {
        let mut full_args = fixed_git_prefix();
        full_args.extend(args.iter().cloned());

        let mut cmd = Command::new(&self.program);
        cmd.args(&full_args)
            .current_dir(repo_dir)
            .env_clear()
            .envs(reduced_git_env());

        let mut opts = BoundedRunOptions::new(timeout, MAX_GIT_OUTPUT_BYTES, "read-only git probe");
        opts.kill_grace = KILL_GRACE;
        opts.cancel = cancel;

        let out = run_bounded(cmd, opts)?;
        Ok(GitOutput {
            exit_code: out.exit_code,
            stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
            timed_out: out.timed_out,
            cancelled: out.cancelled,
            truncated: out.stdout_truncated || out.stderr_truncated,
        })
    }
}
