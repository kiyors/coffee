//! `update forge`: pin a Forge release, from its published manifest.
//!
//! Forge (0xtlt/forge) publishes one `.tar.gz` per system plus two small
//! assets: `manifest.json`, which names the rustc releases its codegen backend
//! loads into, and `SHA256SUMS.txt`, which lists every archive. Both are
//! checked against the sha256 GitHub recorded for the asset; neither upstream
//! nor GitHub signs them beyond TLS.
//!
//! A backend is built for one exact rustc release, so the pin records the
//! whole `rustc_toolchains` list, not just the version. It is part of
//! `Scope::All`: the pin has to move with the stable rustc pin, or
//! `packages.forge` (which wraps the pinned stable toolchain) would be left
//! without a backend for it.

use std::path::Path;

use anyhow::{bail, Context, Result};
use indexmap::IndexMap;
use serde::Deserialize;
use serde_json::Value;

use super::{history, parse_sha256sums_checked, Fetch, Plan};
use crate::http::Http;
use crate::source::{self, Source};

/// Forge's GitHub repository.
pub(crate) const REPO: &str = "0xtlt/forge";
const PATH: &str = "data/rust/forge.json";

/// The release's checksum file, as published beside the archives.
const SUMS: &str = "SHA256SUMS.txt";

/// Nix system -> the release triple in the archive name, in
/// lib/common/systems.nix order. Forge also publishes a Windows MSVC build,
/// which crucible does not support.
pub(crate) const PLATFORMS: [(&str, &str); 3] = [
    ("x86_64-linux", "x86_64-unknown-linux-gnu"),
    ("aarch64-linux", "aarch64-unknown-linux-gnu"),
    ("aarch64-darwin", "aarch64-apple-darwin"),
];

/// The part of the release's `manifest.json` the pin reads. Upstream also
/// records build metadata, signing details and per-asset digests, none of
/// which belongs in the pin.
#[derive(Debug, Deserialize)]
struct Manifest {
    version: String,
    rustc_toolchain: String,
    rustc_toolchains: Vec<String>,
}

/// Fetch and validate `data/rust/forge.json`, without writing it. `version`
/// pins a specific release; `None` pins the one GitHub tags latest. Either way
/// the release joins the window, so an older pin keeps working after the
/// scheduled update moves on.
pub(crate) fn plan(http: &Http, version: Option<String>, root: &Path) -> Result<Plan> {
    let release = match version {
        Some(version) => {
            let tag = format!("v{}", version.strip_prefix('v').unwrap_or(&version));
            source::release_by_tag(http, REPO, &tag)?
        }
        None => source::latest_release(http, REPO)?,
    };
    let version = source::tag(&release)?;
    let date = published(&release)?;
    let tag = format!("v{version}");
    println!("forge: {version} ({date})");

    let manifest = manifest(http, &release, &version)?;
    let sums = sums(http, &release)?;

    let mut platforms = IndexMap::new();
    for (system, triple) in PLATFORMS {
        let file = archive(&version, triple);
        let hash = source::hash_of(&sums, &file, SUMS)?;
        platforms.insert(
            system.to_string(),
            Source {
                url: source::release_url(REPO, &tag, &file),
                hash,
            },
        );
    }

    let mut entry = serde_json::Map::new();
    entry.insert("version".to_string(), Value::String(version));
    entry.insert("date".to_string(), Value::String(date));
    entry.insert(
        "rustc_toolchain".to_string(),
        Value::String(manifest.rustc_toolchain),
    );
    entry.insert(
        "rustc_toolchains".to_string(),
        serde_json::to_value(manifest.rustc_toolchains)?,
    );
    entry.insert("platforms".to_string(), serde_json::to_value(platforms)?);

    let releases = history::existing(root, PATH)?;
    Ok(vec![(
        root.join(PATH),
        history::merge(releases, Value::Object(entry), history::RETAIN)?,
    )])
}

