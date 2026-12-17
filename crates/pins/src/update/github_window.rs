//! Shared plan and provenance verification for windowed GitHub release pins.
//!
//! Two upstream patterns live here so adding another GitHub-hosted toolchain
//! is a small declarative spec instead of copying 200-480 lines of release
//! lookup, date ordering, and `update --check` loops:
//!
//! - [`AssetDigestSpec`] (LLVM, Lean): releases ship `.tar.*` archives whose
//!   GitHub API `asset.digest` is the trust anchor; releases may omit some
//!   platforms, and `newest_stable` picks the latest non-draft, non-prerelease
//!   tag with at least one supported archive.
//! - [`ChecksumSpec`] (Laravel CLI, blaze): releases publish a single checksum
//!   asset checked against GitHub's recorded sha256 before reading per-platform
//!   hashes from it.

use std::path::Path;

use anyhow::{bail, Context, Result};
use indexmap::IndexMap;
use serde::Deserialize;
use serde_json::{Map, Value};

use super::{history, parse_sha256sums_checked, Fetch, Plan};
use crate::http::Http;
use crate::source::{self, Source};
use crate::sri;

/// One GitHub release as the release list / tag API reports it.
#[derive(Debug, Clone, Deserialize)]
pub(crate) struct Release {
    pub(crate) tag_name: String,
    #[serde(default)]
    pub(crate) published_at: Option<String>,
    #[serde(default)]
    pub(crate) prerelease: bool,
    #[serde(default)]
    pub(crate) draft: bool,
    #[serde(default)]
    pub(crate) assets: Vec<Asset>,
}

/// One asset of a GitHub release; `digest` is `None` on assets GitHub did not digest.
#[derive(Debug, Clone, Deserialize)]
pub(crate) struct Asset {
    pub(crate) name: String,
    pub(crate) digest: Option<String>,
}

/// Configuration for a windowed pin anchored directly to GitHub release asset digests.
pub(crate) struct AssetDigestSpec {
    /// Human-facing name used in errors (for example `"LLVM"` or `"Lean"`).
    pub(crate) name: &'static str,
    /// Lowercase prefix used in logs and check failures (for example `"llvm"` or `"lean"`).
    pub(crate) scope: &'static str,
    /// GitHub `<owner>/<repo>`.
    pub(crate) repo: &'static str,
    /// Tag prefix stripped from `tag_name` to form the pinned version.
    pub(crate) tag_prefix: &'static str,
    /// Relative path under the repo root where the window JSON lives.
    pub(crate) path: &'static str,
    /// `(nix_system, upstream_platform_token)` pairs in `lib/common/systems.nix` order.
    pub(crate) platforms: &'static [(&'static str, &'static str)],
    /// Archive asset filename for `(version, platform_token)`.
    pub(crate) archive: fn(&str, &str) -> String,
    /// Extract the bare version from a stable `tag_name`, rejecting RCs/drafts/other tags.
    pub(crate) parse_version: fn(&str) -> Option<&str>,
}

/// Configuration for a windowed pin whose archives are verified via a checksum asset.
pub(crate) struct ChecksumSpec {
    /// Lowercase name used in logs and check failures (for example `"laravel"` or `"blaze"`).
    pub(crate) name: &'static str,
    /// GitHub `<owner>/<repo>`.
    pub(crate) repo: &'static str,
    /// Relative path under the repo root where the window JSON lives.
    pub(crate) path: &'static str,
    /// Name of the checksum file asset in each release (for example `"SHA256SUMS"`).
    pub(crate) sums_asset: &'static str,
    /// `(nix_system, upstream_triple)` pairs in `lib/common/systems.nix` order.
    pub(crate) platforms: &'static [(&'static str, &'static str)],
    /// Archive asset filename for `(version, upstream_triple)`.
    pub(crate) archive: fn(&str, &str) -> String,
}

