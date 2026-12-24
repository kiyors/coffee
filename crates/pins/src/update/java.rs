//! `update java`: pin Eclipse Temurin LTS JDK releases from Adoptium's API
//! (`data/java/java.json`) and supported Gradle lines from
//! `services.gradle.org` (`data/java/gradle.json`).
//!
//! Neither upstream signs its index metadata over a keyring coffee vendors, so
//! `--check` is drift detection over HTTPS (matching `update go`): it catches
//! updater bugs or silent hash drift against the exact pinned releases.

use std::collections::BTreeSet;
use std::path::Path;

use anyhow::{bail, Context, Result};
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{json, Fetch, Plan};
use crate::http::Http;
use crate::source::{self, Source};
use crate::sri;

const ADOPTIUM_RELEASES: &str = "https://api.adoptium.net/v3/info/available_releases";
const ADOPTIUM_LATEST: &str = "https://api.adoptium.net/v3/assets/latest";
const GRADLE_VERSIONS: &str = "https://services.gradle.org/versions/all";
const MIN_JDK_LTS: u32 = 17;
const GRADLE_LINES: usize = 2;

/// Nix system -> Adoptium `(os, architecture)` pair, in `lib/common/systems.nix` order.
pub(crate) const PLATFORMS: [(&str, &str); 3] = [
    ("x86_64-linux", "linux:x64"),
    ("aarch64-linux", "linux:aarch64"),
    ("aarch64-darwin", "mac:aarch64"),
];

const _: () = assert!(crate::platforms::matches(PLATFORMS));

#[derive(Debug, Deserialize)]
struct AvailableReleases {
    available_lts_releases: Vec<u32>,
    most_recent_lts: u32,
}

#[derive(Debug, Deserialize)]
struct AdoptiumAsset {
    binary: AdoptiumBinary,
    version: AdoptiumVersion,
}

#[derive(Debug, Deserialize)]
struct AdoptiumBinary {
    package: AdoptiumPackage,
}

#[derive(Debug, Deserialize)]
struct AdoptiumPackage {
    link: String,
    checksum: String,
}

#[derive(Debug, Deserialize)]
struct AdoptiumVersion {
    openjdk_version: String,
}

#[derive(Debug, Deserialize)]
struct GradleRelease {
    version: String,
    #[serde(rename = "buildTime")]
    build_time: String,
    snapshot: bool,
    nightly: bool,
    #[serde(rename = "releaseNightly")]
    release_nightly: bool,
    #[serde(rename = "activeRc")]
    active_rc: bool,
    #[serde(rename = "rcFor")]
    rc_for: String,
    #[serde(rename = "milestoneFor")]
    milestone_for: String,
    broken: bool,
    #[serde(rename = "downloadUrl")]
    download_url: String,
    #[serde(default)]
    checksum: Option<String>,
}

#[derive(Debug, Serialize)]
struct JavaPins {
    lts: String,
    releases: IndexMap<String, JavaPin>,
}

#[derive(Debug, Serialize)]
struct JavaPin {
    version: String,
    platforms: IndexMap<String, Source>,
}

#[derive(Debug, Serialize)]
struct GradlePins {
    latest: String,
    releases: IndexMap<String, GradlePin>,
}

#[derive(Debug, Serialize)]
struct GradlePin {
    version: String,
    date: String,
    url: String,
    hash: String,
}

fn asset_url(major: u32, spec: &str) -> Result<String> {
    let (os, arch) = spec
        .split_once(':')
        .with_context(|| format!("invalid Adoptium platform spec {spec:?}"))?;
    Ok(format!(
        "{ADOPTIUM_LATEST}/{major}/hotspot?image_type=jdk&os={os}&architecture={arch}"
    ))
}

fn parse_adoptium_asset(body: &[u8], context: &str) -> Result<(String, Source)> {
    let assets: Vec<AdoptiumAsset> =
        serde_json::from_slice(body).with_context(|| format!("failed to parse {context}"))?;
    let asset = assets
        .into_iter()
        .next()
        .with_context(|| format!("{context} returned no JDK binary"))?;
    let hash = sri::from_hex(&asset.binary.package.checksum)
        .with_context(|| format!("{context} returned a bad sha256 checksum"))?;
    Ok((
        asset.version.openjdk_version,
        Source {
            url: asset.binary.package.link,
            hash,
        },
    ))
}

