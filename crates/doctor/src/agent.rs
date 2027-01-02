//! `coffee agent-doctor`: check the shared agent runtime setup.
//!
//! The language doctor explains toolchain mismatches. This companion checks
//! the environment agents rely on before they start editing: the agent PATH
//! and GNU userland on macOS, open-file limits, the scratch cache, isolated
//! worktrees, headless browser defaults, and NixOS runtime prerequisites.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;

use super::Env;

/// Arguments for `coffee agent-doctor`.
#[derive(Debug, Clone, Copy, Default)]
#[cfg_attr(feature = "system", derive(clap::Args))]
pub struct AgentDoctorArgs {
    /// Exit non-zero when a warning or failure is reported
    #[cfg_attr(feature = "system", arg(long, default_value_t = false))]
    pub strict: bool,

    /// Only print warnings and failures
    #[cfg_attr(feature = "system", arg(short, long, default_value_t = false))]
    pub quiet: bool,
}

/// The soft open-file limit the shared agent environment aims for.
const MIN_NOFILE: u64 = 65_536;

/// Recommended NixOS inotify limits for parallel agents and watch-heavy builds.
const NIXOS_INOTIFY_WATCHES: u64 = 1_048_576;
const NIXOS_INOTIFY_INSTANCES: u64 = 2_048;
const NIXOS_INOTIFY_QUEUED: u64 = 65_536;

/// Baseline tools agents expect on PATH in every shell.
const REQUIRED_TOOLS: &[&str] = &[
    "git",
    "rg",
    "fd",
    "jq",
    "yq",
    "gh",
    "sqlite3",
    "rsync",
    "zstd",
    "ffmpeg",
    "hyperfine",
    "socat",
    "lsof",
    "uv",
    "bun",
    "pnpm",
    "tmux",
    "cargo",
    "node",
];

/// Unprefixed tools that must resolve to GNU implementations on macOS.
const GNU_TOOLS: &[(&str, &str)] = &[
    ("sed", "GNU sed"),
    ("grep", "GNU grep"),
    ("find", "GNU findutils"),
    ("tar", "GNU tar"),
    ("awk", "GNU Awk"),
    ("diff", "GNU diffutils"),
    ("patch", "GNU patch"),
    ("time", "GNU Time"),
];

/// Markers whose presence identifies an agent or non-interactive shell.
const AGENT_MARKERS: &[&str] = &["CLAUDECODE", "CODEX_SANDBOX", "OPENCODE", "T3_AGENT"];

#[derive(Debug, Clone, Copy)]
struct Platform {
    is_macos: bool,
    is_nixos: bool,
}

impl Platform {
    fn current() -> Self {
        let is_macos = cfg!(target_os = "macos");
        Self {
            is_macos,
            is_nixos: !is_macos && cfg!(target_os = "linux") && Path::new("/etc/NIXOS").is_file(),
        }
    }

    #[cfg(test)]
    fn macos() -> Self {
        Self {
            is_macos: true,
            is_nixos: false,
        }
    }

    #[cfg(test)]
    fn linux() -> Self {
        Self {
            is_macos: false,
            is_nixos: false,
        }
    }

    #[cfg(test)]
    fn nixos() -> Self {
        Self {
            is_macos: false,
            is_nixos: true,
        }
    }
}

/// Filesystem probes used by the NixOS-only checks.
///
/// The real paths are only read on NixOS; tests point these at a scratch root
/// so the checks never depend on the host's `/proc` or NixOS generation.
struct NixosPaths {
    envfs_probe: PathBuf,
    nix_ld: PathBuf,
    userns_max: PathBuf,
    inotify_watches: PathBuf,
    inotify_instances: PathBuf,
    inotify_queued: PathBuf,
    swaps: PathBuf,
}

