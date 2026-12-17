//! `update lean`: pin a Lean 4 release from leanprover/lean4's GitHub
//! releases, and keep the recent releases beside it.
//!
//! Every release publishes `.tar.zst` (and `.zip`) archives per platform next
//! to a Windows build. The GitHub API lists each asset with its sha256 digest,
//! so only metadata is downloaded here: the Nix side fetches the `.tar.zst`
//! archive with that hash. GitHub's recorded digest is the trust anchor, the
//! same tier as Deno and LLVM; an archive without one is fatal rather than
//! falling back to an unverified source.
//!
//! Lean publishes an archive for every supported system today, but a release
//! is still pinned with only the platforms it ships, and the Nix side refuses
//! a system the release lacks; "latest" and lines skip releases without a
//! build for the current system.

use std::path::Path;

use anyhow::{bail, Context, Result};
use indexmap::IndexMap;
use serde::Deserialize;
use serde_json::{Map, Value};

use super::{history, Fetch, Plan};
use crate::http::Http;
use crate::source::{self, Source};
use crate::sri;

/// leanprover/lean4's release list: newest first, with each release's assets.
const RELEASES: &str = "https://api.github.com/repos/leanprover/lean4/releases?per_page=100";

/// leanprover/lean4's GitHub repository.
pub(crate) const REPO: &str = "leanprover/lean4";

/// The prefix on Lean release tags: `v<version>`.
pub(crate) const TAG_PREFIX: &str = "v";

const PATH: &str = "data/lean/lean.json";

/// Nix system -> the platform token in `lean-<version>-<token>.tar.zst`, in
/// `lib/common/systems.nix` order.
pub(crate) const PLATFORMS: [(&str, &str); 3] = [
    ("x86_64-linux", "linux"),
    ("aarch64-linux", "linux_aarch64"),
    ("aarch64-darwin", "darwin_aarch64"),
];

// The literal stays for the text-based sync check; `platforms` is the
// canonical system list that the compiler checks it against.
const _: () = assert!(crate::platforms::matches(PLATFORMS));

/// One leanprover/lean4 release, as the release API reports it.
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

/// One asset of a Lean release; `digest` is null on some assets.
#[derive(Debug, Clone, Deserialize)]
struct Asset {
    name: String,
    digest: Option<String>,
}