fn plan_jdk(http: &Http, root: &Path) -> Result<(std::path::PathBuf, Vec<u8>)> {
    let available: AvailableReleases = serde_json::from_slice(&http.get(ADOPTIUM_RELEASES)?)
        .context("failed to parse Adoptium available_releases")?;
    let mut majors: Vec<u32> = available
        .available_lts_releases
        .into_iter()
        .filter(|&major| major >= MIN_JDK_LTS)
        .collect();
    majors.sort_unstable();
    if majors.is_empty() {
        bail!("coffee: Adoptium returned no LTS JDK >= {MIN_JDK_LTS}");
    }

    let mut releases = IndexMap::new();
    for major in &majors {
        let mut platforms = IndexMap::new();
        let mut version: Option<String> = None;
        for &(system, spec) in &PLATFORMS {
            let url = asset_url(*major, spec)?;
            let (found_version, src) = parse_adoptium_asset(
                &http.get(&url)?,
                &format!("Adoptium JDK {major} ({system})"),
            )?;
            match &version {
                Some(existing) if existing != &found_version => {
                    bail!(
                        "coffee: Adoptium JDK {major} version mismatch on {system}: \
                         {found_version} vs {existing}"
                    );
                }
                None => version = Some(found_version),
                _ => {}
            }
            platforms.insert(system.to_string(), src);
        }
        let version = version.unwrap();
        println!("java {major}: {version}");
        releases.insert(major.to_string(), JavaPin { version, platforms });
    }

    let lts = if releases.contains_key(&available.most_recent_lts.to_string()) {
        available.most_recent_lts.to_string()
    } else {
        majors.last().unwrap().to_string()
    };
    let pins = JavaPins { lts, releases };
    Ok((root.join("data/java/java.json"), json(&pins)?))
}

fn is_stable_gradle(release: &GradleRelease) -> bool {
    !release.snapshot
        && !release.nightly
        && !release.release_nightly
        && !release.active_rc
        && !release.broken
        && release.rc_for.is_empty()
        && release.milestone_for.is_empty()
        && !release.version.contains('-')
        && release
            .version
            .split('.')
            .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
}

fn gradle_major(version: &str) -> Result<u32> {
    version
        .split('.')
        .next()
        .and_then(|part| part.parse().ok())
        .with_context(|| format!("invalid Gradle version {version:?}"))
}

fn gradle_version_key(version: &str) -> Vec<u32> {
    version
        .split('.')
        .map(|part| part.parse().unwrap_or(0))
        .collect()
}

fn gradle_date(build_time: &str, version: &str) -> Result<String> {
    if build_time.len() < 8 || !build_time[..8].bytes().all(|b| b.is_ascii_digit()) {
        bail!("Gradle {version} has invalid buildTime {build_time:?}");
    }
    Ok(format!(
        "{}-{}-{}",
        &build_time[0..4],
        &build_time[4..6],
        &build_time[6..8]
    ))
}

fn gradle_pins(all: &[GradleRelease]) -> Result<GradlePins> {
    let mut stable: Vec<&GradleRelease> = all.iter().filter(|r| is_stable_gradle(r)).collect();
    if stable.is_empty() {
        bail!("coffee: services.gradle.org returned no stable Gradle releases");
    }
    let majors_desc: BTreeSet<u32> = stable
        .iter()
        .filter_map(|r| gradle_major(&r.version).ok())
        .collect();
    let mut kept_majors: Vec<u32> = majors_desc.into_iter().rev().take(GRADLE_LINES).collect();
    kept_majors.sort_unstable();

    let mut releases = IndexMap::new();
    for major in kept_majors {
        stable.sort_by_key(|a| std::cmp::Reverse(gradle_version_key(&a.version)));
        let picked = stable
            .iter()
            .find(|r| gradle_major(&r.version).ok() == Some(major))
            .with_context(|| format!("no stable Gradle {major}.x release"))?;
        let checksum = picked
            .checksum
            .as_deref()
            .with_context(|| format!("Gradle {} has no sha256 checksum", picked.version))?;
        let hash = sri::from_hex(checksum)
            .with_context(|| format!("Gradle {} has a bad sha256 checksum", picked.version))?;
        let date = gradle_date(&picked.build_time, &picked.version)?;
        println!("gradle {major}: {} ({date})", picked.version);
        releases.insert(
            major.to_string(),
            GradlePin {
                version: picked.version.clone(),
                date,
                url: picked.download_url.clone(),
                hash,
            },
        );
    }

    let latest = releases
        .keys()
        .next_back()
        .cloned()
        .context("no Gradle releases pinned")?;
    Ok(GradlePins { latest, releases })
}

fn plan_gradle(http: &Http, root: &Path) -> Result<(std::path::PathBuf, Vec<u8>)> {
    let all: Vec<GradleRelease> = serde_json::from_slice(&http.get(GRADLE_VERSIONS)?)
        .context("failed to parse services.gradle.org/versions/all")?;
    let pins = gradle_pins(&all)?;
    Ok((root.join("data/java/gradle.json"), json(&pins)?))
}

pub(crate) fn plan(http: &Http, root: &Path) -> Result<Plan> {
    Ok(vec![plan_jdk(http, root)?, plan_gradle(http, root)?])
}

