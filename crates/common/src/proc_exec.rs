//! Shared subprocess pipe-draining, process-group termination, bounded execution,
//! and async-signal-safe `SIGINT`/`SIGTERM` handling.

use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

const READ_BUF_BYTES: usize = 16 * 1024;
const KILL_POLL_INTERVAL: Duration = Duration::from_millis(10);
const WAIT_POLL_INTERVAL: Duration = Duration::from_millis(15);
const DEFAULT_KILL_GRACE: Duration = Duration::from_millis(200);

/// Global signal slot set by our POSIX SIGINT/SIGTERM handler.
static SIGNAL_RECEIVED: AtomicI32 = AtomicI32::new(0);
/// Nesting depth of active [`SignalGuard`]s so nested guards do not wipe a pending signal.
static SIGNAL_GUARD_DEPTH: AtomicUsize = AtomicUsize::new(0);

#[cfg(unix)]
extern "C" fn handle_signal(sig: libc::c_int) {
    SIGNAL_RECEIVED.store(sig, Ordering::Relaxed);
}

/// Return the raw POSIX signal number (`SIGINT`/`SIGTERM`) captured by an active
/// [`SignalGuard`], if any.
pub fn received_signal() -> Option<i32> {
    match SIGNAL_RECEIVED.load(Ordering::Relaxed) {
        0 => None,
        sig => Some(sig),
    }
}

/// Read one UTF-8 line without retrying `EINTR` once a [`SignalGuard`] has
/// observed `SIGINT` or `SIGTERM`. Standard `BufRead::read_line` loops on
/// `ErrorKind::Interrupted`, which swallows Ctrl-C at interactive prompts.
pub fn read_line_interruptible<R: std::io::BufRead>(
    reader: &mut R,
    out: &mut String,
) -> io::Result<usize> {
    let mut bytes = Vec::new();
    loop {
        let buf = match reader.fill_buf() {
            Ok(b) => b,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => {
                if received_signal().is_some() {
                    return Err(err);
                }
                continue;
            }
            Err(err) => return Err(err),
        };
        if buf.is_empty() {
            break;
        }
        if let Some(pos) = buf.iter().position(|&b| b == b'\n') {
            bytes.extend_from_slice(&buf[..=pos]);
            reader.consume(pos + 1);
            break;
        }
        let len = buf.len();
        bytes.extend_from_slice(buf);
        reader.consume(len);
    }
    let text =
        String::from_utf8(bytes).map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
    let read = text.len();
    out.push_str(&text);
    Ok(read)
}

/// RAII guard installing `SIGINT` and `SIGTERM` handlers and restoring prior
/// dispositions on drop. Nested guards preserve any signal already delivered.
#[cfg(unix)]
pub struct SignalGuard {
    prev_int: libc::sigaction,
    prev_term: libc::sigaction,
}

#[cfg(unix)]
impl SignalGuard {
    /// Probes run in separate process groups. Let the runner reap the group
    /// before delivering an interrupt to the CLI with its original disposition.
    pub fn during_probes<T>(checks: impl FnOnce() -> T) -> T {
        let guard = Self::install();
        let result = checks();
        drop(guard);
        if let Some(sig) = received_signal() {
            // SAFETY: only SIGINT and SIGTERM can be recorded by handle_signal.
            unsafe { libc::raise(sig) };
        }
        result
    }

    pub fn install() -> Self {
        if SIGNAL_GUARD_DEPTH.fetch_add(1, Ordering::Relaxed) == 0 {
            SIGNAL_RECEIVED.store(0, Ordering::Relaxed);
        }
        // SAFETY: zeroed `sigaction` is valid before setting handler and mask.
        let mut sa: libc::sigaction = unsafe { std::mem::zeroed() };
        sa.sa_sigaction = handle_signal as *const () as usize;
        // SAFETY: `sigemptyset` initializes `sa_mask`.
        unsafe {
            libc::sigemptyset(&mut sa.sa_mask);
        }
        sa.sa_flags = 0;

        // SAFETY: zeroed buffers written by `sigaction`.
        let mut prev_int: libc::sigaction = unsafe { std::mem::zeroed() };
        let mut prev_term: libc::sigaction = unsafe { std::mem::zeroed() };
        // SAFETY: installing an async-signal-safe handler writing an AtomicI32.
        let rc_int = unsafe { libc::sigaction(libc::SIGINT, &sa, &mut prev_int) };
        let rc_term = unsafe { libc::sigaction(libc::SIGTERM, &sa, &mut prev_term) };
        if rc_int != 0 || rc_term != 0 {
            eprintln!("coffee: warning: failed to install signal handler");
        }
        Self {
            prev_int,
            prev_term,
        }
    }
}