impl NixosPaths {
    fn system() -> Self {
        Self {
            envfs_probe: PathBuf::from("/usr/bin/sh"),
            nix_ld: PathBuf::from("/run/current-system/sw/share/nix-ld/lib/ld.so"),
            userns_max: PathBuf::from("/proc/sys/user/max_user_namespaces"),
            inotify_watches: PathBuf::from("/proc/sys/fs/inotify/max_user_watches"),
            inotify_instances: PathBuf::from("/proc/sys/fs/inotify/max_user_instances"),
            inotify_queued: PathBuf::from("/proc/sys/fs/inotify/max_queued_events"),
            swaps: PathBuf::from("/proc/swaps"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LimitValue {
    Limited(u64),
    Unlimited,
}

impl LimitValue {
    fn at_least(self, minimum: u64) -> bool {
        match self {
            Self::Unlimited => true,
            Self::Limited(value) => value >= minimum,
        }
    }

    fn display(self) -> String {
        match self {
            Self::Unlimited => "unlimited".to_string(),
            Self::Limited(value) => value.to_string(),
        }
    }
}

#[cfg(unix)]
impl LimitValue {
    fn from_raw(value: libc::rlim_t) -> Self {
        if value == libc::RLIM_INFINITY {
            Self::Unlimited
        } else {
            Self::Limited(value)
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Limits {
    soft: LimitValue,
    hard: LimitValue,
}

impl Limits {
    fn current() -> Option<Self> {
        #[cfg(unix)]
        {
            let mut limit = libc::rlimit {
                rlim_cur: 0,
                rlim_max: 0,
            };
            // SAFETY: getrlimit writes one `rlimit` into the provided pointer.
            if unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) } == 0 {
                return Some(Self {
                    soft: LimitValue::from_raw(limit.rlim_cur),
                    hard: LimitValue::from_raw(limit.rlim_max),
                });
            }
            None
        }
        #[cfg(not(unix))]
        {
            None
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Status {
    Ok,
    Info,
    Warn,
    Fail,
}

impl Status {
    fn label(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Info => "info",
            Self::Warn => "warn",
            Self::Fail => "fail",
        }
    }

    fn is_problem(self) -> bool {
        matches!(self, Self::Warn | Self::Fail)
    }

    fn is_failure(self) -> bool {
        matches!(self, Self::Fail)
    }
}

#[derive(Debug)]
struct Entry {
    status: Status,
    label: &'static str,
    message: String,
}

#[derive(Debug, Default)]
struct Report {
    entries: Vec<Entry>,
}

impl Report {
    fn push(&mut self, status: Status, label: &'static str, message: impl Into<String>) {
        self.entries.push(Entry {
            status,
            label,
            message: message.into(),
        });
    }

    fn ok(&mut self, label: &'static str, message: impl Into<String>) {
        self.push(Status::Ok, label, message);
    }

    fn info(&mut self, label: &'static str, message: impl Into<String>) {
        self.push(Status::Info, label, message);
    }

    fn warn(&mut self, label: &'static str, message: impl Into<String>) {
        self.push(Status::Warn, label, message);
    }

    fn fail(&mut self, label: &'static str, message: impl Into<String>) {
        self.push(Status::Fail, label, message);
    }

    fn count(&self, status: Status) -> usize {
        self.entries
            .iter()
            .filter(|entry| entry.status == status)
            .count()
    }

    fn failures(&self) -> usize {
        self.entries
            .iter()
            .filter(|entry| entry.status.is_failure())
            .count()
    }

    fn warnings(&self) -> usize {
        self.entries
            .iter()
            .filter(|entry| entry.status == Status::Warn)
            .count()
    }

    fn has_problems(&self) -> bool {
        self.entries.iter().any(|entry| entry.status.is_problem())
    }
}

/// Run `coffee agent-doctor` against the current process.
pub fn run(args: &AgentDoctorArgs) -> bool {
    let env = Env::process();
    let platform = Platform::current();
    let limits = Limits::current();
    let report = evaluate(&env, platform, limits);
    print!("{}", render(&report, args.quiet));
    passed(&report, args.strict)
}

fn passed(report: &Report, strict: bool) -> bool {
    if strict {
        !report.has_problems()
    } else {
        report.failures() == 0
    }
}

fn render(report: &Report, quiet: bool) -> String {
    let mut lines = Vec::new();
    if !quiet {
        lines.push("coffee agent doctor".to_string());
    }
    for entry in &report.entries {
        if quiet && !entry.status.is_problem() {
            continue;
        }
        lines.push(format!(
            "{:<5} {:<14} {}",
            entry.status.label(),
            entry.label,
            entry.message
        ));
    }
    if !quiet {
        lines.push(format!(
            "{} passed, {} info, {} warning(s), {} failure(s)",
            report.count(Status::Ok),
            report.count(Status::Info),
            report.warnings(),
            report.failures()
        ));
    }
    if lines.is_empty() {
        String::new()
    } else {
        format!("{}\n", lines.join("\n"))
    }
}

fn evaluate(env: &Env, platform: Platform, limits: Option<Limits>) -> Report {
    evaluate_with(env, platform, limits, &NixosPaths::system())
}

fn evaluate_with(
    env: &Env,
    platform: Platform,
    limits: Option<Limits>,
    nixos: &NixosPaths,
) -> Report {
    let mut report = Report::default();
    let home = env
        .var_os("HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from);

    check_path(&mut report, env, platform, home.as_deref());
    check_tools(&mut report, env);
    if platform.is_macos {
        check_gnu(&mut report, env, home.as_deref());
    }
    if platform.is_nixos {
        check_nixos(&mut report, env, nixos);
    }
    check_limits(&mut report, limits);
    if platform.is_macos {
        check_launchd_maxfiles(&mut report, env);
    }
    match home.as_deref() {
        Some(home) => {
            check_cache(&mut report, env, home);
            check_worktrees(&mut report, env, home, platform);
            check_browser(&mut report, env, home);
        }
        None => report.fail(
            "home",
            "HOME is unset, so cache, worktree and browser paths cannot be checked",
        ),
    }
    report
}

fn check_path(report: &mut Report, env: &Env, platform: Platform, home: Option<&Path>) {
    if !platform.is_macos {
        return;
    }
    let Some(home) = home else {
        return;
    };
    let agent_bin = home.join(".local/agent-bin");
    if !agent_bin.is_dir() {
        report.warn(
            "path",
            format!("{} is missing; rebuild Home Manager", agent_bin.display()),
        );
    } else if !env.on_path(&agent_bin) {
        report.warn(
            "path",
            format!("{} exists but is not on PATH", agent_bin.display()),
        );
    } else {
        report.ok("path", format!("{} is on PATH", agent_bin.display()));
    }
}

fn check_tools(report: &mut Report, env: &Env) {
    let missing: Vec<&str> = REQUIRED_TOOLS
        .iter()
        .copied()
        .filter(|name| env.executables(name).is_empty())
        .collect();
    if missing.is_empty() {
        report.ok(
            "tools",
            format!("{} baseline tools are on PATH", REQUIRED_TOOLS.len()),
        );
    } else {
        report.warn(
            "tools",
            format!("missing from PATH: {}", missing.join(", ")),
        );
    }
}

fn check_nixos(report: &mut Report, env: &Env, paths: &NixosPaths) {
    if paths.nix_ld.is_file() {
        report.ok("nix-ld", format!("{} is present", paths.nix_ld.display()));
    } else {
        report.warn(
            "nix-ld",
            format!(
                "{} is missing; enable programs.nix-ld.enable",
                paths.nix_ld.display()
            ),
        );
    }

    // Default NixOS already links /usr/bin/env via environment.usrbinenv, so
    // probe /usr/bin/sh, which envfs supplies from its fallback path.
    if paths.envfs_probe.is_file() {
        report.ok(
            "envfs",
            format!(
                "{} is available for hardcoded shebangs",
                paths.envfs_probe.display()
            ),
        );
    } else {
        report.warn(
            "envfs",
            format!(
                "{} is missing; enable services.envfs.enable",
                paths.envfs_probe.display()
            ),
        );
    }

    if env.executables("bwrap").is_empty() {
        report.warn(
            "bwrap",
            "bwrap is not on PATH; install bubblewrap for agent sandboxes",
        );
    } else {
        report.ok("bwrap", "bwrap is on PATH");
    }

    // security.allowUserNamespaces = false writes user.max_user_namespaces=0.
    match fs::read_to_string(&paths.userns_max) {
        Ok(raw) => match raw.trim().parse::<u64>() {
            Ok(0) => {
                report.warn(
                    "userns",
                    format!(
                        "{} is 0; bwrap needs unprivileged user namespaces",
                        paths.userns_max.display()
                    ),
                );
            }
            Ok(_) => {
                report.ok("userns", "unprivileged user namespaces are enabled");
            }
            Err(_) => {
                report.info(
                    "userns",
                    format!(
                        "could not parse {}: {}",
                        paths.userns_max.display(),
                        raw.trim()
                    ),
                );
            }
        },
        Err(_) => {
            report.warn(
                "userns",
                format!(
                    "{} is missing; bwrap needs unprivileged user namespaces",
                    paths.userns_max.display()
                ),
            );
        }
    }

    check_nixos_inotify(report, paths);
    check_nixos_zram(report, paths);
}

fn read_u64(path: &Path) -> Option<u64> {
    fs::read_to_string(path).ok()?.trim().parse().ok()
}

fn check_nixos_inotify(report: &mut Report, paths: &NixosPaths) {
    let limits = [
        (
            "max_user_watches",
            paths.inotify_watches.as_path(),
            NIXOS_INOTIFY_WATCHES,
        ),
        (
            "max_user_instances",
            paths.inotify_instances.as_path(),
            NIXOS_INOTIFY_INSTANCES,
        ),
        (
            "max_queued_events",
            paths.inotify_queued.as_path(),
            NIXOS_INOTIFY_QUEUED,
        ),
    ];
    let mut values = Vec::new();
    let mut below = Vec::new();
    let mut unreadable = Vec::new();
    for (name, path, minimum) in limits {
        match read_u64(path) {
            Some(value) => {
                values.push(format!("{name}={value}"));
                if value < minimum {
                    below.push(format!("{name}={value} (want at least {minimum})"));
                }
            }
            None => unreadable.push(name),
        }
    }
    if !below.is_empty() {
        report.warn(
            "inotify",
            format!("below recommended limits: {}", below.join(", ")),
        );
    } else if !unreadable.is_empty() {
        report.info(
            "inotify",
            format!("could not read {}", unreadable.join(", ")),
        );
    } else {
        report.ok("inotify", values.join(", "));
    }
}

fn check_nixos_zram(report: &mut Report, paths: &NixosPaths) {
    match fs::read_to_string(&paths.swaps) {
        Ok(text) => {
            let active = text.lines().skip(1).find_map(|line| {
                let mut fields = line.split_whitespace();
                let device = fields.next()?;
                let kind = fields.next()?;
                let size = fields.next()?;
                (kind == "partition" && device.starts_with("/dev/zram"))
                    .then(|| format!("{device} ({size})"))
            });
            if let Some(zram) = active {
                report.ok("zram", format!("zram swap active: {zram}"));
            } else {
                report.warn(
                    "zram",
                    "no active zram swap; enable zramSwap for build memory spikes",
                );
            }
        }
        Err(_) => report.info("zram", format!("could not read {}", paths.swaps.display())),
    }
}

fn probe_gnu(path: &Path, expected: &str) -> bool {
    let mut command = Command::new(path);
    command.arg("--version");
    match crate::probe(&mut command) {
        Ok(output) if output.success => {
            let stdout = String::from_utf8_lossy(&output.stdout);
            let stderr = String::from_utf8_lossy(&output.stderr);
            stdout.contains(expected) || stderr.contains(expected)
        }
        _ => false,
    }
}

fn check_gnu(report: &mut Report, env: &Env, home: Option<&Path>) {
    // Agent shells prepend ~/.local/agent-bin, so unprefixed names resolve to
    // GNU. Human shells deliberately keep system tools first; there, verify
    // the shims agents will use instead of warning about the human's PATH.
    if in_agent_session(env) {
        let mut problems = Vec::new();
        for (name, expected) in GNU_TOOLS {
            let Some(path) = env.executables(name).into_iter().next() else {
                problems.push(format!("{name} (not found)"));
                continue;
            };
            if !probe_gnu(&path, expected) {
                problems.push(format!("{name} ({})", path.display()));
            }
        }
        if problems.is_empty() {
            report.ok(
                "gnu",
                "GNU sed, grep, find, tar, awk, diff, patch and time are active",
            );
        } else {
            report.warn("gnu", format!("not GNU: {}", problems.join(", ")));
        }
        return;
    }

    let Some(home) = home else {
        report.info("gnu", "cannot check ~/.local/agent-bin without HOME");
        return;
    };
    let agent_bin = home.join(".local/agent-bin");
    let mut problems = Vec::new();
    for (name, expected) in GNU_TOOLS {
        let path = agent_bin.join(name);
        if !path.is_file() {
            problems.push(format!("{name} (missing)"));
        } else if !probe_gnu(&path, expected) {
            problems.push(format!("{name} ({})", path.display()));
        }
    }
    if problems.is_empty() {
        report.ok(
            "gnu",
            format!(
                "GNU shims ready in {} (human shells keep system tools)",
                agent_bin.display()
            ),
        );
    } else {
        report.warn(
            "gnu",
            format!(
                "GNU shims not ready in {}: {}",
                agent_bin.display(),
                problems.join(", ")
            ),
        );
    }
}

fn check_limits(report: &mut Report, limits: Option<Limits>) {
    let Some(limits) = limits else {
        report.info("limits", "could not read the open-file limit");
        return;
    };
    if !limits.hard.at_least(MIN_NOFILE) {
        report.fail(
            "limits",
            format!(
                "open files hard limit is {} (need at least {MIN_NOFILE} or unlimited)",
                limits.hard.display()
            ),
        );
    } else if !limits.soft.at_least(MIN_NOFILE) {
        report.warn(
            "limits",
            format!(
                "open files soft limit is {} (want at least {MIN_NOFILE}); .zshenv raises it",
                limits.soft.display()
            ),
        );
    } else {
        report.ok(
            "limits",
            format!(
                "open files {}/{}",
                limits.soft.display(),
                limits.hard.display()
            ),
        );
    }
}

fn check_launchd_maxfiles(report: &mut Report, env: &Env) {
    let mut command = env.command("launchctl");
    command.args(["limit", "maxfiles"]);
    let output = match crate::probe(&mut command) {
        Ok(output) if output.success => String::from_utf8_lossy(&output.stdout).into_owned(),
        _ => {
            report.info("maxfiles", "could not read `launchctl limit maxfiles`");
            return;
        }
    };
    match parse_launchctl_maxfiles(&output) {
        Some((soft, hard)) => {
            if !hard.at_least(MIN_NOFILE) {
                report.warn(
                    "maxfiles",
                    format!(
                        "launchd maxfiles hard limit is {} (want at least {MIN_NOFILE} or unlimited)",
                        hard.display()
                    ),
                );
            } else if !soft.at_least(MIN_NOFILE) {
                report.warn(
                    "maxfiles",
                    format!(
                        "launchd maxfiles soft limit is {} (want at least {MIN_NOFILE})",
                        soft.display()
                    ),
                );
            } else {
                report.ok(
                    "maxfiles",
                    format!("launchd maxfiles {}/{}", soft.display(), hard.display()),
                );
            }
        }
        None => report.warn(
            "maxfiles",
            format!(
                "could not parse `launchctl limit maxfiles` output: {}",
                output.trim()
            ),
        ),
    }
}

fn parse_launchctl_maxfiles(text: &str) -> Option<(LimitValue, LimitValue)> {
    let line = text
        .lines()
        .find(|line| line.split_whitespace().next() == Some("maxfiles"))?;
    let mut parts = line.split_whitespace().skip(1);
    Some((
        parse_limit_value(parts.next()?)?,
        parse_limit_value(parts.next()?)?,
    ))
}

fn parse_limit_value(token: &str) -> Option<LimitValue> {
    if token == "unlimited" {
        return Some(LimitValue::Unlimited);
    }
    token.parse::<u64>().ok().map(LimitValue::Limited)
}

fn check_cache(report: &mut Report, env: &Env, home: &Path) {
    let cache_dir = home.join(".cache/agent-tmp");
    match fs::metadata(&cache_dir) {
        Ok(meta) if meta.is_dir() && is_writable(&meta) => {
            report.ok("cache", format!("{} is writable", cache_dir.display()));
        }
        Ok(meta) if !meta.is_dir() => {
            report.warn(
                "cache",
                format!("{} is not a directory", cache_dir.display()),
            );
        }
        Ok(_) => {
            report.warn("cache", format!("{} is not writable", cache_dir.display()));
        }
        Err(_) => {
            report.warn(
                "cache",
                format!(
                    "{} is missing; Home Manager creates it",
                    cache_dir.display()
                ),
            );
        }
    }

    match env.var("TMPDIR") {
        Some(tmpdir) if is_under(Path::new(&tmpdir), &cache_dir) => {
            report.ok("tmpdir", format!("TMPDIR={tmpdir}"));
        }
        Some(tmpdir) if in_agent_session(env) => {
            report.warn(
                "tmpdir",
                format!("TMPDIR={tmpdir} is not under {}", cache_dir.display()),
            );
        }
        Some(tmpdir) => {
            report.info(
                "tmpdir",
                format!(
                    "TMPDIR={tmpdir} is not under {} (agent shells set it)",
                    cache_dir.display()
                ),
            );
        }
        None if in_agent_session(env) => {
            report.warn(
                "tmpdir",
                format!(
                    "TMPDIR is unset; agent shells point it at {}",
                    cache_dir.display()
                ),
            );
        }
        None => {
            report.info(
                "tmpdir",
                format!(
                    "TMPDIR is unset (agent shells point it at {})",
                    cache_dir.display()
                ),
            );
        }
    }
}

fn is_under(path: &Path, root: &Path) -> bool {
    if path == root || path.starts_with(root) {
        return true;
    }
    match (fs::canonicalize(path), fs::canonicalize(root)) {
        (Ok(path), Ok(root)) => path == root || path.starts_with(&root),
        _ => false,
    }
}

fn in_agent_session(env: &Env) -> bool {
    env.var("AGENT_ENV").as_deref() == Some("1")
        || AGENT_MARKERS.iter().any(|name| env.var(name).is_some())
        || env.var("TERM").as_deref() == Some("dumb")
}

#[cfg(unix)]
fn is_writable(meta: &fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    meta.permissions().mode() & 0o200 != 0
}

#[cfg(not(unix))]
fn is_writable(meta: &fs::Metadata) -> bool {
    !meta.permissions().readonly()
}

fn check_worktrees(report: &mut Report, env: &Env, home: &Path, platform: Platform) {
    let root = home.join(".cache/agent-worktrees");
    match fs::symlink_metadata(&root) {
        Ok(meta) if meta.file_type().is_symlink() => {
            report.warn(
                "worktrees",
                format!(
                    "{} is a symlink; the reaper only cleans real directories",
                    root.display()
                ),
            );
        }
        Ok(meta) if meta.is_dir() => {
            report.ok("worktrees", format!("{} is ready", root.display()));
        }
        Ok(_) => {
            report.warn(
                "worktrees",
                format!("{} is not a directory", root.display()),
            );
        }
        Err(_) => {
            report.info(
                "worktrees",
                format!("{} is not created yet", root.display()),
            );
        }
    }

    if platform.is_macos {
        if env.executables("agent-worktree").is_empty() {
            report.warn("worktree", "agent-worktree is not on PATH");
        } else {
            report.ok("worktree", "agent-worktree is on PATH");
        }
        let plist = home.join("Library/LaunchAgents/org.nixos.worktree-reaper.plist");
        if plist.is_file() {
            report.ok(
                "reaper",
                format!("worktree reaper plist installed at {}", plist.display()),
            );
        } else {
            report.warn(
                "reaper",
                format!("no worktree reaper plist at {}", plist.display()),
            );
        }
    }
}

fn check_browser(report: &mut Report, env: &Env, home: &Path) {
    if env.executables("agent-browser").is_empty() {
        report.warn("browser", "agent-browser is not on PATH");
    } else {
        report.ok("browser", "agent-browser is on PATH");
    }

    let config = home.join(".agent-browser/config.json");
    match fs::read_to_string(&config) {
        Ok(text) => match serde_json::from_str::<Value>(&text) {
            Ok(value) => {
                let headed = value.get("headed").and_then(Value::as_bool);
                if headed == Some(false) {
                    report.ok(
                        "browser-config",
                        format!("{} sets headed=false", config.display()),
                    );
                } else {
                    report.warn(
                        "browser-config",
                        format!("{} does not set \"headed\": false", config.display()),
                    );
                }
            }
            Err(err) => report.warn(
                "browser-config",
                format!("{} is not valid JSON: {err}", config.display()),
            ),
        },
        Err(_) => report.warn(
            "browser-config",
            format!("{} is missing; Home Manager writes it", config.display()),
        ),
    }

    if env
        .var("AGENT_BROWSER_HEADED")
        .is_some_and(|value| !matches!(value.to_ascii_lowercase().as_str(), "" | "0" | "false"))
    {
        report.warn(
            "browser-env",
            "AGENT_BROWSER_HEADED is set; agent browsers should stay headless",
        );
    }

    if env.executables("agent-desktop").is_empty() {
        report.warn("desktop", "agent-desktop is not on PATH");
    } else {
        report.ok("desktop", "agent-desktop is on PATH");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{fake_env, scratch, write_executable};

    struct Fixture {
        root: PathBuf,
        bin: PathBuf,
        env: Env,
        limits: Limits,
        nixos: NixosPaths,
    }

    impl Fixture {
        #[allow(clippy::too_many_lines)]
        fn new(test: &str) -> Self {
            let root = scratch(&format!("agent-{test}"));
            let bin = root.join(".local/agent-bin");
            let cache = root.join(".cache/agent-tmp");
            let worktrees = root.join(".cache/agent-worktrees");
            let config_dir = root.join(".agent-browser");
            let agents_dir = root.join("Library/LaunchAgents");
            for dir in [&bin, &cache, &worktrees, &config_dir, &agents_dir] {
                fs::create_dir_all(dir).unwrap();
            }
            for (name, marker) in GNU_TOOLS {
                write_executable(
                    &bin.join(name),
                    format!("#!/bin/sh\necho '{marker} 1.0'\n").as_bytes(),
                );
            }
            for name in REQUIRED_TOOLS.iter().copied().chain([
                "agent-browser",
                "agent-desktop",
                "agent-worktree",
                "bwrap",
            ]) {
                write_executable(
                    &bin.join(name),
                    format!("#!/bin/sh\necho '{name} fake 1.0'\n").as_bytes(),
                );
            }
            write_executable(
                &bin.join("launchctl"),
                b"#!/bin/sh\nprintf 'maxfiles 65536 524288\\n'\n",
            );
            fs::write(config_dir.join("config.json"), r#"{"headed": false}"#).unwrap();
            fs::write(agents_dir.join("org.nixos.worktree-reaper.plist"), "").unwrap();

            let nixos = NixosPaths {
                envfs_probe: root.join("usr/bin/sh"),
                nix_ld: root.join("run/current-system/sw/share/nix-ld/lib/ld.so"),
                userns_max: root.join("proc/sys/user/max_user_namespaces"),
                inotify_watches: root.join("proc/sys/fs/inotify/max_user_watches"),
                inotify_instances: root.join("proc/sys/fs/inotify/max_user_instances"),
                inotify_queued: root.join("proc/sys/fs/inotify/max_queued_events"),
                swaps: root.join("proc/swaps"),
            };
            for path in [
                &nixos.envfs_probe,
                &nixos.nix_ld,
                &nixos.userns_max,
                &nixos.inotify_watches,
                &nixos.inotify_instances,
                &nixos.inotify_queued,
                &nixos.swaps,
            ] {
                if let Some(parent) = path.parent() {
                    fs::create_dir_all(parent).unwrap();
                }
            }
            fs::write(&nixos.envfs_probe, "").unwrap();
            fs::write(&nixos.nix_ld, "").unwrap();
            fs::write(&nixos.userns_max, "15000\n").unwrap();
            fs::write(&nixos.inotify_watches, "1048576\n").unwrap();
            fs::write(&nixos.inotify_instances, "2048\n").unwrap();
            fs::write(&nixos.inotify_queued, "65536\n").unwrap();
            fs::write(
                &nixos.swaps,
                "Filename\tType\tSize\tUsed\tPriority\n/dev/zram0\tpartition\t8G\t0B\t100\n",
            )
            .unwrap();

            let home = root.to_string_lossy().into_owned();
            let tmp = cache.to_string_lossy().into_owned();
            let env = fake_env(&[&bin], &[("HOME", &home), ("TMPDIR", &tmp)]);
            Self {
                root,
                bin,
                env,
                limits: Limits {
                    soft: LimitValue::Limited(65_536),
                    hard: LimitValue::Limited(524_288),
                },
                nixos,
            }
        }

        fn report(&self) -> Report {
            evaluate(&self.env, Platform::macos(), Some(self.limits))
        }

        fn report_nixos(&self) -> Report {
            evaluate_with(&self.env, Platform::nixos(), Some(self.limits), &self.nixos)
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    fn status_of(report: &Report, label: &str) -> Status {
        let entry = report
            .entries
            .iter()
            .find(|entry| entry.label == label)
            .unwrap_or_else(|| panic!("no {label:?} entry in {report:#?}"));
        entry.status
    }

    #[test]
    fn a_healthy_agent_environment_passes() {
        let fixture = Fixture::new("healthy");
        let report = fixture.report();
        assert_eq!(report.failures(), 0, "{report:#?}");
        assert_eq!(report.warnings(), 0, "{report:#?}");
        assert!(passed(&report, true), "{report:#?}");
        assert_eq!(status_of(&report, "path"), Status::Ok);
        assert_eq!(status_of(&report, "tools"), Status::Ok);
        assert_eq!(status_of(&report, "gnu"), Status::Ok);
        assert_eq!(status_of(&report, "limits"), Status::Ok);
        assert_eq!(status_of(&report, "maxfiles"), Status::Ok);
        assert_eq!(status_of(&report, "cache"), Status::Ok);
        assert_eq!(status_of(&report, "worktrees"), Status::Ok);
        assert_eq!(status_of(&report, "worktree"), Status::Ok);
        assert_eq!(status_of(&report, "reaper"), Status::Ok);
        assert_eq!(status_of(&report, "browser"), Status::Ok);
        assert_eq!(status_of(&report, "browser-config"), Status::Ok);
        assert_eq!(status_of(&report, "desktop"), Status::Ok);
    }

    #[test]
    fn missing_tools_and_non_gnu_tools_warn_but_only_strict_fails() {
        let fixture = Fixture::new("warn");
        fs::remove_file(fixture.bin.join("jq")).unwrap();
        write_executable(&fixture.bin.join("sed"), b"#!/bin/sh\necho 'BSD sed 1.0'\n");
        let report = fixture.report();
        assert_eq!(report.failures(), 0, "{report:#?}");
        assert!(report.warnings() > 0, "{report:#?}");
        assert!(!passed(&report, true), "{report:#?}");
        assert!(passed(&report, false), "{report:#?}");
        let tools = report
            .entries
            .iter()
            .find(|entry| entry.label == "tools")
            .unwrap();
        assert!(tools.message.contains("jq"), "{:#?}", tools);
        let gnu = report
            .entries
            .iter()
            .find(|entry| entry.label == "gnu")
            .unwrap();
        assert!(gnu.message.contains("sed"), "{:#?}", gnu);
    }

    #[test]
    fn gnu_check_depends_on_whether_the_shell_is_an_agent_session() {
        let fixture = Fixture::new("gnu-shell");
        let system_bin = fixture.root.join("system-bin");
        fs::create_dir_all(&system_bin).unwrap();
        write_executable(&system_bin.join("sed"), b"#!/bin/sh\necho 'BSD sed 1.0'\n");
        let home = fixture.root.to_string_lossy().into_owned();
        let tmp = fixture.root.join(".cache/agent-tmp");
        let tmp = tmp.to_string_lossy().into_owned();
        let dirs: [&Path; 2] = [&system_bin, &fixture.bin];

        // Human shell: system BSD sed comes first, but the agent-bin shims
        // are what agents use, so the check must stay green.
        let env = fake_env(&dirs, &[("HOME", &home), ("TMPDIR", &tmp)]);
        let report = evaluate(&env, Platform::macos(), Some(fixture.limits));
        assert_eq!(status_of(&report, "gnu"), Status::Ok, "{report:#?}");

        // Agent shell: the same ordering means sed is not GNU on PATH.
        let env = fake_env(
            &dirs,
            &[("HOME", &home), ("TMPDIR", &tmp), ("AGENT_ENV", "1")],
        );
        let report = evaluate(&env, Platform::macos(), Some(fixture.limits));
        assert_eq!(status_of(&report, "gnu"), Status::Warn, "{report:#?}");
        let gnu = report
            .entries
            .iter()
            .find(|entry| entry.label == "gnu")
            .unwrap();
        assert!(gnu.message.contains("sed"), "{:#?}", gnu);
    }

    #[test]
    fn low_file_limits_warn_and_an_unraisable_hard_limit_fails() {
        let mut fixture = Fixture::new("limits");
        fixture.limits = Limits {
            soft: LimitValue::Limited(1024),
            hard: LimitValue::Limited(524_288),
        };
        let report = fixture.report();
        assert_eq!(status_of(&report, "limits"), Status::Warn);
        assert_eq!(report.failures(), 0, "{report:#?}");
        assert!(!passed(&report, true));

        fixture.limits = Limits {
            soft: LimitValue::Limited(1024),
            hard: LimitValue::Limited(1024),
        };
        let report = fixture.report();
        assert_eq!(status_of(&report, "limits"), Status::Fail);
        assert!(!passed(&report, false));

        fixture.limits = Limits {
            soft: LimitValue::Unlimited,
            hard: LimitValue::Unlimited,
        };
        let report = fixture.report();
        assert_eq!(status_of(&report, "limits"), Status::Ok);
        assert!(passed(&report, true));
    }

    #[test]
    fn launchd_maxfiles_accepts_an_unlimited_hard_limit() {
        let fixture = Fixture::new("maxfiles");
        write_executable(
            &fixture.bin.join("launchctl"),
            b"#!/bin/sh\nprintf 'maxfiles 65536 unlimited\\n'\n",
        );
        let report = fixture.report();
        assert_eq!(status_of(&report, "maxfiles"), Status::Ok, "{report:#?}");

        write_executable(
            &fixture.bin.join("launchctl"),
            b"#!/bin/sh\nprintf 'maxfiles 256 256\\n'\n",
        );
        let report = fixture.report();
        assert_eq!(status_of(&report, "maxfiles"), Status::Warn, "{report:#?}");
        assert_eq!(report.failures(), 0);
    }

    #[test]
    fn browser_config_must_keep_agents_headless() {
        let fixture = Fixture::new("browser");
        let config = fixture.root.join(".agent-browser/config.json");
        fs::write(&config, r#"{"headed": true}"#).unwrap();
        let report = fixture.report();
        assert_eq!(status_of(&report, "browser-config"), Status::Warn);

        fs::write(&config, "not json").unwrap();
        let report = fixture.report();
        assert_eq!(status_of(&report, "browser-config"), Status::Warn);

        fs::remove_file(&config).unwrap();
        let report = fixture.report();
        assert_eq!(status_of(&report, "browser-config"), Status::Warn);
    }

    #[test]
    fn cache_worktrees_and_tmpdir_are_checked() {
        let fixture = Fixture::new("cache");
        fs::remove_dir_all(fixture.root.join(".cache/agent-tmp")).unwrap();
        let report = fixture.report();
        assert_eq!(status_of(&report, "cache"), Status::Warn);

        let target = fixture.root.join("elsewhere");
        let worktrees = fixture.root.join(".cache/agent-worktrees");
        fs::remove_dir(&worktrees).unwrap();
        std::os::unix::fs::symlink(&target, &worktrees).unwrap();
        let report = fixture.report();
        assert_eq!(status_of(&report, "worktrees"), Status::Warn);

        let home = fixture.root.to_string_lossy().into_owned();
        let env = fake_env(
            &[&fixture.bin],
            &[("HOME", &home), ("TMPDIR", "/tmp"), ("OPENCODE", "1")],
        );
        let report = evaluate(&env, Platform::macos(), Some(fixture.limits));
        assert_eq!(status_of(&report, "tmpdir"), Status::Warn, "{report:#?}");
    }

    #[test]
    fn agent_env_must_equal_one() {
        let fixture = Fixture::new("agent-env");
        let home = fixture.root.to_string_lossy().into_owned();
        let env = fake_env(
            &[&fixture.bin],
            &[("HOME", &home), ("TMPDIR", "/tmp"), ("AGENT_ENV", "0")],
        );
        let report = evaluate(&env, Platform::macos(), Some(fixture.limits));
        assert_eq!(status_of(&report, "tmpdir"), Status::Info, "{report:#?}");

        let env = fake_env(
            &[&fixture.bin],
            &[("HOME", &home), ("TMPDIR", "/tmp"), ("AGENT_ENV", "1")],
        );
        let report = evaluate(&env, Platform::macos(), Some(fixture.limits));
        assert_eq!(status_of(&report, "tmpdir"), Status::Warn, "{report:#?}");
    }

    #[test]
    fn nixos_runtime_checks_pass_when_configured() {
        let fixture = Fixture::new("nixos-ok");
        let report = fixture.report_nixos();
        assert_eq!(report.failures(), 0, "{report:#?}");
        assert_eq!(report.warnings(), 0, "{report:#?}");
        assert!(passed(&report, true), "{report:#?}");
        for label in ["nix-ld", "envfs", "bwrap", "userns", "inotify", "zram"] {
            assert_eq!(status_of(&report, label), Status::Ok);
        }
    }

    #[test]
    fn nixos_checks_warn_when_prerequisites_are_missing() {
        let fixture = Fixture::new("nixos-missing");
        fs::remove_file(&fixture.nixos.nix_ld).unwrap();
        fs::remove_file(&fixture.nixos.envfs_probe).unwrap();
        fs::remove_file(fixture.bin.join("bwrap")).unwrap();
        fs::write(&fixture.nixos.userns_max, "0\n").unwrap();
        fs::write(&fixture.nixos.inotify_watches, "65536\n").unwrap();
        fs::write(
            &fixture.nixos.swaps,
            "Filename\tType\tSize\tUsed\tPriority\n",
        )
        .unwrap();

        let report = fixture.report_nixos();
        assert_eq!(report.failures(), 0, "{report:#?}");
        assert!(!passed(&report, true), "{report:#?}");
        assert!(passed(&report, false), "{report:#?}");
        for label in ["nix-ld", "envfs", "bwrap", "userns", "inotify", "zram"] {
            assert_eq!(status_of(&report, label), Status::Warn);
        }

        let message = |label: &str| {
            report
                .entries
                .iter()
                .find(|entry| entry.label == label)
                .unwrap_or_else(|| panic!("no {label:?} entry in {report:#?}"))
                .message
                .as_str()
        };
        assert!(message("nix-ld").contains("programs.nix-ld.enable"));
        assert!(message("envfs").contains("services.envfs.enable"));
        assert!(message("bwrap").contains("bubblewrap"));
        assert!(message("userns").contains("unprivileged user namespaces"));
        assert!(message("inotify").contains("max_user_watches=65536"));
        assert!(message("zram").contains("zramSwap"));
    }

    #[test]
    fn nixos_userns_handles_unreadable_and_unparsable_limits() {
        let fixture = Fixture::new("nixos-userns");
        fs::remove_file(&fixture.nixos.userns_max).unwrap();
        let report = fixture.report_nixos();
        assert_eq!(status_of(&report, "userns"), Status::Warn, "{report:#?}");

        fs::write(&fixture.nixos.userns_max, "many\n").unwrap();
        let report = fixture.report_nixos();
        assert_eq!(status_of(&report, "userns"), Status::Info, "{report:#?}");
    }

    #[test]
    fn platform_specific_checks_are_skipped_elsewhere() {
        let fixture = Fixture::new("linux");
        let report = evaluate(&fixture.env, Platform::linux(), Some(fixture.limits));
        for label in [
            "path", "gnu", "maxfiles", "worktree", "reaper", "nix-ld", "envfs", "bwrap", "userns",
            "inotify", "zram",
        ] {
            assert!(
                report.entries.iter().all(|entry| entry.label != label),
                "unexpected {label:?} on non-NixOS Linux: {report:#?}"
            );
        }
        assert_eq!(report.failures(), 0, "{report:#?}");
        assert_eq!(report.warnings(), 0, "{report:#?}");
    }

    #[test]
    fn quiet_render_hides_ok_and_info_lines() {
        let fixture = Fixture::new("quiet");
        let report = fixture.report();
        let full = render(&report, false);
        assert!(full.starts_with("coffee agent doctor\n"), "{full}");
        assert!(full.contains(" passed, "), "{full}");
        let quiet = render(&report, true);
        assert!(quiet.is_empty(), "{quiet}");
    }
}
