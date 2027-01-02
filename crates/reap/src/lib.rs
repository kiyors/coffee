//! Detection and signalling of stale, orphaned developer processes.
//!
//! A candidate is a process adopted by init/`launchd` (PPID 1) after its
//! original parent exited, alive past `min_age`, and exceeding `min_cpu` or
//! `min_memory`. Guards run in layers so system daemons, ancestors, and other
//! users' processes are never signalled.

use clap::Args;
use common::notify;
use std::time::Duration;
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, Signal, System};
use ui::{self, glyph, Printer};

/// Delay between the two process samples used to compute CPU delta.
const CPU_SAMPLE_DELAY: Duration = Duration::from_millis(500);

/// Arguments for `coffee reap-zombies`.
#[derive(Debug, Args)]
pub struct ReapArgs {
    /// Command-line fragments to match (can be provided multiple times)
    #[arg(short, long = "target", default_value = "jest-worker")]
    pub targets: Vec<String>,

    /// Minimum process age in seconds
    #[arg(long, default_value_t = 300)]
    pub min_age: u64,

    /// Minimum CPU usage percentage
    #[arg(long, default_value_t = 10.0)]
    pub min_cpu: f32,

    /// Also reap candidates using at least this much memory, even when idle
    /// (0 disables the memory check). Accepts suffixes, e.g. 512M, 4G
    #[arg(long, default_value = "0", value_parser = parse_memory)]
    pub min_memory: u64,

    /// Seconds to wait after SIGTERM before sending SIGKILL
    #[arg(long, default_value_t = 2)]
    pub grace_period: u64,

    /// Only print matching processes; do not send signals
    #[arg(short = 'n', long, default_value_t = false)]
    pub dry_run: bool,

    /// Suppress start, summary, and no-match output
    #[arg(short, long, default_value_t = false)]
    pub quiet: bool,

    /// Do not send a macOS notification after reaping processes
    #[arg(long, default_value_t = false, hide = cfg!(not(target_os = "macos")))]
    pub no_notify: bool,
}