/// Fetch and validate `data/lean/lean.json`, without writing it. `version`
/// pins a specific release; `None` pins the newest stable release with a
/// build for at least one supported system.
pub(crate) fn plan(http: &Http, version: Option<String>, root: &Path) -> Result<Plan> {
    let release = match version {
        Some(version) => {
            let tag = tag_for(&version);
            let release: Release =
                serde_json::from_value(source::release_by_tag(http, REPO, &tag)?)
                    .with_context(|| format!("failed to parse Lean release {tag}"))?;
            if release.draft || release.prerelease {
                bail!(
                    "crucible: {tag} is a draft or prerelease; only stable Lean releases are pinned"
                );
            }
            if release.tag_name != tag {
                bail!(
                    "crucible: GitHub returned {} for Lean tag {tag}",
                    release.tag_name
                );
            }
            release
        }
        None => {
            let releases: Vec<Release> = serde_json::from_slice(&http.get(RELEASES)?)
                .context("failed to parse the Lean release list")?;
            newest_stable(&releases)?.clone()
        }
    };
    let version = release_version(&release.tag_name)
        .with_context(|| {
            format!(
                "{} is not a stable Lean release tag (expected {}<X.Y.Z>)",
                release.tag_name, TAG_PREFIX
            )
        })?
        .to_string();
    let date = published(&release)?;
    println!("lean: {version} ({date})");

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
            "lean: latest names {latest}, which the releases window does not have"
        ));
    }

    for (version, pin) in releases {
        if pin.get("version").and_then(Value::as_str) != Some(version.as_str()) {
            failures.push(format!("lean {version}: entry names another version"));
            continue;
        }
        let tag = format!("{TAG_PREFIX}{version}");
        let upstream: Release = match source::release_by_tag(http, REPO, &tag)
            .and_then(|value| serde_json::from_value(value).context("bad Lean release JSON"))
        {
            Ok(release) => release,
            Err(err) => {
                failures.push(format!("lean {version}: {err:#}"));
                continue;
            }
        };
        let Some(platforms) = pin.get("platforms").and_then(Value::as_object) else {
            failures.push(format!("lean {version}: no platforms"));
            continue;
        };
        for (system, pinned) in platforms {
            let Some((_, platform)) = PLATFORMS.iter().find(|(known, _)| known == system) else {
                failures.push(format!("lean {version}: unknown system {system}"));
                continue;
            };
            let file = archive(version, platform);
            let Some(asset) = upstream.assets.iter().find(|asset| asset.name == file) else {
                failures.push(format!("lean {version} {system}: upstream has no {file}"));
                continue;
            };
            let Some(hex) = asset
                .digest
                .as_deref()
                .and_then(|digest| digest.strip_prefix("sha256:"))
            else {
                failures.push(format!(
                    "lean {version} {system}: no sha256 digest for {file}"
                ));
                continue;
            };
            let expected = match sri::from_hex(hex) {
                Ok(expected) => expected,
                Err(err) => {
                    failures.push(format!("lean {version} {system}: bad digest: {err:#}"));
                    continue;
                }
            };
            let pinned_hash = match source::platform_hash(pin, system) {
                Ok(hash) => hash,
                Err(err) => {
                    failures.push(format!("lean {version} {system}: {err:#}"));
                    continue;
                }
            };
            if pinned_hash != expected {
                failures.push(format!(
                    "lean {version} {system}: pinned {pinned_hash}, GitHub recorded {expected}"
                ));
            }
            let expected_url = source::release_url(REPO, &tag, &file);
            let pinned_url = pinned.get("url").and_then(Value::as_str).unwrap_or("");
            if pinned_url != expected_url {
                failures.push(format!(
                    "lean {version} {system}: pinned {pinned_url}, expected {expected_url}"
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

/// The newest stable Lean release that has an archive for at least one
/// supported system. Drafts, prereleases, rejected `v*-rc*` tags and
/// Windows-only releases do not count.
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
        .with_context(|| "GitHub has no stable Lean release with a build for a supported system")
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
            "crucible: Lean {version} has no build for any supported system ({}); nothing to pin",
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
        .with_context(|| format!("the Lean release {} has no published_at", release.tag_name))?;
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

/// `lean-<version>-<platform>.tar.zst`, the archive name upstream publishes.
fn archive(version: &str, platform: &str) -> String {
    format!("lean-{version}-{platform}.tar.zst")
}

/// The tag for a requested release: `4.37.0` and `v4.37.0` both name
/// `v4.37.0`.
fn tag_for(version: &str) -> String {
    let spec = version.trim();
    let version = spec.strip_prefix(TAG_PREFIX).unwrap_or(spec);
    format!("{TAG_PREFIX}{version}")
}

/// The bare version of a stable `v<X.Y.Z>` tag, or `None` for an rc, draft
/// or otherwise non-release tag.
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
        assert_eq!(release_version("v4.37.0"), Some("4.37.0"));
        for tag in [
            "v4.38.0-rc1",
            "4.37.0",
            "v4.37",
            "v4.37.0.1",
            "v4.37.0-rc2",
            "v",
            "v4.a.0",
        ] {
            assert_eq!(release_version(tag), None, "{tag}");
        }
        assert_eq!(tag_for("4.37.0"), "v4.37.0");
        assert_eq!(tag_for(" v4.37.0 "), "v4.37.0");
    }

    #[test]
    fn archive_names_match_upstream() {
        assert_eq!(archive("4.37.0", "linux"), "lean-4.37.0-linux.tar.zst");
        assert_eq!(
            archive("4.37.0", "linux_aarch64"),
            "lean-4.37.0-linux_aarch64.tar.zst"
        );
        assert_eq!(
            archive("4.37.0", "darwin_aarch64"),
            "lean-4.37.0-darwin_aarch64.tar.zst"
        );
    }

    #[test]
    fn newest_stable_skips_rc_draft_and_unsupported_releases() {
        let list = releases(
            r#"[
              { "tag_name": "v4.38.0-rc1", "published_at": "2026-12-17T01:47:50Z", "prerelease": true, "assets": [
                  { "name": "lean-4.38.0-rc1-linux.tar.zst", "digest": null } ] },
              { "tag_name": "v4.37.9", "published_at": "2026-12-16T00:00:00Z", "draft": true, "assets": [
                  { "name": "lean-4.37.9-linux.tar.zst", "digest": null } ] },
              { "tag_name": "v4.37.0", "published_at": "2026-12-14T21:29:22Z", "assets": [
                  { "name": "lean-4.37.0-linux.tar.zst", "digest": "sha256:00" } ] },
              { "tag_name": "v4.37.1-windows", "published_at": "2026-12-17T00:00:00Z", "assets": [
                  { "name": "lean-4.37.1-windows.tar.zst", "digest": "sha256:00" } ] },
              { "tag_name": "v4.36.0", "published_at": "2026-11-16T15:45:27Z", "assets": [
                  { "name": "lean-4.36.0-linux.tar.zst", "digest": "sha256:00" } ] }
            ]"#,
        );
        assert_eq!(newest_stable(&list).unwrap().tag_name, "v4.37.0");

        // A newer stable release with only Windows assets is skipped: there is
        // no build once the release is installed.
        let windows_only = releases(
            r#"[
              { "tag_name": "v4.38.0", "published_at": "2026-12-16T00:00:00Z", "assets": [
                  { "name": "lean-4.38.0-windows.tar.zst", "digest": null } ] },
              { "tag_name": "v4.37.0", "published_at": "2026-12-14T21:29:22Z", "assets": [
                  { "name": "lean-4.37.0-darwin_aarch64.tar.zst", "digest": "sha256:00" } ] }
            ]"#,
        );
        assert_eq!(newest_stable(&windows_only).unwrap().tag_name, "v4.37.0");

        assert!(newest_stable(&[]).is_err());
        let unsupported = releases(r#"[ { "tag_name": "v4.38.0-rc1", "assets": [] } ]"#);
        assert!(newest_stable(&unsupported).is_err());
    }

    #[test]
    fn pins_only_platforms_with_assets() {
        let list = releases(&format!(
            r#"[{{ "tag_name": "v4.37.0", "published_at": "2026-12-14T21:29:22Z", "assets": [
                  {{ "name": "lean-4.37.0-linux.tar.zst", "digest": "sha256:{HEX}" }},
                  {{ "name": "lean-4.37.0-linux_aarch64.tar.zst", "digest": "sha256:{HEX}" }},
                  {{ "name": "lean-4.37.0-linux.zip", "digest": "sha256:{HEX}" }},
                  {{ "name": "lean-4.37.0-windows.tar.zst", "digest": "sha256:{HEX}" }}
                ] }}]"#
        ));
        let release = &list[0];
        let entry = pin_release(release, "4.37.0", "2026-12-14").unwrap();
        assert_eq!(entry["version"], "4.37.0");
        assert_eq!(entry["date"], "2026-12-14");
        let platforms = entry["platforms"].as_object().unwrap();
        assert_eq!(
            platforms.keys().map(String::as_str).collect::<Vec<_>>(),
            ["x86_64-linux", "aarch64-linux"]
        );
        let x64 = &platforms["x86_64-linux"];
        assert_eq!(
            x64["url"],
            "https://github.com/leanprover/lean4/releases/download/v4.37.0/lean-4.37.0-linux.tar.zst"
        );
        assert_eq!(x64["hash"], sri::from_hex(HEX).unwrap());

        // An archive that exists must carry the digest GitHub recorded.
        let no_digest = releases(
            r#"[{ "tag_name": "v4.37.0", "published_at": "2026-12-14T21:29:22Z", "assets": [
              { "name": "lean-4.37.0-linux.tar.zst", "digest": null }
            ] }]"#,
        );
        let err = pin_release(&no_digest[0], "4.37.0", "2026-12-14")
            .unwrap_err()
            .to_string();
        assert!(err.contains("no sha256 digest"), "{err}");

        let windows_only = releases(
            r#"[{ "tag_name": "v4.38.0", "published_at": "2026-12-16T00:00:00Z", "assets": [
              { "name": "lean-4.38.0-windows.tar.zst", "digest": "sha256:00" }
            ] }]"#,
        );
        assert!(pin_release(&windows_only[0], "4.38.0", "2026-12-16").is_err());
    }

    #[test]
    fn a_publish_time_must_carry_a_date() {
        let release = |published_at: Option<&str>| Release {
            tag_name: "v4.37.0".to_string(),
            published_at: published_at.map(str::to_string),
            prerelease: false,
            draft: false,
            assets: Vec::new(),
        };
        assert_eq!(
            published(&release(Some("2026-12-14T21:29:22Z"))).unwrap(),
            "2026-12-14"
        );
        assert!(published(&release(None)).is_err());
        assert!(published(&release(Some("December 2026"))).is_err());
    }
}