/// Re-verify every pinned release's manifest and checksums still name what the
/// pin says; a newer release does not invalidate an older one.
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
            "forge: latest names {latest}, which the releases window does not have"
        ));
    }

    for (version, pins) in releases {
        if pins.get("version").and_then(Value::as_str) != Some(version.as_str()) {
            failures.push(format!("forge {version}: entry names another version"));
            continue;
        }
        let tag = format!("v{version}");

        let release = match source::release_by_tag(http, REPO, &tag) {
            Ok(release) => release,
            Err(err) => {
                failures.push(format!("forge {version}: {err:#}"));
                continue;
            }
        };
        let manifest = match manifest(http, &release, version) {
            Ok(manifest) => manifest,
            Err(err) => {
                failures.push(format!("forge {version}: {err:#}"));
                continue;
            }
        };
        let sums = match sums(http, &release) {
            Ok(sums) => sums,
            Err(err) => {
                failures.push(format!("forge {version}: {err:#}"));
                continue;
            }
        };

        let pinned_toolchain = pins
            .get("rustc_toolchain")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if pinned_toolchain != manifest.rustc_toolchain {
            failures.push(format!(
                "forge {version}: pinned rustc_toolchain {pinned_toolchain}, manifest names {}",
                manifest.rustc_toolchain
            ));
        }
        let mut pinned: Vec<&str> = pins
            .get("rustc_toolchains")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        let mut upstream: Vec<&str> = manifest
            .rustc_toolchains
            .iter()
            .map(String::as_str)
            .collect();
        pinned.sort_unstable();
        upstream.sort_unstable();
        if pinned != upstream {
            failures.push(format!(
                "forge {version}: pinned rustc_toolchains {pinned:?}, manifest names {upstream:?}"
            ));
        }

        for (system, triple) in PLATFORMS {
            let file = archive(version, triple);
            let expected = match source::hash_of(&sums, &file, SUMS) {
                Ok(expected) => expected,
                Err(err) => {
                    failures.push(format!("forge {version} {system}: {err:#}"));
                    continue;
                }
            };
            match source::platform_hash(pins, system) {
                Ok(pinned) if pinned == expected => {}
                Ok(pinned) => failures.push(format!(
                    "forge {version} {system}: pinned {pinned}, upstream serves {expected}"
                )),
                Err(err) => failures.push(format!("forge {version} {system}: {err:#}")),
            }
            let pinned_url = pins
                .get("platforms")
                .and_then(|platforms| platforms.get(system))
                .and_then(|source| source.get("url"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let expected_url = source::release_url(REPO, &tag, &file);
            if pinned_url != expected_url {
                failures.push(format!(
                    "forge {version} {system}: pinned {pinned_url}, expected {expected_url}"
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

fn manifest<F: Fetch>(http: &F, release: &Value, version: &str) -> Result<Manifest> {
    let text = source::checked_asset(http, REPO, release, "manifest.json")?;
    let manifest: Manifest = serde_json::from_str(&text)
        .with_context(|| format!("failed to parse forge {version}'s manifest.json"))?;
    check_manifest(manifest, version)
}

fn sums<F: Fetch>(http: &F, release: &Value) -> Result<Vec<(String, String)>> {
    parse_sha256sums_checked(&source::checked_asset(http, REPO, release, SUMS)?)
}

/// A release's manifest must describe the release it was fetched for, and its
/// root `rustc_toolchain` must be one of the releases it lists: the archive
/// layout `lib/rust/forge.nix` assumes depends on both.
fn check_manifest(mut manifest: Manifest, version: &str) -> Result<Manifest> {
    let tag = format!("v{version}");
    if manifest.version != tag {
        bail!(
            "forge {version}: manifest.json names {}, not {tag}; upstream's release layout changed",
            manifest.version
        );
    }
    if !manifest
        .rustc_toolchains
        .contains(&manifest.rustc_toolchain)
    {
        bail!(
            "forge {version}: manifest.json's rustc_toolchains do not include its root \
             rustc_toolchain ({}); upstream's archive layout changed",
            manifest.rustc_toolchain
        );
    }
    // A sorted list keeps `update --check` from failing on a harmless
    // reordering, and reads better in the pin.
    manifest.rustc_toolchains.sort_unstable();
    manifest.rustc_toolchains.dedup();
    Ok(manifest)
}

/// The publish date the window is ordered by, as `YYYY-MM-DD`.
fn published(release: &Value) -> Result<String> {
    let time = release
        .get("published_at")
        .and_then(Value::as_str)
        .context("the forge release has no published_at")?;
    time.split('T')
        .next()
        .filter(|date| date.len() == 10)
        .map(str::to_owned)
        .with_context(|| {
            format!("the forge release's published_at is {time}, not an ISO 8601 date")
        })
}

/// `forge-v<version>-<triple>.tar.gz`, the `.tar.gz` asset name.
fn archive(version: &str, triple: &str) -> String {
    format!("forge-v{version}-{triple}.tar.gz")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn archive_names_match_upstream() {
        assert_eq!(
            archive("0.2.1", "aarch64-unknown-linux-gnu"),
            "forge-v0.2.1-aarch64-unknown-linux-gnu.tar.gz"
        );
    }

    #[test]
    fn platforms_cover_every_crucible_system() {
        assert_eq!(
            PLATFORMS.map(|(system, _)| system),
            ["x86_64-linux", "aarch64-linux", "aarch64-darwin"]
        );
    }

    #[test]
    fn manifest_must_name_its_release_and_root_backend() {
        let valid = || Manifest {
            version: "v0.2.1".to_string(),
            rustc_toolchain: "1.100.1".to_string(),
            rustc_toolchains: ["1.100.1", "1.99.1"].map(str::to_string).to_vec(),
        };

        let other_release = check_manifest(
            Manifest {
                version: "v0.2.0".to_string(),
                ..valid()
            },
            "0.2.1",
        )
        .unwrap_err()
        .to_string();
        assert!(other_release.contains("v0.2.0"), "{other_release}");

        let missing_root = check_manifest(
            Manifest {
                rustc_toolchain: "1.101.1".to_string(),
                ..valid()
            },
            "0.2.1",
        )
        .unwrap_err()
        .to_string();
        assert!(missing_root.contains("1.101.1"), "{missing_root}");

        let sorted = check_manifest(valid(), "0.2.1").unwrap();
        assert_eq!(sorted.rustc_toolchains, ["1.100.1", "1.99.1"]);
    }
}