impl ReapArgs {
    /// The read-only policy used by `coffee doctor --reap-candidates`, matching
    /// the background launchd agent's thresholds.
    pub fn background_agent_policy() -> Self {
        Self {
            targets: vec![
                "jest-worker".into(),
                "typescript/lib/tsc.js".into(),
                "node_modules/.bin/tsc".into(),
                "esbuild".into(),
                "rust-analyzer".into(),
                "chromium".into(),
                "playwright".into(),
            ],
            min_age: 900,
            min_cpu: 25.0,
            min_memory: 1024 * 1024 * 1024,
            grace_period: 5,
            dry_run: true,
            quiet: true,
            no_notify: true,
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        if !self.min_cpu.is_finite() || self.min_cpu < 0.0 {
            return Err("coffee: --min-cpu must be a non-negative number".into());
        }
        if self.min_age == 0 {
            return Err("coffee: --min-age must be at least 1 second".into());
        }
        if self.min_cpu == 0.0 && self.min_memory == 0 {
            return Err(
                "coffee: --min-cpu and --min-memory cannot both be 0: that would match every \
                 process. Raise one of them."
                    .into(),
            );
        }
        Ok(())
    }
}

/// Parse a memory size such as `512M`, `4G`, or a plain byte count.
pub fn parse_memory(raw: &str) -> Result<u64, String> {
    let trimmed = raw.trim();
    let (digits, multiplier) = match trimmed.chars().last() {
        Some('K' | 'k') => (&trimmed[..trimmed.len() - 1], 1024u64),
        Some('M' | 'm') => (&trimmed[..trimmed.len() - 1], 1024 * 1024),
        Some('G' | 'g') => (&trimmed[..trimmed.len() - 1], 1024 * 1024 * 1024),
        Some('T' | 't') => (&trimmed[..trimmed.len() - 1], 1024 * 1024 * 1024 * 1024),
        _ => (trimmed, 1),
    };

    digits
        .parse::<u64>()
        .map(|value| value.saturating_mul(multiplier))
        .map_err(|_| format!("invalid memory size: {raw} (try 512M, 4G or a byte count)"))
}

/// `everything()` is required on macOS so both `cmd()` and `cpu_usage()` populate.
fn refresh_kind() -> ProcessRefreshKind {
    ProcessRefreshKind::everything()
}

/// Executable prefixes owned by the operating system.
///
/// On Linux, `/usr/bin` holds user-installed and distro developer tools too, so
/// only daemon/library prefixes are blocked while `PROTECTED_NAMES` guards
/// critical services under `/usr/bin`.
#[cfg(target_os = "macos")]
const SYSTEM_EXE_PREFIXES: &[&str] = &["/System/", "/usr/", "/sbin/", "/Library/Apple/"];

#[cfg(not(target_os = "macos"))]
const SYSTEM_EXE_PREFIXES: &[&str] = &["/sbin/", "/usr/sbin/", "/usr/lib/", "/usr/libexec/"];

/// Process names that are never reapable, regardless of targets.
#[cfg(target_os = "macos")]
const PROTECTED_NAMES: &[&str] = &[
    "kernel_task",
    "launchd",
    "launchctl",
    "loginwindow",
    "WindowServer",
    "SystemUIServer",
    "Dock",
    "Finder",
    "securityd",
    "sshd",
    "sudo",
    "mds",
    "mds_stores",
    "mdworker_shared",
    "diskarbitrationd",
    "opendirectoryd",
    "cfprefsd",
    "coreaudiod",
    "coreaudiod_agent",
    "powerd",
    "hidd",
];

#[cfg(not(target_os = "macos"))]
const PROTECTED_NAMES: &[&str] = &[
    "systemd",
    "init",
    "kthreadd",
    "sshd",
    "sudo",
    "dbus-daemon",
    "NetworkManager",
    "pipewire",
    "wireplumber",
    "Xorg",
    "wayland",
    "journald",
    "udevd",
];

/// Whether an executable path belongs to the operating system.
pub fn is_system_executable(exe: &str) -> bool {
    SYSTEM_EXE_PREFIXES
        .iter()
        .any(|prefix| exe.starts_with(prefix))
}

/// Whether a process is structurally off-limits to the reaper.
pub fn is_protected_name(name: &str) -> bool {
    PROTECTED_NAMES.iter().any(|p| p.eq_ignore_ascii_case(name))
}

#[derive(Debug)]
pub struct Candidate {
    pub pid: Pid,
    pub start_time: u64,
    pub name: String,
    pub command: String,
    pub cpu_usage: f32,
    pub age: u64,
    pub memory: u64,
    pub exe: String,
}

/// The full command line of a process, joined with spaces.
pub fn command_line(process: &sysinfo::Process) -> String {
    process
        .cmd()
        .iter()
        .map(|part| part.to_string_lossy())
        .collect::<Vec<_>>()
        .join(" ")
}

/// Case-insensitive substring match against any non-empty target.
pub fn command_matches(command: &str, targets: &[String]) -> bool {
    let command = command.to_lowercase();
    targets
        .iter()
        .map(|target| target.trim().to_lowercase())
        .any(|target| !target.is_empty() && command.contains(&target))
}

/// Sample the process table twice so CPU usage reflects a real delta.
pub fn sample_processes() -> System {
    let mut system = System::new();
    system.refresh_processes_specifics(ProcessesToUpdate::All, true, refresh_kind());
    std::thread::sleep(CPU_SAMPLE_DELAY);
    system.refresh_processes_specifics(ProcessesToUpdate::All, true, refresh_kind());
    system
}

fn protected_pids(system: &System) -> Vec<Pid> {
    let self_pid = Pid::from_u32(std::process::id());
    let mut chain = Vec::new();
    let mut current = self_pid;
    let mut hops = 0;

    while let Some(process) = system.process(current) {
        chain.push(current);
        match process.parent() {
            Some(parent) if parent != current && hops < 128 => {
                current = parent;
                hops += 1;
            }
            _ => break,
        }
    }

    chain
}

/// Collect the processes matching the reaping policy.
pub fn find_candidates(system: &System, args: &ReapArgs) -> Vec<Candidate> {
    let normalized_targets: Vec<String> = args
        .targets
        .iter()
        .map(|target| target.trim().to_lowercase())
        .filter(|target| !target.is_empty())
        .collect();
    if normalized_targets.is_empty() {
        return Vec::new();
    }

    let ancestors = protected_pids(system);
    // Fail closed if the current process cannot be resolved, so UID isolation is never bypassed.
    let Some(own_uid) = system
        .process(Pid::from_u32(std::process::id()))
        .and_then(|process| process.user_id())
    else {
        return Vec::new();
    };

    let mut candidates: Vec<Candidate> = system
        .processes()
        .iter()
        .filter_map(|(pid, process)| {
            if ancestors.contains(pid) {
                return None;
            }

            let exe = process.exe().map(|path| path.display().to_string());
            if exe.as_deref().is_some_and(is_system_executable) {
                return None;
            }

            let name = process.name().to_string_lossy().into_owned();
            if is_protected_name(&name) {
                return None;
            }

            if process.user_id() != Some(own_uid) {
                return None;
            }

            if process.parent().is_none_or(|parent| parent.as_u32() != 1) {
                return None;
            }

            let cpu_usage = process.cpu_usage();
            let age = process.run_time();
            let memory = process.memory();

            let cpu_hot = args.min_cpu > 0.0 && cpu_usage >= args.min_cpu;
            let memory_hungry = args.min_memory > 0 && memory >= args.min_memory;
            if age < args.min_age || !(cpu_hot || memory_hungry) {
                return None;
            }

            let command = command_line(process);
            let command_lower = command.to_lowercase();
            if !normalized_targets
                .iter()
                .any(|target| command_lower.contains(target))
            {
                return None;
            }

            Some(Candidate {
                pid: *pid,
                start_time: process.start_time(),
                name,
                command,
                cpu_usage,
                age,
                memory,
                exe: exe.unwrap_or_default(),
            })
        })
        .collect();

    candidates.sort_by(|a, b| {
        b.cpu_usage
            .total_cmp(&a.cpu_usage)
            .then(b.memory.cmp(&a.memory))
            .then(a.pid.cmp(&b.pid))
    });

    candidates
}

/// Whether any process already in `system` has a command line containing `fragment`.
pub fn any_process_matches(system: &System, fragment: &str) -> bool {
    let needle = fragment.trim().to_lowercase();
    if needle.is_empty() {
        return false;
    }
    system
        .processes()
        .values()
        .any(|process| command_line(process).to_lowercase().contains(&needle))
}

impl Candidate {
    fn label(&self) -> String {
        if self.name.chars().count() > 2 {
            return self.name.clone();
        }

        std::path::Path::new(&self.exe)
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| self.name.clone())
    }
}

