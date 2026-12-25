//! Shared subprocess pipe-draining, process-group termination, bounded execution,
//! and async-signal-safe `SIGINT`/`SIGTERM` handling.

use std::io::{self, Read, Write};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicUsize, Ordering};
use std::thread;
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

/// RAII guard installing `SIGINT` and `SIGTERM` handlers and restoring prior
/// dispositions on drop. Nested guards preserve any signal already delivered.
#[cfg(unix)]
pub struct SignalGuard {
    prev_int: libc::sigaction,
    prev_term: libc::sigaction,
}

#[cfg(unix)]
impl SignalGuard {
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
    pub kill_grace: Duration,
    pub cancel: Option<&'a AtomicBool>,
    pub check_signal: bool,
    pub label: &'a str,
}

impl<'a> BoundedRunOptions<'a> {
    pub fn new(timeout: Duration, max_output_bytes: usize, label: &'a str) -> Self {
        Self {
            stdin_bytes: None,
            timeout,
            max_output_bytes,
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

/// Spawn `cmd` in its own process group, stream optional stdin and drain
/// stdout/stderr concurrently with bounded capture, enforce timeout/cancel/signal
/// termination with guaranteed `SIGKILL` escalation, and join all helper threads.
pub fn run_bounded(mut cmd: Command, opts: BoundedRunOptions<'_>) -> Result<BoundedOutput, String> {
    let is_cancelled = || {
        (opts.check_signal && received_signal().is_some())
            || opts.cancel.is_some_and(|flag| flag.load(Ordering::Relaxed))
    };
    if is_cancelled() {
        return Ok(BoundedOutput::cancelled_immediately());
    }

    let has_stdin = opts.stdin_bytes.is_some();
    cmd.stdin(if has_stdin {
        Stdio::piped()
    } else {
        Stdio::null()
    })
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());

    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }

    let start = Instant::now();
    let mut child = cmd
        .spawn()
        .map_err(|err| format!("coffee: failed to spawn {}: {err}", opts.label))?;

    // Spawn stdin writer and stdout/stderr readers BEFORE waiting so large payloads
    // cannot deadlock on full pipe buffers and timeouts/signals always fire.
    let writer_thread = opts.stdin_bytes.and_then(|payload| {
        child.stdin.take().map(|mut pipe| {
            thread::spawn(move || {
                let _ = pipe.write_all(&payload);
                // Dropping `pipe` closes stdin so the child sees EOF.
            })
        })
    });

    let cap = opts.max_output_bytes;
    let stdout_thread = child
        .stdout
        .take()
        .map(|pipe| thread::spawn(move || read_bounded(pipe, cap)));
    let stderr_thread = child
        .stderr
        .take()
        .map(|pipe| thread::spawn(move || read_bounded(pipe, cap)));

    let mut timed_out = false;
    let mut cancelled = false;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) => {
                if is_cancelled() {
                    cancelled = true;
                    // Always SIGKILL after grace sleep so grandchildren ignoring SIGTERM cannot survive.
                    let st = terminate_and_reap(&mut child, opts.kill_grace, true)
                        .map_err(|err| format!("coffee: failed reaping {}: {err}", opts.label));
                    if let Err(err) = st {
                        join_all_io(writer_thread, stdout_thread, stderr_thread);
                        return Err(err);
                    }
                    break st.expect("checked Err above");
                }
                if start.elapsed() >= opts.timeout {
                    timed_out = true;
                    let st = terminate_and_reap(&mut child, opts.kill_grace, true)
                        .map_err(|err| format!("coffee: failed reaping {}: {err}", opts.label));
                    if let Err(err) = st {
                        join_all_io(writer_thread, stdout_thread, stderr_thread);
                        return Err(err);
                    }
                    break st.expect("checked Err above");
                }
                thread::sleep(WAIT_POLL_INTERVAL);
            }
            Err(err) => {
                let _ = terminate_and_reap(&mut child, opts.kill_grace, true);
                join_all_io(writer_thread, stdout_thread, stderr_thread);
                return Err(format!("coffee: failed waiting for {}: {err}", opts.label));
            }
        }
    };
    let elapsed = start.elapsed();

    if timed_out || cancelled {
        join_all_io(writer_thread, stdout_thread, stderr_thread);
        #[cfg(unix)]
        let signal = {
            use std::os::unix::process::ExitStatusExt;
            status.signal()
        };
        #[cfg(not(unix))]
        let signal = None;
        return Ok(BoundedOutput {
            exit_code: status.code(),
            signal,
            success: false,
            stdout: Vec::new(),
            stderr: Vec::new(),
            stdout_truncated: false,
            stderr_truncated: false,
            timed_out,
            cancelled,
            elapsed,
        });
    }

    if let Some(t) = writer_thread {
        let _ = t.join();
    }
    let (stdout, stdout_truncated) = join_reader(stdout_thread);
    let (stderr, stderr_truncated) = join_reader(stderr_thread);

    #[cfg(unix)]
    let signal = {
        use std::os::unix::process::ExitStatusExt;
        status.signal()
    };
    #[cfg(not(unix))]
    let signal = None;

    Ok(BoundedOutput {
        exit_code: status.code(),
        signal,
        success: status.success(),
        stdout,
        stderr,
        stdout_truncated,
        stderr_truncated,
        timed_out: false,
        cancelled: false,
        elapsed,
    })
}

fn join_reader(handle: Option<thread::JoinHandle<(Vec<u8>, bool)>>) -> (Vec<u8>, bool) {
    match handle {
        Some(h) => h.join().unwrap_or_else(|_| (Vec::new(), true)),
        None => (Vec::new(), false),
    }
}

fn join_all_io(
    writer: Option<thread::JoinHandle<()>>,
    stdout: Option<thread::JoinHandle<(Vec<u8>, bool)>>,
    stderr: Option<thread::JoinHandle<(Vec<u8>, bool)>>,
) {
    if let Some(t) = writer {
        let _ = t.join();
    }
    let _ = stdout.map(|t| t.join());
    let _ = stderr.map(|t| t.join());
}

/// Drain `reader` completely until EOF so a child process never blocks on a
/// full pipe buffer, retaining at most `limit` bytes and reporting truncation.
pub fn read_bounded<R: Read>(mut reader: R, limit: usize) -> (Vec<u8>, bool) {
    let mut captured = Vec::new();
    let mut truncated = false;
    let mut buf = [0u8; READ_BUF_BYTES];

    loop {
        match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                let remaining = limit.saturating_sub(captured.len());
                if remaining > 0 {
                    let take = remaining.min(n);
                    captured.extend_from_slice(&buf[..take]);
                    if take < n {
                        truncated = true;
                    }
                } else {
                    truncated = true;
                }
            }
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }

    (captured, truncated)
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
