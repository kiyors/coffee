//! `update deno`: pin the newest stable release of each pinned major, from
//! denoland/deno's GitHub releases.
//!
//! Deno is not an npm package manager, so its pins are separate from the
//! package-manager ones. Each release ships one zip per platform holding the
//! deno executable, and the GitHub API lists the assets with their sha256
//! digests, so only metadata is downloaded here: the Nix side fetches and
//! unpacks the zips with those hashes.
//!
//! GitHub's recorded digest is the trust anchor: GitHub computes it when the
//! asset is uploaded, and an asset without one is fatal rather than falling
//! back to an unverified source. Deno does not publish an attestation or a
//! detached signature we could check locally, so there is deliberately no
//! attestation call here; this is the same trust tier as bun's checked
//! `SHASUMS256.txt`, not a GPG-equivalent independent anchor.

use std::path::Path;

use anyhow::{bail, Context, Result};
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{json, Fetch, Plan};
use crate::http::Http;
use crate::source::{self, Source};
use crate::sri;

/// denoland/deno's release list: newest first, with each release's assets.
const RELEASES: &str = "https://api.github.com/repos/denoland/deno/releases?per_page=100";

/// Nix system -> the deno release zip, in `lib/common/systems.nix` order.
pub(crate) const DENO_ASSETS: [(&str, &str); 3] = [
    ("x86_64-linux", "deno-x86_64-unknown-linux-gnu.zip"),
    ("aarch64-linux", "deno-aarch64-unknown-linux-gnu.zip"),
    ("aarch64-darwin", "deno-aarch64-apple-darwin.zip"),
];

// The literal stays for the text-based sync check; `platforms` is the
// canonical system list that the compiler checks it against.
const _: () = assert!(crate::platforms::matches(DENO_ASSETS));

const PATH: &str = "data/deno/deno.json";

/// How many majors stay pinned. The newest major is refreshed on every run;
/// when a new major appears the previous one keeps the release it had, so a
/// project on the older line survives the scheduled update. It drops out when
/// the next major ships. Deno 1 predates this: it was never re-added, because
/// it had been end-of-life for over a year when 2.0 landed.
const RETAIN: usize = 2;

/// One denoland/deno release, as the release list API reports it.
#[derive(Debug, Deserialize)]
struct Release {
    tag_name: String,
    prerelease: bool,
    draft: bool,
    assets: Vec<Asset>,
}

/// One asset of a denoland/deno release; `digest` is null on the releases
/// that predate GitHub computing one.
#[derive(Debug, Deserialize)]
struct Asset {
    name: String,
    digest: Option<String>,
}

/// The pinned format of `data/deno/deno.json`: major -> the newest stable
/// release, with its per-system sources.
#[derive(Debug, Deserialize, Serialize)]
struct Pins(IndexMap<String, Pin>);

#[derive(Debug, Deserialize, Serialize)]
struct Pin {
    version: String,
    platforms: IndexMap<String, Source>,
}

/// Fetch and validate `data/deno/deno.json`, without writing it.
pub(crate) fn plan(http: &Http, root: &Path) -> Result<Plan> {
    let releases: Vec<Release> = serde_json::from_slice(&http.get(RELEASES)?)
        .context("failed to parse the deno release list")?;

    // Keep the majors already pinned: only the newest is refreshed, and an
    // older one is carried over unchanged, so it does not need its release to
    // still be in the release list above.
    let path = root.join(PATH);
    let mut pins: IndexMap<String, Pin> = if path.exists() {
        serde_json::from_value(source::read_json(root, PATH)?)
            .with_context(|| format!("failed to parse {PATH}"))?
    } else {
        IndexMap::new()
    };
    for major in pins.keys() {
        major.parse::<u64>().with_context(|| {
            format!("{PATH} has a non-numeric major {major:?}; run `crucible update deno`")
        })?;
    }

    let newest = newest_major(&releases)?;
    let release = newest_stable(&releases, &newest)?;
    let version = release.tag_name.trim_start_matches('v').to_string();
    let mut platforms = IndexMap::new();
    for (system, asset) in DENO_ASSETS {
        // GitHub's recorded digest is the anchor; never fall back to a hash
        // from anywhere else when it is missing.
        let digest = release
            .assets
            .iter()
            .find(|a| a.name == asset)
            .and_then(|a| a.digest.as_deref())
            .and_then(|digest| digest.strip_prefix("sha256:"))
            .with_context(|| {
                format!(
                    "{} has no {asset} asset with a sha256 digest",
                    release.tag_name
                )
            })?;
        platforms.insert(
            system.to_string(),
            Source {
                url: format!(
                    "https://github.com/denoland/deno/releases/download/{}/{asset}",
                    release.tag_name
                ),
                hash: sri::from_hex(digest)?,
            },
        );
    }
    println!("deno {newest}: {version}");
    pins.insert(newest.clone(), Pin { version, platforms });

    // Oldest first, so the majors past the retention are at the front.
    let mut majors: Vec<(u64, String)> = pins
        .keys()
        .filter_map(|major| {
            major
                .parse::<u64>()
                .ok()
                .map(|number| (number, major.clone()))
        })
        .collect();
    majors.sort_by_key(|(number, _)| *number);
    for (_, major) in majors.iter().rev().skip(RETAIN) {
        pins.shift_remove(major);
        println!("deno {major}: dropped (kept the newest {RETAIN} majors)");
    }
    Ok(vec![(path, json(&Pins(pins))?)])
}

