//! Package managers own their indexes and hardlinks. Never recursively remove
//! a store or infer reclaimable space from the size of its entire directory.
use super::{exclude, DiscoveryOutput};
use crate::accounting::SizeEstimate;
use crate::engine::{ExecuteOptions, PlanBuildInput};
use crate::plan::{
    Action, ActionId, ActionKind, DryRunMode, ExclusionReason, Guard, Outcome, OutputParser,
    OwnerCommand, Proof, Scope, Sink, TargetKind, TargetRef,
};
use crate::safety::deny::{DenyContext, Denylist};
use crate::safety::path::{capture_identity, open_root_no_follow};
use crate::safety::process::{ProcessProbe, ProcessSnapshot};
use crate::safety::whitelist::Whitelist;
use common::proc_exec::{run_bounded, BoundedRunOptions};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

const TIMEOUT: Duration = Duration::from_secs(180);

struct Tool {
    name: &'static str,
    root: &'static str,
    owners: &'static [&'static str],
}

const TOOLS: &[Tool] = &[
    Tool {
        name: "pnpm",
        root: ".local/share/pnpm/store",
        owners: &["pnpm", "pnpx"],
    },
    #[cfg(target_os = "macos")]
    Tool {
        name: "pnpm",
        root: "Library/pnpm/store",
        owners: &["pnpm", "pnpx"],
    },
    Tool {
        name: "uv",
        root: ".cache/uv",
        owners: &["uv", "uvx"],
    },
    #[cfg(target_os = "macos")]
    Tool {
        name: "brew",
        root: "Library/Caches/Homebrew",
        owners: &["brew"],
    },
];

// Avoid project-local shims and relative PATH entries for destructive commands.
fn executable(name: &str, home: &Path) -> Option<PathBuf> {
    let mut dirs = vec![
        home.join(".nix-profile/bin"),
        home.join(".local/bin"),
        home.join("Library/pnpm"),
    ];
    dirs.extend(std::env::split_paths(crate::nix::runner::FIXED_PATH));
    dirs.extend([
        PathBuf::from("/opt/homebrew/bin"),
        PathBuf::from("/usr/local/bin"),
    ]);
    if let Ok(user) = std::env::var("USER") {
        if !user.contains('/') && user != "." && user != ".." {
            dirs.push(Path::new("/etc/profiles/per-user").join(user).join("bin"));
        }
    }
    let path = std::env::join_paths(dirs).ok()?;
    common::tool::which_in(name, &path)
}

fn contract(tool: &Tool, home: &Path) -> Option<OwnerCommand> {
    let root = home.join(tool.root);
    let path = root.to_str()?.to_owned();
    let mut roots = vec![root];
    let mut program = executable(tool.name, home)?;
    let (args, effect) = match tool.name {
        "pnpm" => (
            vec!["store".into(), "prune".into(), "--store-dir".into(), path],
            "Prune unused packages in the store format supported by this pnpm",
        ),
        "uv" => (
            vec!["cache".into(), "prune".into(), "--cache-dir".into(), path],
            "Prune unused uv cache entries",
        ),
        "brew" => {
            let prefix = if cfg!(target_arch = "aarch64") {
                Path::new("/opt/homebrew")
            } else {
                Path::new("/usr/local")
            };
            program = prefix.join("bin/brew");
            if !program.is_file() || !prefix.join("Cellar").is_dir() {
                return None;
            }
            roots.extend([prefix.to_path_buf(), home.join("Library/Logs/Homebrew")]);
            (
                vec!["cleanup".into(), "--prune=30".into()],
                "Remove outdated Homebrew versions, stale locks and downloads older than 30 days",
            )
        }
        _ => return None,
    };
    Some(OwnerCommand {
        program,
        args,
        roots,
        expected_effect: effect.into(),
        timeout: TIMEOUT,
        dry_run: Some(DryRunMode::Unsupported),
        parse: OutputParser::None,
        requires_root: false,
    })
}

fn blocked(
    owner: &OwnerCommand,
    tool: &Tool,
    processes: &ProcessSnapshot,
    whitelist: &Whitelist,
    deny: &Denylist,
) -> Option<ExclusionReason> {
    for root in &owner.roots {
        if whitelist.check(root, None).is_some() {
            return Some(ExclusionReason::Whitelisted);
        }
        // The brew installation prefix is used only by Homebrew itself.
        if deny.is_cloud_path(root)
            || (root == &owner.roots[0] && deny.check(root, DenyContext::default()).is_some())
        {
            return Some(ExclusionReason::ProtectedPath);
        }
    }
    if !processes
        .holders_for_target(&owner.roots[0], tool.owners)
        .is_empty()
        || processes.processes().iter().any(|p| {
            p.args.iter().take(3).any(|arg| {
                Path::new(arg).file_name().is_some_and(|n| {
                    n == tool.name || (tool.name == "pnpm" && (n == "pnpm.cjs" || n == "pnpm.js"))
                })
            })
        })
    {
        return Some(ExclusionReason::ActiveProcess);
    }
    None
}

