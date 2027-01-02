//! Read-only health report for this machine's maintenance setup.

use clap::Args;
#[cfg(target_os = "macos")]
use common::cmd;
use common::tool;
use reap::ReapArgs;
use std::path::PathBuf;
use sysinfo::System;
use ui::{self, glyph, Palette, Printer};

/// Arguments for the system maintenance checks in `coffee doctor`.
#[derive(Debug, Clone, Copy, Default, Args)]
pub struct DoctorArgs {
    /// Also list processes that `reap-zombies` would target right now
    #[arg(long, default_value_t = false)]
    pub reap_candidates: bool,

    /// Exit non-zero when a warning or failure is reported
    #[arg(long, default_value_t = false)]
    pub strict: bool,

    /// Only print warnings and failures
    #[arg(short, long, default_value_t = false)]
    pub quiet: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Status {
    Ok,
    Info,
    Warn,
    Fail,
}

impl Status {
    fn glyph(self) -> &'static str {
        match self {
            Status::Ok => glyph::OK,
            Status::Info => glyph::INFO,
            Status::Warn => glyph::WARN,
            Status::Fail => glyph::FAIL,
        }
    }

    fn paint_glyph(self, pal: Palette) -> String {
        match self {
            Status::Ok => pal.green(self.glyph()),
            Status::Info => pal.blue(self.glyph()),
            Status::Warn => pal.yellow(self.glyph()),
            Status::Fail => pal.red(self.glyph()),
        }
    }

    fn is_problem(self) -> bool {
        matches!(self, Status::Warn | Status::Fail)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Section {
    Host,
    Disks,
    Tools,
    Mole,
    Tmp,
    Agents,
    Reap,
}

impl Section {
    fn heading(self) -> &'static str {
        match self {
            Section::Host => "host",
            Section::Disks => "disks",
            Section::Tools => "tools",
            Section::Mole => "mole",
            Section::Tmp => "tmp",
            Section::Agents => "agents",
            Section::Reap => "reap",
        }
    }
}

const SECTIONS: [Section; 7] = [
    Section::Host,
    Section::Disks,
    Section::Tools,
    Section::Mole,
    Section::Tmp,
    Section::Agents,
    Section::Reap,
];

#[derive(Debug)]
struct Check {
    section: Section,
    label: String,
    status: Status,
    detail: String,
}

#[derive(Debug, Default)]
struct Report {
    checks: Vec<Check>,
}

impl Report {
    fn push(
        &mut self,
        section: Section,
        label: impl Into<String>,
        status: Status,
        detail: impl Into<String>,
    ) {
        self.checks.push(Check {
            section,
            label: label.into(),
            status,
            detail: detail.into(),
        });
    }

    fn in_section(&self, section: Section) -> Vec<&Check> {
        self.checks
            .iter()
            .filter(|check| check.section == section)
            .collect()
    }

    fn count(&self, status: Status) -> usize {
        self.checks.iter().filter(|c| c.status == status).count()
    }

    fn problems(&self) -> usize {
        self.checks.iter().filter(|c| c.status.is_problem()).count()
    }