#[cfg(unix)]
impl Drop for SignalGuard {
    fn drop(&mut self) {
        // SAFETY: restoring prior `sigaction` structs captured in `install`.
        unsafe {
            let _ = libc::sigaction(libc::SIGINT, &self.prev_int, std::ptr::null_mut());
            let _ = libc::sigaction(libc::SIGTERM, &self.prev_term, std::ptr::null_mut());
        }
        SIGNAL_GUARD_DEPTH.fetch_sub(1, Ordering::Relaxed);
    }
}

/// Configuration for [`run_bounded`].
pub struct BoundedRunOptions<'a> {
    pub stdin_bytes: Option<Vec<u8>>,
    pub timeout: Duration,
    pub max_output_bytes: usize,
    fail_on_overflow: bool,
    pub kill_grace: Duration,
    pub cancel: Option<&'a AtomicBool>,
    pub check_signal: bool,
    pub label: &'a str,
}

impl<'a> BoundedRunOptions<'a> {
    fn cancelled(&self) -> bool {
        (self.check_signal && received_signal().is_some())
            || self.cancel.is_some_and(|flag| flag.load(Ordering::Relaxed))
    }

    pub fn new(timeout: Duration, max_output_bytes: usize, label: &'a str) -> Self {
        Self {
            stdin_bytes: None,
            timeout,
            max_output_bytes,
            fail_on_overflow: false,
            kill_grace: DEFAULT_KILL_GRACE,
            cancel: None,
            check_signal: true,
            label,
        }
    }
}

/// Captured bounded output of a subprocess managed by [`run_bounded`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoundedOutput {
    pub exit_code: Option<i32>,
    pub signal: Option<i32>,
    pub success: bool,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub stdout_truncated: bool,
    pub stderr_truncated: bool,
    pub timed_out: bool,
    pub cancelled: bool,
    pub elapsed: Duration,
}

impl BoundedOutput {
    fn cancelled_immediately() -> Self {
        Self {
            exit_code: None,
            signal: None,
            success: false,
            stdout: Vec::new(),
            stderr: Vec::new(),
            stdout_truncated: false,
            stderr_truncated: false,
            timed_out: false,
            cancelled: true,
            elapsed: Duration::ZERO,
        }
    }
}

/// Drain all pipes under the same deadline as the isolated process group.
pub fn run_bounded(cmd: Command, opts: BoundedRunOptions<'_>) -> Result<BoundedOutput, String> {
    let label = opts.label;
    run_optional(cmd, opts)?
        .ok_or_else(|| format!("coffee: could not find {label}; check the executable path"))
}

/// Homebrew inventory distinguishes an absent optional executable from a failed probe.
pub fn run_optional(
    mut cmd: Command,
    opts: BoundedRunOptions<'_>,
) -> Result<Option<BoundedOutput>, String> {
    match run_with_busy_retry(&mut cmd, &opts) {
        Ok(output) => Ok(Some(output)),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(format!("coffee: failed to run {}: {err}", opts.label)),
    }
}

/// Short read-only probes must return complete output or an error. Commands
/// that build or modify anything have their own timeout and capture policy.
pub fn probe(cmd: &mut Command) -> io::Result<BoundedOutput> {
    probe_with_limits(cmd, Duration::from_secs(5), 256 * 1024)
}