fn candidate_table(candidates: &[Candidate], out: &Printer) {
    if out.is_quiet() {
        return;
    }

    let rows: Vec<Vec<String>> = candidates
        .iter()
        .map(|candidate| {
            vec![
                ui::text::sanitize_terminal(&candidate.label()),
                candidate.pid.as_u32().to_string(),
                format!("{}s", candidate.age),
                format!("{:.1}%", candidate.cpu_usage),
                ui::human_bytes(candidate.memory),
                ui::text::sanitize_terminal(&candidate.exe),
            ]
        })
        .collect();

    ui::table_styled(
        &["Process", "PID", "Age", "CPU", "Memory", "Executable"],
        &rows,
        &[
            ui::Align::Left,
            ui::Align::Right,
            ui::Align::Right,
            ui::Align::Right,
            ui::Align::Right,
            ui::Align::Left,
        ],
        out.stdout_palette(),
    );
}

/// Terminate every candidate: `SIGTERM`, wait, then `SIGKILL` what is left.
pub fn run(args: &ReapArgs) -> bool {
    let out = Printer::quiet(args.quiet);
    let pal = out.stdout_palette();

    if let Err(error) = args.validate() {
        out.fatal(error);
        return false;
    }

    out.heading("coffee reap-zombies");
    out.note("Scanning for stale orphaned processes...");

    let mut system = sample_processes();
    let candidates = find_candidates(&system, args);

    if candidates.is_empty() {
        out.info(format!(
            "No candidates found (age ≥ {}s, CPU ≥ {:.1}%, memory ≥ {}, targets: {})",
            args.min_age,
            args.min_cpu,
            ui::human_bytes(args.min_memory),
            args.targets.join(", ")
        ));
        return true;
    }

    out.warn(format!("Found {} orphaned process(es):", candidates.len()));
    candidate_table(&candidates, &out);
    for candidate in &candidates {
        let cmd = ui::text::sanitize_terminal(&candidate.command);
        out.line(format!("  {}", pal.dim(&cmd)));
    }

    if args.dry_run {
        out.dry_run(format!("Would reap {} process(es).", candidates.len()));
        return true;
    }

    let mut pending = Vec::new();
    let mut failed = 0;

    for candidate in &candidates {
        let still_same_process = system
            .process(candidate.pid)
            .is_some_and(|process| process.start_time() == candidate.start_time);

        let sent = still_same_process
            && system
                .process(candidate.pid)
                .and_then(|process| process.kill_with(Signal::Term))
                .unwrap_or(false);

        if sent {
            pending.push(candidate);
        } else {
            failed += 1;
            out.failure(format!("Failed to send SIGTERM to PID {}", candidate.pid));
        }
    }

    if !pending.is_empty() && args.grace_period > 0 {
        std::thread::sleep(Duration::from_secs(args.grace_period));
    }

    let pids: Vec<Pid> = pending.iter().map(|candidate| candidate.pid).collect();
    if !pids.is_empty() {
        system.refresh_processes(ProcessesToUpdate::Some(&pids), true);
    }

    let mut reaped = 0;
    let mut forced = 0;

    for candidate in pending {
        match system.process(candidate.pid) {
            None => reaped += 1,
            Some(process) if process.start_time() != candidate.start_time => reaped += 1,
            Some(process) if process.kill_with(Signal::Kill).unwrap_or(false) => {
                reaped += 1;
                forced += 1;
            }
            Some(_) => {
                failed += 1;
                out.failure(format!("Failed to send SIGKILL to PID {}", candidate.pid));
            }
        }
    }

    out.rule();
    let marker = if failed > 0 {
        pal.yellow(glyph::WARN)
    } else {
        pal.green(glyph::OK)
    };
    out.line(format!(
        "{marker} Reaped {} orphaned process(es) ({} required SIGKILL).",
        pal.bold(&reaped.to_string()),
        forced
    ));

    if forced > 0 {
        out.warn(format!(
            "{forced} process(es) ignored SIGTERM and were force-killed"
        ));
    }

    if reaped > 0 && !args.no_notify {
        notify::send(
            "System Maintainer",
            &format!("Reaped {reaped} stale orphaned process(es)"),
        );
    }

    failed == 0
}