/// The hex sha256 GitHub recorded for one asset of a release.
fn digest<'a>(release: &'a Release, name: &str) -> Option<&'a str> {
    release
        .assets
        .iter()
        .find(|asset| asset.name == name)
        .and_then(|asset| asset.digest.as_deref())
        .and_then(|digest| digest.strip_prefix("sha256:"))
}

/// Re-verify the pinned releases against the digests GitHub recorded for
/// their assets. The pinned version names the release, so a newer one upstream
/// is irrelevant. Deno publishes no attestation or detached signature, so this
/// is an asset-digest check, not an independent origin authentication.
pub(crate) fn verify<F: Fetch>(http: &F, root: &Path) -> Result<()> {
    let pins = source::read_json(root, "data/deno/deno.json")?;
    let mut failures = Vec::new();
    for (major, pin) in pins
        .as_object()
        .context("data/deno/deno.json is not an object")?
    {
        let Some(version) = pin.get("version").and_then(Value::as_str) else {
            failures.push(format!("deno {major} has no version"));
            continue;
        };
        let tag = format!("v{version}");
        let release: Release = match source::release_by_tag(http, "denoland/deno", &tag)
            .and_then(|value| serde_json::from_value(value).context("bad deno release JSON"))
        {
            Ok(release) => release,
            Err(err) => {
                failures.push(format!("deno {version}: {err:#}"));
                continue;
            }
        };
        for (system, asset) in DENO_ASSETS {
            let Some(hex) = digest(&release, asset) else {
                failures.push(format!("deno {version}: no digest for {asset}"));
                continue;
            };
            let expected = match sri::from_hex(hex) {
                Ok(expected) => expected,
                Err(err) => {
                    failures.push(format!("deno {version} {asset}: bad digest: {err:#}"));
                    continue;
                }
            };
            let pinned = match source::platform_hash(pin, system) {
                Ok(pinned) => pinned,
                Err(err) => {
                    failures.push(format!("deno {version} {system}: {err:#}"));
                    continue;
                }
            };
            if pinned != expected {
                failures.push(format!(
                    "deno {version} {system}: pinned {pinned}, GitHub recorded {expected}"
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

/// The highest major with a stable release, so a backported patch cannot make
/// an older line look current. Drafts and prereleases do not count.
fn newest_major(releases: &[Release]) -> Result<String> {
    releases
        .iter()
        .filter(|release| !release.draft && !release.prerelease)
        .filter_map(|release| major(&release.tag_name))
        .max_by_key(|major| major.parse::<u64>().unwrap_or(0))
        .map(str::to_owned)
        .with_context(|| "GitHub has no stable deno release")
}

/// The major of a `v<major>.<minor>.<patch>` tag, or `None` for a tag that is
/// not one (there is nothing to pin in that case).
fn major(tag: &str) -> Option<&str> {
    let (major, _) = tag.trim_start_matches('v').split_once('.')?;
    (!major.is_empty() && major.bytes().all(|byte| byte.is_ascii_digit())).then_some(major)
}

/// The newest stable denoland/deno release of `major`: the first of that
/// major, newest first, that is neither a draft nor a prerelease.
fn newest_stable<'a>(releases: &'a [Release], major: &str) -> Result<&'a Release> {
    let prefix = format!("v{major}.");
    releases
        .iter()
        .find(|release| {
            !release.draft && !release.prerelease && release.tag_name.starts_with(&prefix)
        })
        .with_context(|| format!("GitHub has no stable deno {major} release"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_newest_stable_release_of_a_major() {
        let releases: Vec<Release> = serde_json::from_str(
            r#"[
              { "tag_name": "v2.9.8", "prerelease": false, "draft": false, "assets": [] },
              { "tag_name": "v2.9.7-rc.1", "prerelease": true, "draft": false, "assets": [] },
              { "tag_name": "v2.9.6", "prerelease": false, "draft": false, "assets": [] },
              { "tag_name": "v2.9.7", "prerelease": false, "draft": true, "assets": [] },
              { "tag_name": "v1.46.3", "prerelease": false, "draft": false, "assets": [] }
            ]"#,
        )
        .unwrap();
        let release = newest_stable(&releases, "2").unwrap();
        assert_eq!(release.tag_name, "v2.9.8");
        assert!(newest_stable(&releases, "3").is_err());
        assert_eq!(newest_major(&releases).unwrap(), "2");

        let next: Vec<Release> = serde_json::from_str(
            r#"[
              { "tag_name": "v3.0.0", "prerelease": false, "draft": false, "assets": [] },
              { "tag_name": "v2.9.9", "prerelease": false, "draft": false, "assets": [] }
            ]"#,
        )
        .unwrap();
        // A backported 2.x patch must not make the older line look current.
        assert_eq!(newest_major(&next).unwrap(), "3");
        assert!(newest_major(&[]).is_err());
    }

    #[test]
    fn a_major_comes_from_a_version_tag() {
        assert_eq!(major("v2.9.8"), Some("2"));
        assert_eq!(major("nightly"), None);
        assert_eq!(major("v2"), None);
    }
}