    fn is_healthy(&self) -> bool {
        self.problems() == 0
    }
}

struct ToolCheck {
    name: &'static str,
    required: bool,
}

const TOOLS: &[ToolCheck] = &[
    ToolCheck {
        name: "nix",
        required: true,
    },
    ToolCheck {
        name: "nh",
        required: true,
    },
    #[cfg(target_os = "macos")]
    ToolCheck {
        name: "mo",
        required: false,
    },
    #[cfg(target_os = "macos")]
    ToolCheck {
        name: "brew",
        required: false,
    },
    #[cfg(target_os = "macos")]
    ToolCheck {
        name: "launchctl",
        required: false,
    },
];

#[cfg(target_os = "macos")]
struct AgentCheck {
    name: &'static str,
    label: &'static str,
    plist: &'static str,
    domain: &'static str,
}

#[cfg(target_os = "macos")]
const AGENTS: &[AgentCheck] = &[
    AgentCheck {
        name: "zombie-reaper",
        label: "org.nixos.zombie-reaper",
        plist: "Library/LaunchAgents/org.nixos.zombie-reaper.plist",
        domain: "gui",
    },
    AgentCheck {
        name: "worktree-reaper",
        label: "org.nixos.worktree-reaper",
        plist: "Library/LaunchAgents/org.nixos.worktree-reaper.plist",
        domain: "gui",
    },
    AgentCheck {
        name: "system-cleanup",
        label: "org.nixos.system-cleanup",
        plist: "/Library/LaunchDaemons/org.nixos.system-cleanup.plist",
        domain: "system",
    },
];

#[cfg(target_os = "macos")]
fn uid() -> Option<String> {
    cmd::first_line("id", &["-u"])
}

#[cfg(target_os = "macos")]
fn launchd_state(target: &str) -> Option<String> {
    cmd::capture("launchctl", &["print", target])
        .and_then(|dump| {
            dump.lines()
                .filter_map(|line| line.trim().strip_prefix("state = "))
                .map(|state| state.trim().trim_matches('"').to_string())
                .next()
        })
        .filter(|state| !state.is_empty())
}

#[cfg(any(target_os = "macos", test))]
fn is_live_state(state: Option<&str>) -> bool {
    matches!(state, Some("running" | "waiting" | "active" | "kickstart"))
}

fn check_disks(report: &mut Report) {
    for volume in analyze::volumes() {
        let status = if volume.is_low() {
            Status::Warn
        } else {
            Status::Ok
        };

        report.push(
            Section::Disks,
            volume.mount_point.clone(),
            status,
            volume.to_string(),
        );
    }
}

fn tool_status(name: &str, required: bool) -> (Status, String) {
    match tool::version_of(name) {
        Ok(Some(version)) => return (Status::Ok, version),
        Err(err) => return (Status::Warn, format!("cannot check {name} version: {err}")),
        Ok(None) => {}
    }

    if tool::which(name).is_some() {
        return (Status::Ok, "installed (version unavailable)".to_string());
    }

    if required {
        (
            Status::Fail,
            "not found on PATH — required by this tool".to_string(),
        )
    } else {
        (Status::Info, "not installed (optional)".to_string())
    }
}

fn check_tools(report: &mut Report) {
    for entry in TOOLS {
        let (status, detail) = tool_status(entry.name, entry.required);
        report.push(Section::Tools, entry.name, status, detail);
    }
}

fn check_tmp(report: &mut Report) {
    let root = PathBuf::from("/tmp");
    let everything = clean::tmp::scan(&root, 0);

    if everything.is_empty() {
        report.push(
            Section::Tmp,
            "clutter",
            Status::Ok,
            "/tmp has no stale items",
        );
        return;
    }

    let cutoff = std::time::SystemTime::now()
        .checked_sub(std::time::Duration::from_secs(clean::tmp::DEFAULT_MIN_AGE));
    let eligible_count = cutoff.map_or(0, |cutoff| {
        everything
            .iter()
            .filter(|path| {
                std::fs::symlink_metadata(path)
                    .ok()
                    .and_then(|meta| meta.modified().ok())
                    .is_some_and(|modified| modified <= cutoff)
            })
            .count()
    });

    report.push(
        Section::Tmp,
        "clutter",
        Status::Info,
        format!(
            "{} item(s) using {}; {} are older than {} and would be cleaned",
            everything.len(),
            ui::human_bytes(clean::tmp::total_size(&everything)),
            eligible_count,
            humanize_duration(clean::tmp::DEFAULT_MIN_AGE),
        ),
    );
}

#[cfg(target_os = "macos")]
fn check_agents(report: &mut Report) {
    let home = std::env::var("HOME").unwrap_or_default();
    let mut cached_uid: Option<Option<String>> = None;

    for agent in AGENTS {
        let plist = if agent.plist.starts_with('/') {
            PathBuf::from(agent.plist)
        } else {
            PathBuf::from(&home).join(agent.plist)
        };

        if !plist.is_file() {
            report.push(
                Section::Agents,
                agent.name,
                Status::Info,
                format!("not installed (no {})", plist.display()),
            );
            continue;
        }

        let target = match agent.domain {
            "gui" => match cached_uid.get_or_insert_with(uid).as_deref() {
                Some(uid) => format!("gui/{uid}/{}", agent.label),
                None => {
                    report.push(
                        Section::Agents,
                        agent.name,
                        Status::Warn,
                        "installed, but the user id could not be read",
                    );
                    continue;
                }
            },
            domain => format!("{domain}/{}", agent.label),
        };

        let state = launchd_state(&target);

        let (status, detail) = match (state.as_deref(), is_live_state(state.as_deref())) {
            (Some(state), true) => (Status::Ok, format!("installed and {state} ({target})")),
            (Some(state), false) => (
                Status::Info,
                format!("installed at {} but {state}", plist.display()),
            ),
            (None, _) => (
                Status::Warn,
                format!("installed at {} but unknown to launchd", plist.display()),
            ),
        };

        report.push(Section::Agents, agent.name, status, detail);
    }
}

fn check_reap_candidates(report: &mut Report) {
    let args = ReapArgs::background_agent_policy();

    let sampled = reap::sample_processes();
    let candidates = reap::find_candidates(&sampled, &args);

    report.push(
        Section::Reap,
        "candidates",
        if candidates.is_empty() {
            Status::Ok
        } else {
            Status::Info
        },
        format!(
            "{} process(es) match the background reaper policy (age ≥ {}s, CPU ≥ {:.0}%, memory ≥ {}, targets: {})",
            candidates.len(),
            args.min_age,
            args.min_cpu,
            ui::human_bytes(args.min_memory),
            args.targets.len(),
        ),
    );

    for candidate in candidates {
        report.push(
            Section::Reap,
            format!(
                "would reap {}",
                ui::text::sanitize_terminal(&candidate.name)
            ),
            Status::Warn,
            format!(
                "PID {}, age {}s, CPU {:.1}%, memory {}",
                candidate.pid,
                candidate.age,
                candidate.cpu_usage,
                ui::human_bytes(candidate.memory)
            ),
        );
    }
}

#[cfg(target_os = "macos")]
fn check_mole(report: &mut Report) {
    let Some(mo_bin) = tool::which("mo") else {
        report.push(
            Section::Mole,
            "mole",
            Status::Info,
            "not installed (optional)",
        );
        return;
    };

    report.push(Section::Mole, "mole", Status::Ok, "installed");

    let Ok(home) = std::env::var("HOME") else {
        report.push(
            Section::Mole,
            "whitelist",
            Status::Warn,
            "HOME is unset, so the Mole config cannot be located",
        );
        return;
    };

    let config_dir = PathBuf::from(&home).join(".config/mole");

    match std::fs::read_to_string(config_dir.join("whitelist")) {
        Ok(contents) => {
            let protected = contents
                .lines()
                .map(str::trim)
                .filter(|line| !line.is_empty() && !line.starts_with('#'))
                .count();

            if protected == 0 {
                report.push(
                    Section::Mole,
                    "whitelist",
                    Status::Warn,
                    "no protected paths — `mo clean` will empty the Trash",
                );
            } else {
                report.push(
                    Section::Mole,
                    "whitelist",
                    Status::Ok,
                    format!("{protected} protected path(s)"),
                );
            }
        }
        Err(_) => report.push(
            Section::Mole,
            "whitelist",
            Status::Info,
            format!("no whitelist at {}", config_dir.join("whitelist").display()),
        ),
    }

    match std::fs::read_to_string(config_dir.join("purge_paths")) {
        Ok(contents) => {
            let roots: Vec<&str> = contents
                .lines()
                .map(str::trim)
                .filter(|line| !line.is_empty() && !line.starts_with('#'))
                .collect();

            if roots.is_empty() {
                report.push(
                    Section::Mole,
                    "purge paths",
                    Status::Warn,
                    "none configured — `mo purge` would fall back to its default scan roots",
                );
            } else {
                report.push(Section::Mole, "purge paths", Status::Ok, roots.join(", "));
            }
        }
        Err(_) => report.push(
            Section::Mole,
            "purge paths",
            Status::Warn,
            "not configured — `mo purge` uses its default scan roots",
        ),
    }

    let clean_dir = std::fs::canonicalize(mo_bin).ok().and_then(|resolved| {
        resolved
            .parent()
            .and_then(|p| p.parent())
            .map(|p| p.join("libexec/lib/clean"))
    });

    if let Some(clean_dir) = clean_dir {
        let project_sh = clean_dir.join("project.sh");
        let purge_shared_sh = clean_dir.join("purge_shared.sh");

        let project_patched = std::fs::read_to_string(&project_sh)
            .is_ok_and(|c| c.contains("Search for lockfile in project or ancestor directories"));
        let targets_patched = std::fs::read_to_string(&purge_shared_sh)
            .is_ok_and(|c| c.contains("cmake-build-debug"));

        if project_patched && targets_patched {
            report.push(
                Section::Mole,
                "project purge patch",
                Status::Ok,
                "fully patched (pnpm, monorepo & expanded language targets active)",
            );
        } else if project_patched {
            report.push(
                Section::Mole,
                "project purge patch",
                Status::Warn,
                "partially patched — run ./scripts/patch-mole.sh for expanded targets",
            );
        } else {
            report.push(
                Section::Mole,
                "project purge patch",
                Status::Warn,
                "unpatched — run ./scripts/patch-mole.sh to fix pnpm/monorepos and enable all language targets",
            );
        }
    }
}

/// Produce and print the system maintenance health report.
pub fn run(args: &DoctorArgs) -> bool {
    let out = Printer::quiet(args.quiet);
    let mut report = Report::default();

    report.push(
        Section::Host,
        "coffee",
        Status::Ok,
        format!(
            "coffee {} on {} ({})",
            env!("CARGO_PKG_VERSION"),
            std::env::consts::OS,
            std::env::consts::ARCH
        ),
    );

    report.push(
        Section::Host,
        "uptime",
        Status::Ok,
        format!("{} uptime", humanize_duration(System::uptime())),
    );

    check_disks(&mut report);
    common::proc_exec::SignalGuard::during_probes(|| check_tools(&mut report));
    #[cfg(target_os = "macos")]
    check_mole(&mut report);
    check_tmp(&mut report);
    #[cfg(target_os = "macos")]
    common::proc_exec::SignalGuard::during_probes(|| check_agents(&mut report));

    if args.reap_candidates {
        check_reap_candidates(&mut report);
    }

    print_report(&report, &out);

    let healthy = report.is_healthy();
    if !healthy {
        out.failure(format!(
            "coffee: {} problem(s) found — see the warnings above.",
            report.problems()
        ));
    }

    healthy || !args.strict
}

fn print_report(report: &Report, out: &Printer) {
    let quiet = out.is_quiet();
    let pal = out.stdout_palette();
    out.heading("coffee system doctor");

    let visible_sections: Vec<(Section, Vec<&Check>)> = SECTIONS
        .iter()
        .copied()
        .filter_map(|section| {
            let checks: Vec<&Check> = report
                .in_section(section)
                .into_iter()
                .filter(|c| !quiet || c.status.is_problem())
                .collect();
            (!checks.is_empty()).then_some((section, checks))
        })
        .collect();

    let label_width = visible_sections
        .iter()
        .flat_map(|(_, checks)| checks.iter())
        .map(|c| ui::text::display_width(&c.label))
        .max()
        .unwrap_or(0)
        .min(24);

    for (idx, (section, checks)) in visible_sections.iter().enumerate() {
        let corner = if idx == 0 { "┌" } else { "├" };
        out.line(format!(
            "{} {}",
            pal.dim(corner),
            pal.bold(section.heading())
        ));
        for check in checks {
            let marker = check.status.paint_glyph(pal);
            let label =
                ui::text::pad_to_width(&ui::text::sanitize_terminal(&check.label), label_width);
            let detail = ui::text::sanitize_terminal(&check.detail);
            out.line(format!(
                "{} {marker} {label}  {}",
                pal.dim("│"),
                pal.dim(&detail)
            ));
        }
    }

    if quiet {
        return;
    }

    let summary = format!(
        "{} passed, {} info, {} warning(s), {} failure(s)",
        report.count(Status::Ok),
        report.count(Status::Info),
        report.count(Status::Warn),
        report.count(Status::Fail)
    );
    let footer = if visible_sections.is_empty() {
        format!("{} {summary}", pal.green(glyph::OK))
    } else if report.is_healthy() {
        format!("{} {}", pal.dim("└"), pal.bold_green(&summary))
    } else {
        format!("{} {}", pal.dim("└"), pal.yellow(&summary))
    };
    out.line(footer);
}

fn humanize_duration(seconds: u64) -> String {
    let days = seconds / 86_400;
    let hours = (seconds % 86_400) / 3_600;
    let minutes = (seconds % 3_600) / 60;

    let mut parts = Vec::new();
    if days > 0 {
        parts.push(format!("{days}d"));
    }
    if days > 0 || hours > 0 {
        parts.push(format!("{hours}h"));
    }
    parts.push(format!("{minutes}m"));
    parts.join(" ")
}

#[cfg(test)]
mod tests {
    use super::{humanize_duration, is_live_state, Report, Section, Status};
    use ui::human_bytes;