/// Extract a strict `X.Y.Z` version after `prefix`, rejecting `-rc*`, `-init`, etc.
pub(crate) fn semver3_after_prefix<'a>(tag: &'a str, prefix: &str) -> Option<&'a str> {
    let version = tag.strip_prefix(prefix)?;
    let mut count = 0;
    for part in version.split('.') {
        if part.is_empty() || !part.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        count += 1;
    }
    (count == 3).then_some(version)
}

/// Fetch and validate an [`AssetDigestSpec`] window, returning the staged write plan.
pub(crate) fn plan_asset_digests(
    spec: &AssetDigestSpec,
    http: &Http,
    version: Option<String>,
    root: &Path,
) -> Result<Plan> {
    let release = match version {
        Some(version) => {
            let tag = source::tag_for(spec.tag_prefix, &version);
            let release: Release =
                serde_json::from_value(source::release_by_tag(http, spec.repo, &tag)?)
                    .with_context(|| format!("failed to parse {} release {tag}", spec.name))?;
            if release.draft || release.prerelease {
                bail!(
                    "crucible: {tag} is a draft or prerelease; only stable {} releases are pinned",
                    spec.name
                );
            }
            if release.tag_name != tag {
                bail!(
                    "crucible: GitHub returned {} for {} tag {tag}",
                    release.tag_name,
                    spec.name
                );
            }
            release
        }
        None => {
            let url = format!(
                "https://api.github.com/repos/{}/releases?per_page=100",
                spec.repo
            );
            let releases: Vec<Release> = serde_json::from_slice(&http.get(&url)?)
                .with_context(|| format!("failed to parse the {} release list", spec.name))?;
            newest_stable(spec, &releases)?.clone()
        }
    };
    let version = (spec.parse_version)(&release.tag_name)
        .with_context(|| {
            format!(
                "{} is not a stable {} release tag (expected {}<X.Y.Z>)",
                release.tag_name, spec.name, spec.tag_prefix
            )
        })?
        .to_string();
    let date = published(spec.name, &release)?;
    println!("{}: {version} ({date})", spec.scope);

    let entry = pin_asset_digest_release(spec, &release, &version, &date)?;
    let releases = history::existing(root, spec.path)?;
    Ok(vec![(
        root.join(spec.path),
        history::merge(releases, entry, history::RETAIN)?,
    )])
}