#[cfg(test)]
mod tests {
    use super::{
        command_matches, is_protected_name, is_system_executable, parse_memory, protected_pids,
        refresh_kind, sample_processes, ReapArgs,
    };
    use std::time::Duration;
    use sysinfo::{ProcessesToUpdate, System};

    fn reap_args() -> ReapArgs {
        ReapArgs {
            targets: vec!["jest-worker".into()],
            min_age: 300,
            min_cpu: 10.0,
            min_memory: 0,
            grace_period: 2,
            dry_run: false,
            quiet: false,
            no_notify: false,
        }
    }

    #[test]
    fn command_lines_are_actually_populated() {
        let mut system = System::new();
        system.refresh_processes_specifics(ProcessesToUpdate::All, true, refresh_kind());

        let own = sysinfo::Pid::from_u32(std::process::id());
        let cmd = system
            .process(own)
            .expect("the current process must be listed")
            .cmd()
            .to_vec();

        assert!(!cmd.is_empty());

        let joined = cmd
            .iter()
            .map(|part| part.to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join(" ");
        let current_exe_name = std::env::current_exe()
            .ok()
            .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
            .unwrap_or_else(|| "reap".to_string());
        assert!(
            joined.contains(&current_exe_name),
            "expected {current_exe_name:?} in the command line, got: {joined}"
        );
    }

    #[test]
    fn sampling_sees_a_live_cpu_burner() {
        let mut burner = std::process::Command::new("/bin/sh")
            .args(["-c", "while :; do :; done"])
            .spawn()
            .expect("spawn a CPU burner");

        let pid = sysinfo::Pid::from_u32(burner.id());
        let mut seen = None;

        for attempt in 0..5 {
            std::thread::sleep(Duration::from_millis(300));
            let system = sample_processes();

            if let Some(process) = system.process(pid) {
                let joined = process
                    .cmd()
                    .iter()
                    .map(|part| part.to_string_lossy().into_owned())
                    .collect::<Vec<_>>()
                    .join(" ");

                if !joined.is_empty() && process.cpu_usage() > 0.0 {
                    seen = Some(joined);
                    break;
                }

                if attempt == 4 {
                    seen = Some(joined);
                }
            }
        }

        let _ = burner.kill();
        let _ = burner.wait();

        let joined = seen.expect("the burner must appear in the process table");
        assert!(!joined.is_empty());
    }

    #[test]
    fn target_matching_is_case_insensitive() {
        assert!(command_matches(
            "/opt/homebrew/bin/node Jest-Worker/index.js",
            &["jest-worker".into()]
        ));
    }

    #[test]
    fn empty_targets_do_not_match_everything() {
        assert!(!command_matches("node server.js", &["  ".into()]));
        assert!(!command_matches("node server.js", &[]));
    }

    #[test]
    fn any_non_empty_target_can_match() {
        assert!(command_matches(
            "node node_modules/.bin/tsc --watch",
            &["jest-worker".into(), "node_modules/.bin/tsc".into()]
        ));
    }

    #[test]
    fn targets_are_trimmed_before_matching() {
        assert!(command_matches(
            "node esbuild --service",
            &["  esbuild ".into()]
        ));
    }

    #[test]
    fn system_executables_are_never_reapable() {
        #[cfg(target_os = "macos")]
        let protected = [
            "/usr/libexec/sshd-keygen-wrapper",
            "/System/Library/CoreServices/Finder.app/Contents/MacOS/Finder",
            "/usr/bin/securityd",
            "/sbin/launchd",
            "/Library/Apple/usr/bin/SoftwareUpdate",
        ];
        #[cfg(not(target_os = "macos"))]
        let protected = [
            "/sbin/init",
            "/usr/sbin/sshd",
            "/usr/lib/systemd/systemd",
            "/usr/libexec/dbus-daemon",
        ];

        for exe in protected {
            assert!(is_system_executable(exe), "{exe} should be protected");
        }

        for exe in [
            "/opt/homebrew/bin/node",
            "/Users/gaurav/dotfiles/node_modules/.bin/esbuild",
            "/nix/store/abc-coffee-0.2.0/bin/coffee",
            "/bin/sh",
            "/bin/bash",
            "",
        ] {
            assert!(!is_system_executable(exe), "{exe} should be reapable");
        }
    }

    #[test]
    fn critical_daemon_names_are_never_reapable() {
        #[cfg(target_os = "macos")]
        let protected = [
            "launchd",
            "kernel_task",
            "WindowServer",
            "Dock",
            "sshd",
            "LAUNCHD",
            "dock",
        ];
        #[cfg(not(target_os = "macos"))]
        let protected = ["systemd", "init", "sshd", "sudo", "dbus-daemon", "SYSTEMD"];

        for name in protected {
            assert!(is_protected_name(name), "{name} should be protected");
        }

        for name in ["node", "jest-worker", "esbuild", "rust-analyzer", "tsc"] {
            assert!(!is_protected_name(name), "{name} should be reapable");
        }
    }

    #[test]
    fn the_reaper_never_targets_itself_or_an_ancestor() {
        let system = sample_processes();
        let ancestors = protected_pids(&system);

        assert!(ancestors.contains(&sysinfo::Pid::from_u32(std::process::id())));
        assert_ne!(ancestors, [] as [sysinfo::Pid; 0]);
        assert!(!ancestors.windows(2).any(|pair| pair[0] == pair[1]));
    }

    #[test]
    fn memory_sizes_are_parsed_with_suffixes() {
        assert_eq!(parse_memory("0").unwrap(), 0);
        assert_eq!(parse_memory("1024").unwrap(), 1024);
        assert_eq!(parse_memory("512M").unwrap(), 512 * 1024 * 1024);
        assert_eq!(parse_memory("4G").unwrap(), 4 * 1024 * 1024 * 1024);
        assert_eq!(parse_memory("1T").unwrap(), 1024 * 1024 * 1024 * 1024);
        assert_eq!(parse_memory(" 512m ").unwrap(), 512 * 1024 * 1024);

        assert!(parse_memory("abc").is_err());
        assert!(parse_memory("12x").is_err());
        assert!(parse_memory("M").is_err());
    }

    #[test]
    fn matching_nothing_at_all_is_rejected() {
        let mut args = reap_args();
        args.min_cpu = 0.0;
        args.min_memory = 0;
        assert!(args.validate().is_err());

        args.min_cpu = 0.0;
        args.min_memory = 1024;
        assert!(args.validate().is_ok());

        args.min_cpu = 5.0;
        args.min_memory = 0;
        assert!(args.validate().is_ok());
    }

    #[test]
    fn args_reject_invalid_thresholds() {
        let mut args = reap_args();

        assert!(args.validate().is_ok());

        args.min_cpu = f32::NAN;
        assert!(args.validate().is_err());

        args.min_cpu = -1.0;
        assert!(args.validate().is_err());

        args.min_cpu = 10.0;
        args.min_age = 0;
        assert!(args.validate().is_err());
    }

    #[test]
    fn the_background_policy_never_signals_anything() {
        let policy = ReapArgs::background_agent_policy();
        assert!(policy.dry_run);
        assert!(policy.quiet);
        assert!(policy.no_notify);
        assert!(policy.validate().is_ok());
    }
}