    #[test]
    fn durations_drop_empty_leading_units() {
        assert_eq!(humanize_duration(0), "0m");
        assert_eq!(humanize_duration(90), "1m");
        assert_eq!(humanize_duration(3_600), "1h 0m");
        assert_eq!(humanize_duration(90_061), "1d 1h 1m");
    }

    #[test]
    fn informational_checks_are_not_problems() {
        let mut report = Report::default();
        assert!(report.is_healthy());

        report.push(Section::Host, "x", Status::Info, "note");
        assert!(report.is_healthy());

        report.push(Section::Host, "y", Status::Warn, "careful");
        assert!(!report.is_healthy());
        assert_eq!(report.problems(), 1);
    }

    #[test]
    fn a_failure_is_a_problem() {
        let mut report = Report::default();
        report.push(Section::Tools, "nix", Status::Fail, "missing");
        assert!(!report.is_healthy());
        assert_eq!(report.count(Status::Fail), 1);
    }

    #[test]
    fn checks_are_grouped_by_section() {
        let mut report = Report::default();
        report.push(Section::Tools, "nix", Status::Ok, "2.x");
        report.push(Section::Tools, "nh", Status::Ok, "4.x");
        report.push(Section::Agents, "zombie-reaper", Status::Info, "absent");

        assert_eq!(report.in_section(Section::Tools).len(), 2);
        assert_eq!(report.in_section(Section::Agents).len(), 1);
        assert_eq!(report.in_section(Section::Disks).len(), 0);
    }

    #[test]
    fn a_stopped_but_registered_agent_is_not_reported_as_broken() {
        assert!(is_live_state(Some("running")));
        assert!(is_live_state(Some("waiting")));
        assert!(is_live_state(Some("active")));
        assert!(!is_live_state(Some("not running")));
        assert!(!is_live_state(None));
    }

    #[test]
    fn the_disk_thresholds_are_documented_where_they_are_enforced() {
        assert_eq!(human_bytes(analyze::LOW_FREE_BYTES), "20.0 GiB");
        assert!((analyze::LOW_FREE_FRACTION - 0.10).abs() < f64::EPSILON);
    }
}
