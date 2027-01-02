//! Discover, check, and update `flake.lock` inputs.

use super::short_err;
use common::{cmd, tool};
use serde_json::Value;
use std::collections::HashMap;
use std::path::Path;
use std::process::Command;
use ui::Printer;

/// Source description extracted from a root entry in `flake.lock`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum FlakeSource {
    GitHub {
        owner: String,
        repo: String,
        git_ref: Option<String>,
        locked_rev: String,
    },
    Git {
        url: String,
        git_ref: Option<String>,
        locked_rev: String,
    },
    Pinned {
        locked_rev: String,
    },
    Local,
    Other {
        locked_type: String,
        locked_rev: Option<String>,
    },
}

impl FlakeSource {
    /// Human-readable source description for the interactive picker.
    #[cfg(feature = "live")]
    pub(super) fn display_source(&self) -> String {
        match self {
            FlakeSource::GitHub {
                owner,
                repo,
                git_ref,
                ..
            } => match git_ref {
                Some(r) => format!("github:{owner}/{repo}/{r}"),
                None => format!("github:{owner}/{repo}"),
            },
            FlakeSource::Git { url, git_ref, .. } => match git_ref {
                Some(r) => format!("git+{url} ({r})"),
                None => format!("git+{url}"),
            },
            FlakeSource::Pinned { locked_rev } => format!("pinned ({})", short_rev(locked_rev)),
            FlakeSource::Local => "local path".to_string(),
            FlakeSource::Other { locked_type, .. } => format!("flake ({locked_type})"),
        }
    }

    pub(super) fn locked_rev(&self) -> Option<&str> {
        match self {
            FlakeSource::GitHub { locked_rev, .. }
            | FlakeSource::Git { locked_rev, .. }
            | FlakeSource::Pinned { locked_rev } => Some(locked_rev.as_str()),
            FlakeSource::Other { locked_rev, .. } => locked_rev.as_deref(),
            FlakeSource::Local => None,
        }
    }
}

pub(super) enum FlakeCheck {
    SkippedLocal,
    UpToDate { version: String },
    Outdated { current: String, latest: String },
    Failed(String),
}

pub(super) enum FlakeUpdateOutcome {
    Updated { from: String, to: String },
    UpToDate { version: String },
}

pub(super) fn short_rev(rev: &str) -> String {
    rev.chars().take(7).collect()
}

/// Parse root-level direct inputs from a Nix `flake.lock` JSON document.
pub(super) fn parse_flake_lock(content: &str) -> Result<Vec<(String, FlakeSource)>, String> {
    let val: Value =
        serde_json::from_str(content).map_err(|err| format!("invalid flake.lock JSON: {err}"))?;
    let root_name = val.get("root").and_then(Value::as_str).unwrap_or("root");
    let Some(nodes) = val.get("nodes").and_then(Value::as_object) else {
        return Err("flake.lock missing `nodes` object".to_string());
    };
    let Some(root_inputs) = nodes
        .get(root_name)
        .and_then(|n| n.get("inputs"))
        .and_then(Value::as_object)
    else {
        return Ok(Vec::new());
    };

    let mut inputs = Vec::new();
    for (input_name, target) in root_inputs {
        // Array entries are `follows` references, not independent inputs.
        let Some(node_name) = target.as_str() else {
            continue;
        };
        let Some(node) = nodes.get(node_name) else {
            continue;
        };
        let locked = node.get("locked");
        let original = node.get("original");
        let source = parse_node_source(locked, original);
        inputs.push((input_name.clone(), source));
    }

    inputs.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(inputs)
}

/// Read locked revisions for every root input in `flake.lock`.
pub(super) fn read_locked_revs(repo_root: &Path) -> HashMap<String, String> {
    let path = repo_root.join("flake.lock");
    let Ok(content) = std::fs::read_to_string(&path) else {
        return HashMap::new();
    };
    let Ok(inputs) = parse_flake_lock(&content) else {
        return HashMap::new();
    };
    inputs
        .into_iter()
        .filter_map(|(name, src)| src.locked_rev().map(|rev| (name, rev.to_string())))
        .collect()
}