fn probe_with_limits(
    cmd: &mut Command,
    timeout: Duration,
    cap: usize,
) -> io::Result<BoundedOutput> {
    let mut opts = BoundedRunOptions::new(timeout, cap, "probe");
    opts.fail_on_overflow = true;
    opts.check_signal = SIGNAL_GUARD_DEPTH.load(Ordering::Relaxed) != 0;
    let out = run_with_busy_retry(cmd, &opts)?;
    if out.cancelled {
        return Err(io::ErrorKind::Interrupted.into());
    }
    if out.timed_out {
        return Err(io::Error::new(
            io::ErrorKind::TimedOut,
            format!("probe timed out after {timeout:?}, check the executable on PATH"),
        ));
    }
    Ok(out)
}

fn run_with_busy_retry(
    cmd: &mut Command,
    opts: &BoundedRunOptions<'_>,
) -> io::Result<BoundedOutput> {
    // Linux can briefly return ETXTBSY for a just-written executable when
    // another thread forks concurrently before O_CLOEXEC closes the writer fd.
    let mut attempts = 0;
    loop {
        match run_inner(cmd, opts) {
            Err(err) if err.kind() == io::ErrorKind::ExecutableFileBusy && attempts < 3 => {
                attempts += 1;
                std::thread::sleep(Duration::from_millis(5 * attempts));
            }
            result => return result,
        }
    }
}

fn run_inner(cmd: &mut Command, opts: &BoundedRunOptions<'_>) -> io::Result<BoundedOutput> {
    if opts.cancelled() {
        return Ok(BoundedOutput::cancelled_immediately());
    }
    cmd.stdin(if opts.stdin_bytes.is_some() {
        Stdio::piped()
    } else {
        Stdio::null()
    })
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .process_group(0);

    let start = Instant::now();
    let mut child = cmd.spawn()?;
    let mut stdout = Capture::default();
    let mut stderr = Capture::default();
    let wait = monitor(&mut child, opts, start, &mut stdout, &mut stderr);
    let interrupted = matches!(wait, Ok(None));
    let was_cancelled = interrupted && opts.cancelled();
    let status = match wait {
        Ok(Some(status)) => status,
        Ok(None) => terminate_and_reap(&mut child, opts.kill_grace, true)?,
        Err(err) => {
            let _ = terminate_and_reap(&mut child, opts.kill_grace, true);
            return Err(err);
        }
    };
    if interrupted {
        stdout = Capture::default();
        stderr = Capture::default();
    }
    Ok(BoundedOutput {
        exit_code: status.code(),
        signal: status.signal(),
        success: !interrupted && status.success(),
        stdout: stdout.bytes,
        stderr: stderr.bytes,
        stdout_truncated: stdout.truncated,
        stderr_truncated: stderr.truncated,
        timed_out: interrupted && !was_cancelled,
        cancelled: was_cancelled,
        elapsed: start.elapsed(),
    })
}