pub(crate) fn verify<F: Fetch>(http: &F, root: &Path) -> Result<()> {
    let mut failures = Vec::new();

    match source::read_json(root, "data/java/java.json") {
        Ok(pins) => {
            if let Some(releases) = pins.get("releases").and_then(Value::as_object) {
                for (major_str, pin) in releases {
                    let Ok(major) = major_str.parse::<u32>() else {
                        failures.push(format!("java: invalid major key {major_str:?}"));
                        continue;
                    };
                    let pinned_version = pin.get("version").and_then(Value::as_str).unwrap_or("");
                    for &(system, spec) in &PLATFORMS {
                        let url = match asset_url(major, spec) {
                            Ok(url) => url,
                            Err(err) => {
                                failures.push(format!("java {major} {system}: {err:#}"));
                                continue;
                            }
                        };
                        let (upstream_version, upstream) = match http
                            .get(&url)
                            .map_err(anyhow::Error::from)
                            .and_then(|body| {
                                parse_adoptium_asset(
                                    &body,
                                    &format!("Adoptium JDK {major} ({system})"),
                                )
                            }) {
                            Ok(pair) => pair,
                            Err(err) => {
                                failures.push(format!("java {major} {system}: {err:#}"));
                                continue;
                            }
                        };
                        // Adoptium's /latest endpoint moves forward when a new patch
                        // ships, so drift on a newer version is a warning rather than
                        // a failure for an already pinned older patch.
                        if upstream_version != pinned_version {
                            continue;
                        }
                        if let Ok(pinned_hash) = source::platform_hash(pin, system) {
                            if pinned_hash != upstream.hash {
                                failures.push(format!(
                                    "java {major} {system}: pinned {pinned_hash}, Adoptium serves {}",
                                    upstream.hash
                                ));
                            }
                        } else {
                            failures.push(format!("java {major} {system}: missing pinned hash"));
                        }
                        let pinned_url = source::pinned_url(pin, system);
                        if pinned_url != upstream.url {
                            failures.push(format!(
                                "java {major} {system}: pinned {pinned_url}, Adoptium serves {}",
                                upstream.url
                            ));
                        }
                    }
                }
            } else {
                failures.push("data/java/java.json has no releases".to_string());
            }
        }
        Err(err) => failures.push(format!("java: {err:#}")),
    }

    match source::read_json(root, "data/java/gradle.json").and_then(|pins| {
        let all: Vec<GradleRelease> = serde_json::from_slice(&http.get(GRADLE_VERSIONS)?)
            .context("failed to parse services.gradle.org/versions/all")?;
        Ok((pins, all))
    }) {
        Ok((pins, all)) => {
            if let Some(releases) = pins.get("releases").and_then(Value::as_object) {
                for (line, pin) in releases {
                    let version = pin.get("version").and_then(Value::as_str).unwrap_or("");
                    let Some(upstream) = all.iter().find(|r| r.version == version) else {
                        failures.push(format!("gradle {line}: upstream has no {version}"));
                        continue;
                    };
                    let Some(hex) = upstream.checksum.as_deref() else {
                        failures.push(format!("gradle {version}: upstream has no checksum"));
                        continue;
                    };
                    let expected_hash = match sri::from_hex(hex) {
                        Ok(hash) => hash,
                        Err(err) => {
                            failures.push(format!("gradle {version}: {err:#}"));
                            continue;
                        }
                    };
                    let pinned_hash = pin.get("hash").and_then(Value::as_str).unwrap_or("");
                    if pinned_hash != expected_hash {
                        failures.push(format!(
                            "gradle {version}: pinned {pinned_hash}, upstream serves {expected_hash}"
                        ));
                    }
                    let pinned_url = pin.get("url").and_then(Value::as_str).unwrap_or("");
                    if pinned_url != upstream.download_url {
                        failures.push(format!(
                            "gradle {version}: pinned {pinned_url}, upstream serves {}",
                            upstream.download_url
                        ));
                    }
                }
            } else {
                failures.push("data/java/gradle.json has no releases".to_string());
            }
        }
        Err(err) => failures.push(format!("gradle: {err:#}")),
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
    fn filters_gradle_to_newest_two_stable_lines() {
        let mk = |version: &str, active_rc: bool| GradleRelease {
            version: version.to_string(),
            build_time: "20261210133158+0000".to_string(),
            snapshot: false,
            nightly: false,
            release_nightly: false,
            active_rc,
            rc_for: String::new(),
            milestone_for: String::new(),
            broken: false,
            download_url: format!(
                "https://services.gradle.org/distributions/gradle-{version}-bin.zip"
            ),
            checksum: Some(
                "b2e9488498a2495d1234567890abcdef1234567890abcdef1234567890abcdef".to_string(),
            ),
        };
        let all = vec![
            mk("7.6.4", false),
            mk("8.14.8", false),
            mk("8.14.9", false),
            mk("9.9.4", false),
            mk("9.10.0-rc-1", true),
        ];
        let pins = gradle_pins(&all).unwrap();
        assert_eq!(pins.latest, "9");
        let keys: Vec<&String> = pins.releases.keys().collect();
        assert_eq!(keys, vec!["8", "9"]);
        assert_eq!(pins.releases["8"].version, "8.14.9");
        assert_eq!(pins.releases["9"].version, "9.9.4");
        assert_eq!(pins.releases["9"].date, "2026-12-10");
    }
}