fn parse_node_source(locked: Option<&Value>, original: Option<&Value>) -> FlakeSource {
    let Some(locked) = locked else {
        return FlakeSource::Local;
    };
    let locked_rev = locked
        .get("rev")
        .and_then(Value::as_str)
        .map(str::to_string);
    let locked_type = locked
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("unknown");

    if locked_type == "path" {
        return FlakeSource::Local;
    }

    // An explicit `rev` in `flake.nix` pins this input against `nix flake update`.
    if original.and_then(|o| o.get("rev")).is_some() {
        if let Some(rev) = locked_rev {
            return FlakeSource::Pinned { locked_rev: rev };
        }
    }

    let git_ref = original
        .and_then(|o| o.get("ref"))
        .and_then(Value::as_str)
        .map(str::to_string);

    match locked_type {
        "github" => {
            let custom_host = original
                .and_then(|o| o.get("host"))
                .and_then(Value::as_str)
                .is_some_and(|h| !h.eq_ignore_ascii_case("github.com"));
            if custom_host {
                return FlakeSource::Other {
                    locked_type: locked_type.to_string(),
                    locked_rev,
                };
            }
            if let (Some(owner), Some(repo), Some(rev)) = (
                locked.get("owner").and_then(Value::as_str),
                locked.get("repo").and_then(Value::as_str),
                locked_rev.as_deref(),
            ) {
                return FlakeSource::GitHub {
                    owner: owner.to_string(),
                    repo: repo.to_string(),
                    git_ref,
                    locked_rev: rev.to_string(),
                };
            }
            FlakeSource::Other {
                locked_type: locked_type.to_string(),
                locked_rev,
            }
        }
        "git" => {
            if let (Some(url), Some(rev)) = (
                locked.get("url").and_then(Value::as_str),
                locked_rev.as_deref(),
            ) {
                return FlakeSource::Git {
                    url: url.to_string(),
                    git_ref,
                    locked_rev: rev.to_string(),
                };
            }
            FlakeSource::Other {
                locked_type: locked_type.to_string(),
                locked_rev,
            }
        }
        "indirect" if locked_rev.is_none() => FlakeSource::Local,
        _ => FlakeSource::Other {
            locked_type: locked_type.to_string(),
            locked_rev,
        },
    }
}

