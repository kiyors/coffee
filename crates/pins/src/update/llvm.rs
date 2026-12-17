//! `update llvm`: pin an official LLVM release from llvm/llvm-project's
//! GitHub releases, and keep the recent releases beside it.
//!
//! Every release ships `.tar.zst` archives per platform next to `.tar.xz`
//! copies and small `.sig`/`.jsonl` assets. The GitHub API lists each asset
//! with its sha256 digest, so only metadata is downloaded here: the Nix side
//! fetches the `.tar.zst` archive with that hash. GitHub's recorded digest is
//! the trust anchor; an archive without one is fatal rather than falling back
//! to an unverified source. LLVM's `.sig`/`.jsonl` files are not checked
//! locally, so this is the same trust tier as Deno, not an independent anchor.
//!
//! Not every release builds every platform (the 23.1.6-23.1.8 releases have no
//! macOS ARM64 archive). A release is pinned with the platforms it ships, and
//! the Nix side refuses a system the release lacks; "latest" and lines skip
//! releases without a build for the current system.

use std::path::Path;

use anyhow::{bail, Context, Result};
use indexmap::IndexMap;
use serde::Deserialize;
use serde_json::{Map, Value};

use super::{history, Fetch, Plan};
use crate::http::Http;
use crate::source::{self, Source};
use crate::sri;

/// llvm/llvm-project's release list: newest first, with each release's assets.
const RELEASES: &str = "https://api.github.com/repos/llvm/llvm-project/releases?per_page=100";

/// llvm/llvm-project's GitHub repository.
pub(crate) const REPO: &str = "llvm/llvm-project";

/// The prefix on LLVM release tags: `llvmorg-<version>`.
pub(crate) const TAG_PREFIX: &str = "llvmorg-";

const PATH: &str = "data/llvm/llvm.json";

/// Nix system -> the platform token in `LLVM-<version>-<token>.tar.zst`, in
/// `lib/common/systems.nix` order.
pub(crate) const PLATFORMS: [(&str, &str); 3] = [
    ("x86_64-linux", "Linux-X64"),
    ("aarch64-linux", "Linux-ARM64"),
    ("aarch64-darwin", "macOS-ARM64"),
];

// The literal stays for the text-based sync check; `platforms` is the
// canonical system list that the compiler checks it against.
const _: () = assert!(crate::platforms::matches(PLATFORMS));

/// One llvm/llvm-project release, as the release API reports it.
#[derive(Debug, Clone, Deserialize)]
struct Release {
    tag_name: String,
    #[serde(default)]
    published_at: Option<String>,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    assets: Vec<Asset>,
}

/// One asset of an LLVM release; `digest` is null on some assets.
#[derive(Debug, Clone, Deserialize)]
struct Asset {
    name: String,
    digest: Option<String>,
}

/// Fetch and validate `data/llvm/llvm.json`, without writing it. `version`
/// pins a specific release; `None` pins the newest stable release with a
/// build for at least one supported system.
pub(crate) fn plan(http: &Http, version: Option<String>, root: &Path) -> Result<Plan> {
    let release = match version {
        Some(version) => {
            let tag = tag_for(&version);
            let release: Release =
                serde_json::from_value(source::release_by_tag(http, REPO, &tag)?)
                    .with_context(|| format!("failed to parse LLVM release {tag}"))?;
            if release.draft || release.prerelease {
                bail!(
                    "crucible: {tag} is a draft or prerelease; only stable LLVM releases are pinned"
                );
            }
            if release.tag_name != tag {
                bail!(
                    "crucible: GitHub returned {} for LLVM tag {tag}",
                    release.tag_name
                );
            }
            release
        }
        None => {
            let releases: Vec<Release> = serde_json::from_slice(&http.get(RELEASES)?)
                .context("failed to parse the LLVM release list")?;
            newest_stable(&releases)?.clone()
        }
    };
    let version = release_version(&release.tag_name)
        .with_context(|| {
            format!(
                "{} is not a stable LLVM release tag (expected {}<X.Y.Z>)",
                release.tag_name, TAG_PREFIX
            )
        })?
        .to_string();
    let date = published(&release)?;
    println!("llvm: {version} ({date})");

    let entry = pin_release(&release, &version, &date)?;
    let releases = history::existing(root, PATH)?;
    Ok(vec![(
        root.join(PATH),
        history::merge(releases, entry, history::RETAIN)?,
    )])
}