fn monitor(
    child: &mut Child,
    opts: &BoundedRunOptions<'_>,
    start: Instant,
    stdout: &mut Capture,
    stderr: &mut Capture,
) -> io::Result<Option<ExitStatus>> {
    let mut input = opts.stdin_bytes.as_deref().unwrap_or_default();
    // A grandchild may retain a pipe after its parent exits. Keep the leader
    // unreaped until EOF so the group ID stays reserved for timeout cleanup.
    for fd in [
        child.stdin.as_ref().map(AsRawFd::as_raw_fd),
        child.stdout.as_ref().map(AsRawFd::as_raw_fd),
        child.stderr.as_ref().map(AsRawFd::as_raw_fd),
    ]
    .into_iter()
    .flatten()
    {
        // SAFETY: these are open, exclusively owned parent pipe ends.
        let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
        if flags == -1 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } == -1
        {
            return Err(io::Error::last_os_error());
        }
    }
    loop {
        if opts.fail_on_overflow && (stdout.truncated || stderr.truncated) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "probe output exceeded {} bytes on one stream, check the executable on PATH",
                    opts.max_output_bytes
                ),
            ));
        }
        if input.is_empty() {
            child.stdin.take();
        }
        if child.stdin.is_none() && child.stdout.is_none() && child.stderr.is_none() {
            if let Some(status) = child.try_wait()? {
                return Ok(Some(status));
            }
        }
        let remaining = opts.timeout.saturating_sub(start.elapsed());
        if opts.cancelled() || remaining.is_zero() {
            return Ok(None);
        }

        let mut pipes = [
            poll_fd(&child.stdin, libc::POLLOUT),
            poll_fd(&child.stdout, libc::POLLIN),
            poll_fd(&child.stderr, libc::POLLIN),
        ];
        // Once the pipes close, poll has nothing to wake on. Most short
        // probes exit just after EOF, so avoid a full tick per tool.
        let interval = if pipes.iter().all(|pipe| pipe.fd < 0) {
            Duration::from_millis(1)
        } else {
            WAIT_POLL_INTERVAL
        };
        let ms = remaining.min(interval).as_millis().max(1) as i32;
        // SAFETY: poll writes only revents in this live array. Negative
        // descriptors are ignored for streams that already reached EOF.
        let rc = unsafe { libc::poll(pipes.as_mut_ptr(), pipes.len() as libc::nfds_t, ms) };
        if rc < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(err);
        }
        if pipes[0].revents != 0 {
            if let Some(pipe) = &mut child.stdin {
                match pipe.write(&input[..input.len().min(READ_BUF_BYTES)]) {
                    Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
                    Ok(n) => input = &input[n..],
                    Err(err) if err.kind() == io::ErrorKind::BrokenPipe => input = &[],
                    Err(err) if transient(&err) => {}
                    Err(err) => return Err(err),
                }
            }
        }
        if pipes[1].revents != 0 {
            stdout.drain(&mut child.stdout, opts.max_output_bytes)?;
        }
        if pipes[2].revents != 0 {
            stderr.drain(&mut child.stderr, opts.max_output_bytes)?;
        }
    }
}

fn poll_fd(pipe: &Option<impl AsRawFd>, events: libc::c_short) -> libc::pollfd {
    libc::pollfd {
        fd: pipe.as_ref().map_or(-1, AsRawFd::as_raw_fd),
        events,
        revents: 0,
    }
}

fn transient(err: &io::Error) -> bool {
    matches!(
        err.kind(),
        io::ErrorKind::Interrupted | io::ErrorKind::WouldBlock
    )
}

#[derive(Default)]
struct Capture {
    bytes: Vec<u8>,
    truncated: bool,
}

impl Capture {
    // One chunk per poll keeps noisy streams from starving the other pipes.
    fn drain(&mut self, pipe: &mut Option<impl Read>, cap: usize) -> io::Result<()> {
        let Some(reader) = pipe else { return Ok(()) };
        let mut buf = [0; READ_BUF_BYTES];
        match reader.read(&mut buf) {
            Ok(0) => *pipe = None,
            Ok(n) => {
                let keep = n.min(cap.saturating_sub(self.bytes.len()));
                self.bytes.extend_from_slice(&buf[..keep]);
                self.truncated |= keep < n;
            }
            Err(err) if transient(&err) => {}
            Err(err) => return Err(err),
        }
        Ok(())
    }
}