fn encode_path_segment(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

pub(super) fn check_flake_input(
    input_name: &str,
    source: &FlakeSource,
    explicit_target: bool,
    fetch_json: &dyn Fn(&str) -> Result<Value, String>,
    out: &Printer,
) -> FlakeCheck {
    match source {
        FlakeSource::Local => FlakeCheck::SkippedLocal,
        FlakeSource::Pinned { locked_rev } => FlakeCheck::UpToDate {
            version: format!("{} (pinned)", short_rev(locked_rev)),
        },
        FlakeSource::GitHub {
            owner,
            repo,
            git_ref,
            locked_rev,
        } => {
            let ref_label = git_ref.as_deref().unwrap_or("HEAD");
            out.step(
                "flake",
                &[
                    format!("{input_name} -> {owner}/{repo}"),
                    format!("ref={ref_label}"),
                ],
            );
            let endpoint = format!(
                "repos/{owner}/{repo}/commits/{}",
                encode_path_segment(ref_label)
            );
            let val = match fetch_json(&endpoint) {
                Ok(v) => v,
                Err(err) => return FlakeCheck::Failed(err),
            };
            let Some(latest_rev) = val.get("sha").and_then(Value::as_str) else {
                return FlakeCheck::Failed(format!(
                    "GitHub commit JSON for {owner}/{repo} ({ref_label}) missing `sha`"
                ));
            };
            if latest_rev.eq_ignore_ascii_case(locked_rev) {
                FlakeCheck::UpToDate {
                    version: short_rev(locked_rev),
                }
            } else {
                FlakeCheck::Outdated {
                    current: short_rev(locked_rev),
                    latest: short_rev(latest_rev),
                }
            }
        }
        FlakeSource::Git {
            url,
            git_ref,
            locked_rev,
        } => {
            if tool::which("git").is_none() {
                return if explicit_target {
                    FlakeCheck::Outdated {
                        current: short_rev(locked_rev),
                        latest: "update".to_string(),
                    }
                } else {
                    FlakeCheck::SkippedLocal
                };
            }
            let ref_arg = git_ref.as_deref().unwrap_or("HEAD");
            out.step(
                "flake",
                &[format!("{input_name} -> {url}"), format!("ref={ref_arg}")],
            );
            let res = match cmd::output("git", &["ls-remote", url, ref_arg]) {
                Ok(res) => res,
                Err(err) => return FlakeCheck::Failed(format!("failed to run git: {err}")),
            };
            if !res.status.success() {
                return FlakeCheck::Failed(format!(
                    "`git ls-remote` failed: {}",
                    short_err(&res.stderr)
                ));
            }
            let Some(latest_rev) = parse_ls_remote_rev(&res.stdout, git_ref.as_deref()) else {
                return FlakeCheck::Failed(format!(
                    "could not resolve ref `{ref_arg}` from `{url}`"
                ));
            };
            if latest_rev.eq_ignore_ascii_case(locked_rev) {
                FlakeCheck::UpToDate {
                    version: short_rev(locked_rev),
                }
            } else {
                FlakeCheck::Outdated {
                    current: short_rev(locked_rev),
                    latest: short_rev(&latest_rev),
                }
            }
        }
        FlakeSource::Other { locked_rev, .. } => {
            if explicit_target {
                FlakeCheck::Outdated {
                    current: locked_rev
                        .as_deref()
                        .map_or_else(|| "locked".to_string(), short_rev),
                    latest: "update".to_string(),
                }
            } else {
                FlakeCheck::SkippedLocal
            }
        }
    }
}

/// Extract the target commit SHA from `git ls-remote`, preferring peeled tag refs (`^{}`).
pub(super) fn parse_ls_remote_rev(stdout: &str, git_ref: Option<&str>) -> Option<String> {
    let mut fallback: Option<String> = None;
    let peeled_head = git_ref.map(|r| format!("refs/tags/{r}^{{}}"));
    let branch_ref = git_ref.map(|r| format!("refs/heads/{r}"));
    let tag_ref = git_ref.map(|r| format!("refs/tags/{r}"));

    for line in stdout.lines() {
        let mut parts = line.split_whitespace();
        let (Some(sha), Some(ref_name)) = (parts.next(), parts.next()) else {
            continue;
        };
        if peeled_head.as_deref() == Some(ref_name) {
            return Some(sha.to_string());
        }
        if git_ref.is_none() && ref_name == "HEAD" {
            return Some(sha.to_string());
        }
        if branch_ref.as_deref() == Some(ref_name)
            || tag_ref.as_deref() == Some(ref_name)
            || git_ref == Some(ref_name)
            || fallback.is_none()
        {
            fallback = Some(sha.to_string());
        }
    }
    fallback
}

/// Run a single batched `nix flake update <inputs...>` inside `repo_root`.
pub(super) fn apply_flake_updates(
    repo_root: &Path,
    input_names: &[String],
    out: &Printer,
) -> Result<HashMap<String, FlakeUpdateOutcome>, String> {
    let before = read_locked_revs(repo_root);

    let mut step_args = vec!["update".to_string()];
    step_args.extend(input_names.iter().cloned());
    out.step("nix flake", &step_args);

    let mut cmd = Command::new("nix");
    cmd.current_dir(repo_root).arg("flake").arg("update");
    for name in input_names {
        cmd.arg(name);
    }

    let output = cmd
        .output()
        .map_err(|err| format!("failed to run `nix flake update`: {err}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        if stderr.contains("unknown object format 'sha256'") {
            update_lock_via_staged_dir(repo_root, input_names)?;
        } else {
            return Err(format!("`nix flake update` failed: {}", short_err(&stderr)));
        }
    }

    let after = read_locked_revs(repo_root);
    let mut outcomes = HashMap::new();
    for name in input_names {
        let prev = before.get(name).map(String::as_str).unwrap_or("locked");
        let next = after.get(name).map(String::as_str).unwrap_or(prev);
        if prev == next {
            outcomes.insert(
                name.clone(),
                FlakeUpdateOutcome::UpToDate {
                    version: short_rev(next),
                },
            );
        } else {
            outcomes.insert(
                name.clone(),
                FlakeUpdateOutcome::Updated {
                    from: short_rev(prev),
                    to: short_rev(next),
                },
            );
        }
    }

    Ok(outcomes)
}

/// Work around Nix/libgit2 lacking support for SHA-256 Git object format.
///
/// Copies only `flake.nix` and `flake.lock` into a private non-Git temp dir so
/// `path:` never copies untracked files (or secrets) into `/nix/store`, then
/// atomically replaces `repo_root/flake.lock` on success.
fn update_lock_via_staged_dir(repo_root: &Path, input_names: &[String]) -> Result<(), String> {
    use std::time::{SystemTime, UNIX_EPOCH};

    struct StageDir(std::path::PathBuf);
    impl Drop for StageDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let stage_path =
        std::env::temp_dir().join(format!("coffee-up-flake-{}-{nanos}", std::process::id()));
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder
        .create(&stage_path)
        .map_err(|err| format!("coffee: failed to create staging dir for flake update: {err}"))?;
    let stage = StageDir(stage_path);

    let flake_nix_src = repo_root.join("flake.nix");
    let flake_nix_dst = stage.0.join("flake.nix");
    std::fs::copy(&flake_nix_src, &flake_nix_dst)
        .map_err(|err| format!("coffee: failed to stage {}: {err}", flake_nix_src.display()))?;

    let lock_src = repo_root.join("flake.lock");
    let lock_dst = stage.0.join("flake.lock");
    if lock_src.is_file() {
        std::fs::copy(&lock_src, &lock_dst)
            .map_err(|err| format!("coffee: failed to stage {}: {err}", lock_src.display()))?;
    }

    let mut cmd = Command::new("nix");
    cmd.current_dir(&stage.0)
        .arg("flake")
        .arg("update")
        .arg("--flake")
        .arg(format!("path:{}", stage.0.display()));
    if lock_dst.is_file() {
        cmd.arg("--reference-lock-file").arg(&lock_dst);
    }
    cmd.arg("--output-lock-file").arg(&lock_dst);
    for name in input_names {
        cmd.arg(name);
    }
    let output = cmd
        .output()
        .map_err(|err| format!("coffee: failed to run staged `nix flake update`: {err}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "coffee: Nix's libgit2 cannot open this SHA-256 Git repository, and staged update failed: {}; run `nix flake update --flake path:. {}` manually after checking no untracked secrets exist",
            short_err(&stderr),
            input_names.join(" ")
        ));
    }

    let new_lock = std::fs::read(&lock_dst)
        .map_err(|err| format!("coffee: failed to read updated staged flake.lock: {err}"))?;
    let tmp_lock = repo_root.join(format!(".flake.lock.coffee-{}-{nanos}", std::process::id()));
    std::fs::write(&tmp_lock, new_lock)
        .map_err(|err| format!("coffee: failed to write temporary flake.lock: {err}"))?;
    if let Err(err) = std::fs::rename(&tmp_lock, &lock_src) {
        let _ = std::fs::remove_file(&tmp_lock);
        return Err(format!(
            "coffee: failed to replace {}: {err}",
            lock_src.display()
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_github_git_pinned_local_and_skips_follows() {
        let lock = r#"{
            "version": 7,
            "root": "root",
            "nodes": {
                "root": {
                    "inputs": {
                        "coffee": "coffee",
                        "nixpkgs": "nixpkgs",
                        "custom": "custom",
                        "pinned": "pinned",
                        "local": "local",
                        "followed": ["nixpkgs"]
                    }
                },
                "coffee": {
                    "locked": {
                        "type": "github",
                        "owner": "kiyors",
                        "repo": "coffee",
                        "rev": "abcdef1234567890"
                    },
                    "original": {
                        "type": "github",
                        "owner": "kiyors",
                        "repo": "coffee"
                    }
                },
                "nixpkgs": {
                    "locked": {
                        "type": "github",
                        "owner": "NixOS",
                        "repo": "nixpkgs",
                        "rev": "11111112222222"
                    },
                    "original": {
                        "type": "github",
                        "owner": "NixOS",
                        "repo": "nixpkgs",
                        "ref": "nixos-unstable"
                    }
                },
                "custom": {
                    "locked": {
                        "type": "git",
                        "url": "https://example.com/repo.git",
                        "rev": "99999998888888"
                    },
                    "original": {
                        "type": "git",
                        "url": "https://example.com/repo.git",
                        "ref": "main"
                    }
                },
                "pinned": {
                    "locked": {
                        "type": "github",
                        "owner": "NixOS",
                        "repo": "nix",
                        "rev": "deadbeef1234567"
                    },
                    "original": {
                        "type": "github",
                        "owner": "NixOS",
                        "repo": "nix",
                        "rev": "deadbeef1234567"
                    }
                },
                "local": {
                    "locked": {
                        "type": "path",
                        "path": "/tmp/local"
                    },
                    "original": {
                        "type": "path",
                        "path": "/tmp/local"
                    }
                }
            }
        }"#;

        let parsed = parse_flake_lock(lock).expect("valid flake.lock");
        let names: Vec<&str> = parsed.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(
            names,
            vec!["coffee", "custom", "local", "nixpkgs", "pinned"]
        );

        assert!(matches!(
            &parsed[0].1,
            FlakeSource::GitHub { owner, repo, git_ref: None, locked_rev }
                if owner == "kiyors" && repo == "coffee" && locked_rev == "abcdef1234567890"
        ));
        assert!(matches!(
            &parsed[1].1,
            FlakeSource::Git { url, git_ref: Some(r), .. }
                if url == "https://example.com/repo.git" && r == "main"
        ));
        assert!(matches!(parsed[2].1, FlakeSource::Local));
        assert!(matches!(
            &parsed[3].1,
            FlakeSource::GitHub { git_ref: Some(r), .. } if r == "nixos-unstable"
        ));
        assert!(matches!(parsed[4].1, FlakeSource::Pinned { .. }));
    }

    #[test]
    fn encodes_branch_slashes_for_github_commit_api() {
        assert_eq!(encode_path_segment("nixos-24.11"), "nixos-24.11");
        assert_eq!(encode_path_segment("release/v1.0"), "release%2Fv1.0");
    }

    #[test]
    fn checks_github_flake_input_outdated_and_up_to_date() {
        let out = Printer::quiet(true);
        let source = FlakeSource::GitHub {
            owner: "kiyors".into(),
            repo: "coffee".into(),
            git_ref: Some("main".into()),
            locked_rev: "1111111000000000".into(),
        };

        let same = check_flake_input(
            "coffee",
            &source,
            false,
            &|endpoint| {
                assert_eq!(endpoint, "repos/kiyors/coffee/commits/main");
                Ok(serde_json::json!({ "sha": "1111111000000000" }))
            },
            &out,
        );
        assert!(matches!(same, FlakeCheck::UpToDate { version } if version == "1111111"));

        let newer = check_flake_input(
            "coffee",
            &source,
            false,
            &|_| Ok(serde_json::json!({ "sha": "2222222ffffffff" })),
            &out,
        );
        assert!(matches!(
            newer,
            FlakeCheck::Outdated { current, latest }
                if current == "1111111" && latest == "2222222"
        ));
    }

    #[test]
    fn parses_ls_remote_and_prefers_peeled_tag_commits() {
        let out = "aaaaaaa\trefs/tags/v1.0\nbbbbbbb\trefs/tags/v1.0^{}\n";
        assert_eq!(
            parse_ls_remote_rev(out, Some("v1.0")).as_deref(),
            Some("bbbbbbb")
        );
        let head = "ccccccc\tHEAD\n";
        assert_eq!(parse_ls_remote_rev(head, None).as_deref(), Some("ccccccc"));
    }

    #[test]
    fn updates_flake_lock_in_a_sha256_git_repository() {
        use std::time::{SystemTime, UNIX_EPOCH};

        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "coffee-up-sha256-test-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let cleanup = || {
            let _ = std::fs::remove_dir_all(&dir);
        };

        let git_ok = |args: &[&str]| {
            Command::new("git")
                .current_dir(&dir)
                .args(args)
                .output()
                .map(|o| o.status.success())
                .unwrap_or(false)
        };
        if !git_ok(&["init", "--object-format=sha256", "-q"]) {
            cleanup();
            return;
        }
        std::fs::write(
            dir.join("flake.nix"),
            "{ inputs.self.submodules = false; outputs = { self }: {}; }\n",
        )
        .unwrap();
        assert!(git_ok(&["add", "flake.nix"]));
        assert!(git_ok(&[
            "-c",
            "user.name=test",
            "-c",
            "user.email=test@example.com",
            "commit",
            "-q",
            "-m",
            "init",
        ]));

        let out = Printer::quiet(true);
        let res = apply_flake_updates(&dir, &[], &out);
        let lock_exists = dir.join("flake.lock").is_file();
        cleanup();

        if let Err(err) = res {
            panic!("expected sha256 flake update to succeed: {err}");
        }
        assert!(lock_exists, "expected flake.lock to be written");
    }
}