/// Re-verify every pinned release against the digest GitHub recorded for its
/// assets; a newer release does not invalidate an older pin.
pub(crate) fn verify<F: Fetch>(http: &F, root: &Path) -> Result<()> {
    let pins = source::read_json(root, PATH)?;
    let releases = pins
        .get("releases")
        .and_then(Value::as_object)
        .with_context(|| format!("{PATH} has no releases window"))?;
    let mut failures = Vec::new();

    let latest = pins.get("latest").and_then(Value::as_str).unwrap_or("");
    if !releases.contains_key(latest) {
        failures.push(format!(
            "llvm: latest names {latest}, which the releases window does not have"
        ));
    }

    for (version, pin) in releases {
        if pin.get("version").and_then(Value::as_str) != Some(version.as_str()) {
            failures.push(format!("llvm {version}: entry names another version"));
            continue;
        }
        let tag = format!("{TAG_PREFIX}{version}");
        let upstream: Release = match source::release_by_tag(http, REPO, &tag)
            .and_then(|value| serde_json::from_value(value).context("bad LLVM release JSON"))
        {
            Ok(release) => release,
            Err(err) => {
                failures.push(format!("llvm {version}: {err:#}"));
                continue;
            }
        };
        let Some(platforms) = pin.get("platforms").and_then(Value::as_object) else {
            failures.push(format!("llvm {version}: no platforms"));
            continue;
        };
        for (system, pinned) in platforms {
            let Some((_, platform)) = PLATFORMS.iter().find(|(known, _)| known == system) else {
                failures.push(format!("llvm {version}: unknown system {system}"));
                continue;
            };
            let file = archive(version, platform);
            let Some(asset) = upstream.assets.iter().find(|asset| asset.name == file) else {
                failures.push(format!("llvm {version} {system}: upstream has no {file}"));
                continue;
            };
            let Some(hex) = asset
                .digest
                .as_deref()
                .and_then(|digest| digest.strip_prefix("sha256:"))
            else {
                failures.push(format!(
                    "llvm {version} {system}: no sha256 digest for {file}"
                ));
                continue;
            };
            let expected = match sri::from_hex(hex) {
                Ok(expected) => expected,
                Err(err) => {
                    failures.push(format!("llvm {version} {system}: bad digest: {err:#}"));
                    continue;
                }
            };
            let pinned_hash = match source::platform_hash(pin, system) {
                Ok(hash) => hash,
                Err(err) => {
                    failures.push(format!("llvm {version} {system}: {err:#}"));
                    continue;
                }
            };
            if pinned_hash != expected {
                failures.push(format!(
                    "llvm {version} {system}: pinned {pinned_hash}, GitHub recorded {expected}"
                ));
            }
            let expected_url = source::release_url(REPO, &tag, &file);
            let pinned_url = pinned.get("url").and_then(Value::as_str).unwrap_or("");
            if pinned_url != expected_url {
                failures.push(format!(
                    "llvm {version} {system}: pinned {pinned_url}, expected {expected_url}"
                ));
            }
        }
    }
    if failures.is_empty() {
        Ok(())
    } else {
        bail!("{}", failures.join("; "))
    }
}

/// The newest stable LLVM release that has an archive for at least one
/// supported system. Drafts, prereleases, rejected `llvmorg-*-rc*`/`-init`
/// tags and Windows-only releases do not count.
fn newest_stable(releases: &[Release]) -> Result<&Release> {
    releases
        .iter()
        .filter(|release| !release.draft && !release.prerelease)
        .filter(|release| {
            release_version(&release.tag_name).is_some_and(|version| {
                PLATFORMS.iter().any(|&(_, platform)| {
                    release
                        .assets
                        .iter()
                        .any(|asset| asset.name == archive(version, platform))
                })
            })
        })
        .max_by(|a, b| {
            let date = |release: &Release| release.published_at.clone().unwrap_or_default();
            let version = |release: &Release| {
                release_version(&release.tag_name)
                    .map(version_key)
                    .unwrap_or_default()
            };
            date(a)
                .cmp(&date(b))
                .then_with(|| version(a).cmp(&version(b)))
        })
        .with_context(|| "GitHub has no stable LLVM release with a build for a supported system")
}

/// `{ version, date, platforms.<system> = { url, hash } }` for one release,
/// with only the systems upstream ships an archive for.
fn pin_release(release: &Release, version: &str, date: &str) -> Result<Value> {
    let tag = format!("{TAG_PREFIX}{version}");
    let mut platforms = IndexMap::new();
    for (system, platform) in PLATFORMS {
        let file = archive(version, platform);
        let Some(asset) = release.assets.iter().find(|asset| asset.name == file) else {
            println!("  {system}: no {file} asset; not pinned");
            continue;
        };
        // GitHub's recorded digest is the anchor; never fall back to a hash
        // from anywhere else when it is missing.
        let digest = asset
            .digest
            .as_deref()
            .and_then(|digest| digest.strip_prefix("sha256:"))
            .with_context(|| format!("{tag}'s {file} asset has no sha256 digest"))?;
        let hash = sri::from_hex(digest)
            .with_context(|| format!("{tag}'s {file} asset has a bad sha256 digest"))?;
        platforms.insert(
            system.to_string(),
            Source {
                url: source::release_url(REPO, &tag, &file),
                hash,
            },
        );
    }
    if platforms.is_empty() {
        bail!(
            "crucible: LLVM {version} has no build for any supported system ({}); nothing to pin",
            PLATFORMS.map(|(system, _)| system).join(", ")
        );
    }

    let mut entry = Map::new();
    entry.insert("version".to_string(), Value::String(version.to_string()));
    entry.insert("date".to_string(), Value::String(date.to_string()));
    entry.insert("platforms".to_string(), serde_json::to_value(platforms)?);
    Ok(Value::Object(entry))
}