/// Re-verify every release in an [`AssetDigestSpec`] window against GitHub asset digests.
pub(crate) fn verify_asset_digests<F: Fetch>(
    spec: &AssetDigestSpec,
    http: &F,
    root: &Path,
) -> Result<()> {
    let pins = source::read_json(root, spec.path)?;
    let mut failures = Vec::new();
    let releases = source::release_window(&pins, spec.path, spec.scope, &mut failures)?;

    for (version, pin) in releases {
        if pin.get("version").and_then(Value::as_str) != Some(version.as_str()) {
            failures.push(format!(
                "{} {version}: entry names another version",
                spec.scope
            ));
            continue;
        }
        let tag = format!("{}{version}", spec.tag_prefix);
        let upstream: Release =
            match source::release_by_tag(http, spec.repo, &tag).and_then(|value| {
                serde_json::from_value(value)
                    .with_context(|| format!("bad {} release JSON", spec.name))
            }) {
                Ok(release) => release,
                Err(err) => {
                    failures.push(format!("{} {version}: {err:#}", spec.scope));
                    continue;
                }
            };
        let Some(platforms) = pin.get("platforms").and_then(Value::as_object) else {
            failures.push(format!("{} {version}: no platforms", spec.scope));
            continue;
        };
        for (system, pinned) in platforms {
            let Some((_, platform)) = spec.platforms.iter().find(|(known, _)| known == system)
            else {
                failures.push(format!("{} {version}: unknown system {system}", spec.scope));
                continue;
            };
            let file = (spec.archive)(version, platform);
            let Some(asset) = upstream.assets.iter().find(|asset| asset.name == file) else {
                failures.push(format!(
                    "{} {version} {system}: upstream has no {file}",
                    spec.scope
                ));
                continue;
            };
            let Some(hex) = asset
                .digest
                .as_deref()
                .and_then(|digest| digest.strip_prefix("sha256:"))
            else {
                failures.push(format!(
                    "{} {version} {system}: no sha256 digest for {file}",
                    spec.scope
                ));
                continue;
            };
            let expected = match sri::from_hex(hex) {
                Ok(expected) => expected,
                Err(err) => {
                    failures.push(format!(
                        "{} {version} {system}: bad digest: {err:#}",
                        spec.scope
                    ));
                    continue;
                }
            };
            let pinned_hash = match source::platform_hash(pin, system) {
                Ok(hash) => hash,
                Err(err) => {
                    failures.push(format!("{} {version} {system}: {err:#}", spec.scope));
                    continue;
                }
            };
            if pinned_hash != expected {
                failures.push(format!(
                    "{} {version} {system}: pinned {pinned_hash}, GitHub recorded {expected}",
                    spec.scope
                ));
            }
            let expected_url = source::release_url(spec.repo, &tag, &file);
            let pinned_url = pinned.get("url").and_then(Value::as_str).unwrap_or("");
            if pinned_url != expected_url {
                failures.push(format!(
                    "{} {version} {system}: pinned {pinned_url}, expected {expected_url}",
                    spec.scope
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

/// The newest stable release with an archive for at least one supported system.
pub(crate) fn newest_stable<'a>(
    spec: &AssetDigestSpec,
    releases: &'a [Release],
) -> Result<&'a Release> {
    releases
        .iter()
        .filter(|release| !release.draft && !release.prerelease)
        .filter(|release| {
            (spec.parse_version)(&release.tag_name).is_some_and(|version| {
                spec.platforms.iter().any(|&(_, platform)| {
                    release
                        .assets
                        .iter()
                        .any(|asset| asset.name == (spec.archive)(version, platform))
                })
            })
        })
        .max_by(|a, b| {
            let date = |release: &Release| release.published_at.clone().unwrap_or_default();
            let version = |release: &Release| {
                (spec.parse_version)(&release.tag_name)
                    .map(version_key)
                    .unwrap_or_default()
            };
            date(a)
                .cmp(&date(b))
                .then_with(|| version(a).cmp(&version(b)))
        })
        .with_context(|| {
            format!(
                "GitHub has no stable {} release with a build for a supported system",
                spec.name
            )
        })
}

/// Build `{ version, date, platforms.<system> = { url, hash } }` for one release,
/// keeping only the supported platforms present in `release.assets`.
pub(crate) fn pin_asset_digest_release(
    spec: &AssetDigestSpec,
    release: &Release,
    version: &str,
    date: &str,
) -> Result<Value> {
    let tag = format!("{}{version}", spec.tag_prefix);
    let mut platforms = IndexMap::new();
    for &(system, platform) in spec.platforms {
        let file = (spec.archive)(version, platform);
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
                url: source::release_url(spec.repo, &tag, &file),
                hash,
            },
        );
    }
    if platforms.is_empty() {
        let supported = spec
            .platforms
            .iter()
            .map(|&(system, _)| system)
            .collect::<Vec<_>>()
            .join(", ");
        bail!(
            "crucible: {} {version} has no build for any supported system ({supported}); nothing to pin",
            spec.name
        );
    }

    let mut entry = Map::new();
    entry.insert("version".to_string(), Value::String(version.to_string()));
    entry.insert("date".to_string(), Value::String(date.to_string()));
    entry.insert("platforms".to_string(), serde_json::to_value(platforms)?);
    Ok(Value::Object(entry))
}

pub(crate) fn published(name: &str, release: &Release) -> Result<String> {
    let time = release.published_at.as_deref().with_context(|| {
        format!(
            "the {name} release {} has no published_at",
            release.tag_name
        )
    })?;
    source::parse_iso_date(time, &release.tag_name)
}

fn version_key(version: &str) -> [u64; 3] {
    let mut parts = version.split('.').map(|part| part.parse().unwrap_or(0));
    [
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
    ]
}

/// Fetch and validate a [`ChecksumSpec`] window, returning the staged write plan.
pub(crate) fn plan_checksums(
    spec: &ChecksumSpec,
    http: &Http,
    version: Option<String>,
    root: &Path,
) -> Result<Plan> {
    let release = source::resolve_github_release(http, spec.repo, "v", version.as_deref())?;
    let version = source::tag(&release)?;
    let date = source::published_date(&release, spec.name)?;
    let tag = format!("v{version}");
    println!("{}: {version} ({date})", spec.name);

    let text = source::checked_asset(http, spec.repo, &release, spec.sums_asset)?;
    let sums = parse_sha256sums_checked(&text)?;
    let source_label = format!("{} of {tag}", spec.sums_asset);

    let mut platforms = IndexMap::new();
    for &(system, triple) in spec.platforms {
        let file = (spec.archive)(&version, triple);
        let hash = source::hash_of(&sums, &file, &source_label)?;
        platforms.insert(
            system.to_string(),
            Source {
                url: source::release_url(spec.repo, &tag, &file),
                hash,
            },
        );
    }

    let mut entry = Map::new();
    entry.insert("version".to_string(), Value::String(version));
    entry.insert("date".to_string(), Value::String(date));
    entry.insert("platforms".to_string(), serde_json::to_value(platforms)?);

    let releases = history::existing(root, spec.path)?;
    Ok(vec![(
        root.join(spec.path),
        history::merge(releases, Value::Object(entry), history::RETAIN)?,
    )])
}

/// Re-verify every release in a [`ChecksumSpec`] window against its verified checksum asset.
pub(crate) fn verify_checksums<F: Fetch>(spec: &ChecksumSpec, http: &F, root: &Path) -> Result<()> {
    let pins = source::read_json(root, spec.path)?;
    let mut failures = Vec::new();
    let releases = source::release_window(&pins, spec.path, spec.name, &mut failures)?;

    for (version, release) in releases {
        if release.get("version").and_then(Value::as_str) != Some(version.as_str()) {
            failures.push(format!(
                "{} {version}: entry names another version",
                spec.name
            ));
            continue;
        }
        let tag = format!("v{version}");
        let upstream = match source::release_by_tag(http, spec.repo, &tag) {
            Ok(upstream) => upstream,
            Err(err) => {
                failures.push(format!("{} {version}: {err:#}", spec.name));
                continue;
            }
        };
        let text = match source::checked_asset(http, spec.repo, &upstream, spec.sums_asset) {
            Ok(text) => text,
            Err(err) => {
                failures.push(format!("{} {version}: {err:#}", spec.name));
                continue;
            }
        };
        let sums = match parse_sha256sums_checked(&text) {
            Ok(sums) => sums,
            Err(err) => {
                failures.push(format!("{} {version}: {err:#}", spec.name));
                continue;
            }
        };
        let source_label = format!("{} of {tag}", spec.sums_asset);
        for &(system, triple) in spec.platforms {
            let file = (spec.archive)(version, triple);
            let expected = match source::hash_of(&sums, &file, &source_label) {
                Ok(expected) => expected,
                Err(err) => {
                    failures.push(format!("{} {version} {system}: {err:#}", spec.name));
                    continue;
                }
            };
            match source::platform_hash(release, system) {
                Ok(pinned) if pinned == expected => {}
                Ok(pinned) => failures.push(format!(
                    "{} {version} {system}: pinned {pinned}, upstream serves {expected}",
                    spec.name
                )),
                Err(err) => failures.push(format!("{} {version} {system}: {err:#}", spec.name)),
            }
            let pinned_url = source::pinned_url(release, system);
            let expected_url = source::release_url(spec.repo, &tag, &file);
            if pinned_url != expected_url {
                failures.push(format!(
                    "{} {version} {system}: pinned {pinned_url}, expected {expected_url}",
                    spec.name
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