pub(crate) fn discover(input: &PlanBuildInput<'_>, processes: &ProcessSnapshot) -> DiscoveryOutput {
    let mut out = DiscoveryOutput::default();
    for (index, tool) in TOOLS.iter().enumerate() {
        let root = input.home.join(tool.root);
        let Ok(stat) = capture_identity(&root) else {
            continue;
        };
        if stat.uid != input.expected_uid
            || stat.is_dataless()
            || open_root_no_follow(&root).is_err()
        {
            exclude(
                &mut out,
                Scope::Tools,
                root,
                ExclusionReason::ProtectedPath,
                "unverified package cache",
            );
            continue;
        }
        let Some(owner) = contract(tool, input.home) else {
            exclude(
                &mut out,
                Scope::Tools,
                root,
                ExclusionReason::UnknownProbe,
                "package manager unavailable",
            );
            continue;
        };
        if let Some(reason) = blocked(
            &owner,
            tool,
            processes,
            &input.config.whitelist,
            input.denylist,
        ) {
            exclude(
                &mut out,
                Scope::Tools,
                root,
                reason,
                "package manager or managed path protected",
            );
            continue;
        }
        let Some(exe) = owner
            .program
            .canonicalize()
            .ok()
            .and_then(|path| capture_identity(&path).ok())
            .filter(|exe| exe.is_file())
        else {
            exclude(
                &mut out,
                Scope::Tools,
                root,
                ExclusionReason::UnknownProbe,
                "package manager identity unavailable",
            );
            continue;
        };
        let display = format!("{} {}", tool.name, owner.args.join(" "));
        out.actions.push(Action {
            id: ActionId(format!("tool-{index}")),
            scope: Scope::Tools,
            kind: ActionKind::OwnerCommand,
            target: TargetRef {
                root: root.clone(),
                relative: PathBuf::new(),
                identity: stat.identity,
                kind: TargetKind::Directory,
            },
            display,
            estimate: SizeEstimate {
                unknown: true,
                ..Default::default()
            },
            proof: Proof::OwnerCommand {
                command_id: tool.name.into(),
                declared_roots: owner.roots.clone(),
                dry_run_supported: false,
            },
            guards: vec![
                Guard::Executable {
                    identity: exe.identity,
                },
                Guard::OwnedByUser {
                    uid: input.expected_uid,
                },
                Guard::NotWhitelisted {
                    config_fingerprint: input.config.fingerprint.clone(),
                },
                Guard::NoProcessHolder {
                    snapshot_id: processes.snapshot_id().into(),
                },
            ],
            sink: Sink::OwnerCommand {
                program: owner.program.clone(),
            },
            owner: Some(owner),
            dependencies: vec![],
            timeout: TIMEOUT,
        });
    }
    out
}

pub(crate) fn execute(
    action: &Action,
    opts: &ExecuteOptions<'_>,
    probe: &mut dyn ProcessProbe,
) -> Outcome {
    let skip = |msg: &str| Outcome::Skipped { reason: msg.into() };
    let root = &action.target.root;
    let Some(tool) = TOOLS.iter().find(|t| opts.home.join(t.root) == *root) else {
        return skip("unknown package cache");
    };
    let Some(owner) = contract(tool, opts.home) else {
        return skip("package manager unavailable");
    };
    if action.owner.as_ref() != Some(&owner)
        || open_root_no_follow(root).is_err()
        || !capture_identity(root).is_ok_and(|s| {
            s.uid == opts.expected_uid
                && !s.is_dataless()
                && action.target.identity.matches_exact(&s.identity)
        })
    {
        return skip("package cache or command changed since discovery");
    }
    let Ok(snapshot) = probe.snapshot(true) else {
        return skip("process inventory unavailable");
    };
    if !snapshot.unreadable_pids().is_empty()
        || blocked(
            &owner,
            tool,
            &snapshot,
            &opts.config.whitelist,
            opts.denylist,
        )
        .is_some()
    {
        return skip("package manager busy or protected");
    }
    let exe = owner
        .program
        .canonicalize()
        .ok()
        .and_then(|path| capture_identity(&path).ok());
    if !exe.is_some_and(|exe| action.guards.iter().any(|g| matches!(g, Guard::Executable { identity } if identity.matches_exact(&exe.identity)))) {
        return skip("package manager changed since discovery");
    }
    // Start outside any project. Disable automatic downloads and updates.
    let mut cmd = Command::new(&owner.program);
    cmd.args(&owner.args)
        .current_dir("/")
        .env_clear()
        .env("HOME", opts.home)
        .env("LC_ALL", "C")
        .env(
            "PATH",
            format!(
                "{}:/opt/homebrew/bin:/usr/local/bin",
                crate::nix::runner::FIXED_PATH
            ),
        )
        .env("COREPACK_ENABLE_NETWORK", "0")
        .env("UV_OFFLINE", "1")
        .env("HOMEBREW_NO_AUTO_UPDATE", "1")
        .env("HOMEBREW_NO_ANALYTICS", "1");
    match run_bounded(cmd, BoundedRunOptions::new(TIMEOUT, 65536, tool.name)) {
        Ok(result) if result.cancelled => Outcome::Cancelled { partial: true },
        Ok(result) if result.timed_out => Outcome::TimedOut { partial: true },
        Ok(result) if result.success => Outcome::OwnerCompleted {
            reported_bytes: None,
            detail: "completed".into(),
        },
        Ok(result) => Outcome::Failed {
            partial: true,
            error: format!(
                "coffee: {} failed. {}",
                tool.name,
                String::from_utf8_lossy(&result.stderr)
                    .lines()
                    .next()
                    .unwrap_or("Check the package manager.")
            ),
        },
        Err(error) => Outcome::Failed {
            partial: true,
            error,
        },
    }
}