/// The publish date the window is ordered by, as `YYYY-MM-DD`.
fn published(release: &Release) -> Result<String> {
    let time = release
        .published_at
        .as_deref()
        .with_context(|| format!("the LLVM release {} has no published_at", release.tag_name))?;
    time.split('T')
        .next()
        .filter(|date| date.len() == 10)
        .map(str::to_owned)
        .with_context(|| {
            format!(
                "{}'s published_at is {time}, not an ISO 8601 date",
                release.tag_name
            )
        })
}

/// `LLVM-<version>-<platform>.tar.zst`, the archive name upstream publishes.
fn archive(version: &str, platform: &str) -> String {
    format!("LLVM-{version}-{platform}.tar.zst")
}

/// The tag for a requested release: `23.1.5` and `llvmorg-23.1.5` both name
/// `llvmorg-23.1.5`.
fn tag_for(version: &str) -> String {
    let spec = version.trim();
    let version = spec.strip_prefix(TAG_PREFIX).unwrap_or(spec);
    format!("{TAG_PREFIX}{version}")
}

/// The bare version of a stable `llvmorg-<X.Y.Z>` tag, or `None` for an rc,
/// init or otherwise non-release tag.
fn release_version(tag: &str) -> Option<&str> {
    let version = tag.strip_prefix(TAG_PREFIX)?;
    let mut parts = version.split('.');
    let mut count = 0;
    for part in parts.by_ref() {
        if part.is_empty() || !part.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        count += 1;
    }
    (count == 3).then_some(version)
}