/// Signal the child's isolated process group (`process_group(0)`) with
/// `SIGTERM`, wait up to `grace`, and escalate to `SIGKILL`.
///
/// When `always_sigkill` is `true`, `SIGKILL` is sent after sleeping `grace`
/// even if the group leader exited, so grandchildren that ignored `SIGTERM`
/// cannot survive. When `false`, escalation is skipped if the child exits
/// during the grace window.
pub fn terminate_process_group(child: &mut Child, grace: Duration, always_sigkill: bool) {
    #[cfg(unix)]
    {
        if let Ok(pgid) = i32::try_from(child.id()) {
            if pgid > 0 {
                // Contract: caller must spawn the child with `process_group(0)`,
                // so `-pgid` targets only its isolated process group.
                unsafe {
                    libc::kill(-pgid, libc::SIGTERM);
                }
                if always_sigkill {
                    std::thread::sleep(grace);
                    // SAFETY: see contract above.
                    unsafe {
                        libc::kill(-pgid, libc::SIGKILL);
                    }
                } else {
                    let deadline = Instant::now()
                        .checked_add(grace)
                        .unwrap_or_else(|| Instant::now() + Duration::from_secs(60));
                    let mut exited = false;
                    while Instant::now() < deadline {
                        if let Ok(Some(_)) = child.try_wait() {
                            exited = true;
                            break;
                        }
                        std::thread::sleep(KILL_POLL_INTERVAL);
                    }
                    if !exited {
                        // SAFETY: see above.
                        unsafe {
                            libc::kill(-pgid, libc::SIGKILL);
                        }
                    }
                }
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = (grace, always_sigkill);
        let _ = child.kill();
    }
}

/// Terminate the child's process group and reap the child process.
pub fn terminate_and_reap(
    child: &mut Child,
    grace: Duration,
    always_sigkill: bool,
) -> io::Result<ExitStatus> {
    terminate_process_group(child, grace, always_sigkill);
    child.wait()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probes_preserve_failure_status_and_accept_exact_limits() {
        let cmd = &mut Command::new("sh");
        cmd.args(["-c", "printf ok; printf no >&2; exit 7"]);
        let out = probe_with_limits(cmd, Duration::from_secs(2), 2).unwrap();
        assert_eq!(out.exit_code, Some(7));
        assert_eq!(out.stdout, b"ok");
        assert_eq!(out.stderr, b"no");
    }

    #[test]
    fn probes_reject_either_oversized_stream_before_parsing_or_waiting() {
        for script in ["printf abc; sleep 5", "printf abc >&2; sleep 5"] {
            let cmd = &mut Command::new("sh");
            cmd.args(["-c", script]);
            let err = probe_with_limits(cmd, Duration::from_secs(2), 2).unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        }
    }

    #[test]
    fn probes_discard_partial_versions_after_timeout() {
        let cmd = &mut Command::new("sh");
        cmd.args(["-c", "printf v1; sleep 3 & exit 0"]);
        let err = probe_with_limits(cmd, Duration::from_millis(150), 128).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::TimedOut);
    }

    #[test]
    fn deadline_covers_inherited_pipes_after_leader_exits() {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "sleep 3 & exit 0"]);
        let opts = BoundedRunOptions::new(Duration::from_millis(150), 128, "pipe test");
        let start = Instant::now();
        let out = run_bounded(cmd, opts).unwrap();
        assert!(out.timed_out && !out.success);
        assert!(start.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn large_duplex_input_is_drained_even_after_the_capture_limit() {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "cat; printf done >&2"]);
        let mut opts = BoundedRunOptions::new(Duration::from_secs(5), 4096, "duplex test");
        opts.stdin_bytes = Some(vec![42; 1024 * 1024]);
        let out = run_bounded(cmd, opts).unwrap();
        assert!(out.success && out.stdout_truncated && !out.stderr_truncated);
        assert_eq!(out.stdout, vec![42; 4096]);
        assert_eq!(out.stderr, b"done");
    }

    #[test]
    fn read_line_interruptible_stops_on_signal_instead_of_retrying_eintr() {
        struct InterruptOnce;
        impl io::BufRead for InterruptOnce {
            fn fill_buf(&mut self) -> io::Result<&[u8]> {
                Err(io::Error::from(io::ErrorKind::Interrupted))
            }
            fn consume(&mut self, _amt: usize) {}
        }
        impl io::Read for InterruptOnce {
            fn read(&mut self, _buf: &mut [u8]) -> io::Result<usize> {
                Err(io::Error::from(io::ErrorKind::Interrupted))
            }
        }

        let _guard = SignalGuard::install();
        SIGNAL_RECEIVED.store(libc::SIGINT, Ordering::Relaxed);
        let mut line = String::new();
        let err = read_line_interruptible(&mut InterruptOnce, &mut line).unwrap_err();
        SIGNAL_RECEIVED.store(0, Ordering::Relaxed);
        assert_eq!(err.kind(), io::ErrorKind::Interrupted);

        let mut ok_reader = io::Cursor::new(b"yes\nrest");
        let mut ok_line = String::new();
        assert_eq!(
            read_line_interruptible(&mut ok_reader, &mut ok_line).unwrap(),
            4
        );
        assert_eq!(ok_line, "yes\n");
    }
}
