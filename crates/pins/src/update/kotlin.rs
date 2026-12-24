//! `update kotlin`: pin the universal `kotlin-compiler-<ver>.zip` archive from
//! `JetBrains/kotlin` GitHub releases in `data/kotlin/kotlin.json`.
//!
//! Uses GitHub's recorded `sha256:` asset digest as the trust anchor and keeps
//! a rolling window of recent stable releases via `history`.

use std::path::Path;

use anyhow::{bail, Context, Result};
use serde_json::{Map, Value};

use super::github_window::{self, Release};
use super::{history, Fetch, Plan};
use crate::http::Http;
use crate::source;
use crate::sri;

pub(crate) const REPO: &str = "JetBrains/kotlin";
pub(crate) const TAG_PREFIX: &str = "v";
const DATA_PATH: &str = "data/kotlin/kotlin.json";

fn archive(version: &str) -> String {
    format!("kotlin-compiler-{version}.zip")
}

fn parse_version(tag: &str) -> Option<&str> {
    github_window::semver3_after_prefix(tag, TAG_PREFIX)
}

fn pin_entry(release: &Release) -> Result<Value> {
    let version = parse_version(&release.tag_name)
        .with_context(|| {
            format!(
                "{} is not a stable Kotlin release tag (expected v<X.Y.Z>)",
                release.tag_name
            )
        })?
        .to_string();
    let date = github_window::published("Kotlin", release)?;
    let file = archive(&version);
    let asset = release
        .assets
        .iter()
        .find(|asset| asset.name == file)
        .with_context(|| format!("{} has no {file} asset", release.tag_name))?;
    let hex = asset
        .digest
        .as_deref()
        .and_then(|digest| digest.strip_prefix("sha256:"))
        .with_context(|| format!("{}'s {file} asset has no sha256 digest", release.tag_name))?;
    let hash = sri::from_hex(hex).with_context(|| {
        format!(
            "{}'s {file} asset has a bad sha256 digest",
            release.tag_name
        )
    })?;
    let url = source::release_url(REPO, &release.tag_name, &file);

    println!("kotlin: {version} ({date})");
    let mut entry = Map::new();
    entry.insert("version".to_string(), Value::String(version));
    entry.insert("date".to_string(), Value::String(date));
    entry.insert("url".to_string(), Value::String(url));
    entry.insert("hash".to_string(), Value::String(hash));
    Ok(Value::Object(entry))
}

pub(crate) fn plan(http: &Http, version: Option<String>, root: &Path) -> Result<Plan> {
    let release: Release = match version {
        Some(version) => {
            let tag = source::tag_for(TAG_PREFIX, &version);
            let release: Release =
                serde_json::from_value(source::release_by_tag(http, REPO, &tag)?)
                    .with_context(|| format!("failed to parse Kotlin release {tag}"))?;
            if release.draft || release.prerelease {
                bail!("coffee: {tag} is a draft or prerelease; only stable Kotlin releases are pinned");
            }
            release
        }
        None => {
            let url = format!("https://api.github.com/repos/{REPO}/releases?per_page=100");
            let releases: Vec<Release> = serde_json::from_slice(&http.get(&url)?)
                .context("failed to parse JetBrains/kotlin release list")?;
            releases
                .into_iter()
                .filter(|r| !r.draft && !r.prerelease)
                .filter(|r| {
                    parse_version(&r.tag_name)
                        .is_some_and(|v| r.assets.iter().any(|a| a.name == archive(v)))
                })
                .max_by(|a, b| {
                    let da = a.published_at.clone().unwrap_or_default();
                    let db = b.published_at.clone().unwrap_or_default();
                    da.cmp(&db).then_with(|| a.tag_name.cmp(&b.tag_name))
                })
                .context("GitHub has no stable Kotlin release with kotlin-compiler-<ver>.zip")?
        }
    };

    let entry = pin_entry(&release)?;
    let releases = history::existing(root, DATA_PATH)?;
    Ok(vec![(
        root.join(DATA_PATH),
        history::merge(releases, entry, history::RETAIN)?,
    )])
}

pub(crate) fn verify<F: Fetch>(http: &F, root: &Path) -> Result<()> {
    let pins = source::read_json(root, DATA_PATH)?;
    let mut failures = Vec::new();
    let releases = source::release_window(&pins, DATA_PATH, "kotlin", &mut failures)?;

    for (version, pin) in releases {
        if pin.get("version").and_then(Value::as_str) != Some(version.as_str()) {
            failures.push(format!("kotlin {version}: entry names another version"));
            continue;
        }
        let tag = format!("{TAG_PREFIX}{version}");
        let upstream: Release = match source::release_by_tag(http, REPO, &tag)
            .and_then(|value| serde_json::from_value(value).context("bad Kotlin release JSON"))
        {
            Ok(release) => release,
            Err(err) => {
                failures.push(format!("kotlin {version}: {err:#}"));
                continue;
            }
        };
        let file = archive(version);
        let Some(asset) = upstream.assets.iter().find(|a| a.name == file) else {
            failures.push(format!("kotlin {version}: upstream has no {file}"));
            continue;
        };
        let Some(hex) = asset
            .digest
            .as_deref()
            .and_then(|d| d.strip_prefix("sha256:"))
        else {
            failures.push(format!("kotlin {version}: no sha256 digest for {file}"));
            continue;
        };
        let expected_hash = match sri::from_hex(hex) {
            Ok(hash) => hash,
            Err(err) => {
                failures.push(format!("kotlin {version}: bad digest: {err:#}"));
                continue;
            }
        };
        let pinned_hash = pin.get("hash").and_then(Value::as_str).unwrap_or("");
        if pinned_hash != expected_hash {
            failures.push(format!(
                "kotlin {version}: pinned {pinned_hash}, GitHub recorded {expected_hash}"
            ));
        }
        let expected_url = source::release_url(REPO, &tag, &file);
        let pinned_url = pin.get("url").and_then(Value::as_str).unwrap_or("");
        if pinned_url != expected_url {
            failures.push(format!(
                "kotlin {version}: pinned {pinned_url}, expected {expected_url}"
            ));
        }
    }

    if failures.is_empty() {
        Ok(())
    } else {
        bail!("{}", failures.join("; "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_only_stable_kotlin_tags() {
        assert_eq!(parse_version("v2.5.0"), Some("2.5.0"));
        assert_eq!(parse_version("v2.5.0-RC"), None);
        assert_eq!(parse_version("v2.5.0-Beta1"), None);
        assert_eq!(parse_version("2.5.0"), None);
    }
}