/// A release version as integers, for tie-breaking same-day releases.
fn version_key(version: &str) -> [u64; 3] {
    let mut parts = version.split('.').map(|part| part.parse().unwrap_or(0));
    [
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEX: &str = "c3107384835f788768f614db610e87fba7077f125ca950eb02a78bab0a308065";

    fn releases(json: &str) -> Vec<Release> {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn accepts_stable_release_tags_only() {
        assert_eq!(release_version("llvmorg-23.1.8"), Some("23.1.8"));
        for tag in [
            "llvmorg-23.1.8-rc3",
            "llvmorg-24-init",
            "llvmorg-23.1",
            "llvmorg-23.1.8.1",
            "v23.1.8",
            "llvmorg-",
            "llvmorg-a.b.c",
        ] {
            assert_eq!(release_version(tag), None, "{tag}");
        }
        assert_eq!(tag_for("23.1.5"), "llvmorg-23.1.5");
        assert_eq!(tag_for(" llvmorg-23.1.5 "), "llvmorg-23.1.5");
    }

    #[test]
    fn archive_names_match_upstream() {
        assert_eq!(
            archive("23.1.5", "Linux-X64"),
            "LLVM-23.1.5-Linux-X64.tar.zst"
        );
        assert_eq!(
            archive("23.1.5", "Linux-ARM64"),
            "LLVM-23.1.5-Linux-ARM64.tar.zst"
        );
        assert_eq!(
            archive("23.1.5", "macOS-ARM64"),
            "LLVM-23.1.5-macOS-ARM64.tar.zst"
        );
    }

    #[test]
    fn newest_stable_skips_rc_init_draft_and_unsupported_releases() {
        let list = releases(
            r#"[
              { "tag_name": "llvmorg-24-init", "published_at": "2026-12-16T00:00:00Z", "assets": [] },
              { "tag_name": "llvmorg-23.2.0-rc1", "published_at": "2026-12-16T00:00:00Z", "prerelease": true, "assets": [
                  { "name": "LLVM-23.2.0-rc1-Linux-X64.tar.zst", "digest": null } ] },
              { "tag_name": "llvmorg-23.1.9", "published_at": "2026-12-16T00:00:00Z", "draft": true, "assets": [
                  { "name": "LLVM-23.1.9-Linux-X64.tar.zst", "digest": null } ] },
              { "tag_name": "llvmorg-23.1.8", "published_at": "2026-12-15T12:17:35Z", "assets": [
                  { "name": "LLVM-23.1.8-Linux-X64.tar.zst", "digest": "sha256:00" } ] },
              { "tag_name": "llvmorg-23.1.9-windows", "published_at": "2026-12-17T00:00:00Z", "assets": [
                  { "name": "LLVM-23.1.9-windows-Windows-X64.tar.zst", "digest": "sha256:00" } ] },
              { "tag_name": "llvmorg-23.1.7", "published_at": "2026-12-02T02:35:09Z", "assets": [
                  { "name": "LLVM-23.1.7-Linux-X64.tar.zst", "digest": "sha256:00" } ] }
            ]"#,
        );
        assert_eq!(newest_stable(&list).unwrap().tag_name, "llvmorg-23.1.8");

        // A newer stable release with only Windows assets is skipped: there is
        // no build once the release is installed.
        let windows_only = releases(
            r#"[
              { "tag_name": "llvmorg-23.2.0", "published_at": "2026-12-16T00:00:00Z", "assets": [
                  { "name": "LLVM-23.2.0-Windows-X64.tar.zst", "digest": null } ] },
              { "tag_name": "llvmorg-23.1.8", "published_at": "2026-12-15T12:17:35Z", "assets": [
                  { "name": "LLVM-23.1.8-Linux-ARM64.tar.zst", "digest": "sha256:00" } ] }
            ]"#,
        );
        assert_eq!(
            newest_stable(&windows_only).unwrap().tag_name,
            "llvmorg-23.1.8"
        );

        assert!(newest_stable(&[]).is_err());
        let unsupported = releases(r#"[ { "tag_name": "llvmorg-24-init", "assets": [] } ]"#);
        assert!(newest_stable(&unsupported).is_err());
    }

    #[test]
    fn pins_only_platforms_with_assets() {
        let list = releases(&format!(
            r#"[{{ "tag_name": "llvmorg-23.1.8", "published_at": "2026-12-15T12:17:35Z", "assets": [
                  {{ "name": "LLVM-23.1.8-Linux-X64.tar.zst", "digest": "sha256:{HEX}" }},
                  {{ "name": "LLVM-23.1.8-Linux-ARM64.tar.zst", "digest": "sha256:{HEX}" }},
                  {{ "name": "LLVM-23.1.8-Linux-X64.tar.xz", "digest": "sha256:{HEX}" }}
                ] }}]"#
        ));
        let release = &list[0];
        let entry = pin_release(release, "23.1.8", "2026-12-15").unwrap();
        assert_eq!(entry["version"], "23.1.8");
        assert_eq!(entry["date"], "2026-12-15");
        let platforms = entry["platforms"].as_object().unwrap();
        assert_eq!(
            platforms.keys().map(String::as_str).collect::<Vec<_>>(),
            ["x86_64-linux", "aarch64-linux"]
        );
        let x64 = &platforms["x86_64-linux"];
        assert_eq!(
            x64["url"],
            "https://github.com/llvm/llvm-project/releases/download/llvmorg-23.1.8/LLVM-23.1.8-Linux-X64.tar.zst"
        );
        assert_eq!(x64["hash"], sri::from_hex(HEX).unwrap());

        // An archive that exists must carry the digest GitHub recorded.
        let no_digest = releases(
            r#"[{ "tag_name": "llvmorg-23.1.8", "published_at": "2026-12-15T12:17:35Z", "assets": [
              { "name": "LLVM-23.1.8-Linux-X64.tar.zst", "digest": null }
            ] }]"#,
        );
        let err = pin_release(&no_digest[0], "23.1.8", "2026-12-15")
            .unwrap_err()
            .to_string();
        assert!(err.contains("no sha256 digest"), "{err}");

        let windows_only = releases(
            r#"[{ "tag_name": "llvmorg-23.2.0", "published_at": "2026-12-16T00:00:00Z", "assets": [
              { "name": "LLVM-23.2.0-Windows-X64.tar.zst", "digest": "sha256:00" }
            ] }]"#,
        );
        assert!(pin_release(&windows_only[0], "23.2.0", "2026-12-16").is_err());
    }

    #[test]
    fn a_publish_time_must_carry_a_date() {
        let release = |published_at: Option<&str>| Release {
            tag_name: "llvmorg-23.1.8".to_string(),
            published_at: published_at.map(str::to_string),
            prerelease: false,
            draft: false,
            assets: Vec::new(),
        };
        assert_eq!(
            published(&release(Some("2026-12-15T12:17:35Z"))).unwrap(),
            "2026-12-15"
        );
        assert!(published(&release(None)).is_err());
        assert!(published(&release(Some("December 2026"))).is_err());
    }
}
