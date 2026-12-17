//! `update tsrs`: pin the release npm's `latest` tag points at, from the
//! per-platform `@tsrs/*` packages, and keep the recent releases beside it.
//!
//! tsrs publishes no GitHub release assets. The `tsrs` package is a Node.js
//! launcher whose optional dependencies hold one native executable per
//! platform, next to the `lib.*.d.ts` files it reads from beside itself. Those
//! platform packages need no Node.js, so they are what is pinned, by the
//! sha512 integrity the registry records for each tarball, once the
//! registry's signature over it checks out; only metadata is downloaded here.
//!
//! The tag, not the highest version, decides: tsrs versions are prereleases
//! such as `7.1.0-beta.tsrs4`, and SemVer compares `tsrs10` before `tsrs9`.
//! `--version` pins one release explicitly, which is also how a window that
//! predates the retention starts with more than its newest release.

use std::path::Path;

use anyhow::{bail, Context, Result};
use indexmap::IndexMap;
use serde::Deserialize;
use serde_json::Value;

use super::{history, Fetch, Plan};
use crate::http::Http;
use crate::npm;
use crate::source::{self, Source};

const REGISTRY: &str = "https://registry.npmjs.org";
const PATH: &str = "data/tsrs/tsrs.json";

/// Nix system -> the npm package holding that system's executable, in
/// `lib/common/systems.nix` order. The Linux packages are the glibc builds.
pub(crate) const PLATFORMS: [(&str, &str); 3] = [
    ("x86_64-linux", "@tsrs/linux-x64-gnu"),
    ("aarch64-linux", "@tsrs/linux-arm64-gnu"),
    ("aarch64-darwin", "@tsrs/darwin-arm64"),
];

// The literal stays for the text-based sync check; `platforms` is the
// canonical system list that the compiler checks it against.
const _: () = assert!(crate::platforms::matches(PLATFORMS));

/// The parts of the `tsrs` packument this reads.
#[derive(Debug, Deserialize)]
struct Packument {
    #[serde(rename = "dist-tags")]
    dist_tags: IndexMap<String, String>,
    versions: IndexMap<String, Manifest>,
    /// version -> publish time (ISO 8601), next to `created` and `modified`.
    #[serde(default)]
    time: IndexMap<String, String>,
}

/// One version's manifest, from the packument or the registry's
/// `<package>/<version>` document.
#[derive(Debug, Deserialize)]
struct Manifest {
    version: String,
    #[serde(default, rename = "optionalDependencies")]
    optional_dependencies: IndexMap<String, String>,
    dist: npm::Dist,
}

/// Fetch and validate `data/tsrs/tsrs.json`, without writing it.
pub(crate) fn plan(http: &Http, version: Option<String>, root: &Path) -> Result<Plan> {
    let packument: Packument = get(http, &format!("{REGISTRY}/tsrs"))?;
    let launcher = match version.as_deref() {
        Some(version) => {
            let version = version.trim().trim_start_matches('v');
            packument.versions.get(version).with_context(|| {
                format!("the tsrs packument lists no {version}; without --version the latest tag is pinned")
            })?
        }
        None => latest(&packument)?,
    };
    let version = launcher.version.clone();
    let date = published(&packument, &version)?;
    println!("tsrs: {version} ({date})");

    let mut platforms = IndexMap::new();
    for (system, package) in PLATFORMS {
        expect_dependency(launcher, package)?;
        let manifest: Manifest = get(
            http,
            &format!("{REGISTRY}/{}/{version}", package.replace('/', "%2F")),
        )?;
        platforms.insert(system.to_string(), source(package, &version, &manifest)?);
    }

    let mut release = serde_json::Map::new();
    release.insert("version".to_string(), Value::String(version));
    release.insert("date".to_string(), Value::String(date));
    release.insert("platforms".to_string(), serde_json::to_value(platforms)?);

    let releases = history::existing(root, PATH)?;
    Ok(vec![(
        root.join(PATH),
        history::merge(releases, Value::Object(release), history::RETAIN)?,
    )])
}

fn get<F: Fetch, T: for<'de> Deserialize<'de>>(http: &F, url: &str) -> Result<T> {
    serde_json::from_slice(&http.get(url)?).with_context(|| format!("failed to parse {url}"))
}

/// Re-verify every pinned release's platform packages against the npm
/// registry signature over the integrity that is in `data/`. The pinned
/// version selects the manifest; the registry's `latest` tag is deliberately
/// not consulted, so a newer release cannot invalidate a pin.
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
            "tsrs: latest names {latest}, which the releases window does not have"
        ));
    }

    // One packument per platform package covers every pinned version, so the
    // window costs three requests rather than three per release.
    for (system, package) in PLATFORMS {
        let packument: Packument =
            match get(http, &format!("{REGISTRY}/{}", package.replace('/', "%2F"))) {
                Ok(packument) => packument,
                Err(err) => {
                    failures.push(format!("tsrs {system}: {err:#}"));
                    continue;
                }
            };
        for (version, release) in releases {
            if release.get("version").and_then(Value::as_str) != Some(version.as_str()) {
                failures.push(format!("tsrs {version}: entry names another version"));
                continue;
            }
            let manifest = match packument.versions.get(version) {
                Some(manifest) => manifest,
                None => {
                    failures.push(format!(
                        "tsrs {version} {system}: registry lists no such release"
                    ));
                    continue;
                }
            };
            let expected = match npm::checked_integrity(package, version, &manifest.dist, None) {
                Ok(integrity) => integrity,
                Err(err) => {
                    failures.push(format!("tsrs {version} {system}: {err:#}"));
                    continue;
                }
            };
            let pinned = match source::platform_hash(release, system) {
                Ok(pinned) => pinned,
                Err(err) => {
                    failures.push(format!("tsrs {version} {system}: {err:#}"));
                    continue;
                }
            };
            if pinned != expected {
                failures.push(format!(
                    "tsrs {version} {system}: pinned {pinned}, signed registry integrity is {expected}"
                ));
            }
            let pinned_url = release
                .get("platforms")
                .and_then(|platforms| platforms.get(system))
                .and_then(|source| source.get("url"))
                .and_then(Value::as_str)
                .unwrap_or("");
            if pinned_url != manifest.dist.tarball {
                failures.push(format!(
                    "tsrs {version} {system}: pinned {pinned_url}, registry serves {}",
                    manifest.dist.tarball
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

/// The manifest of the version npm's `latest` tag names.
fn latest(packument: &Packument) -> Result<&Manifest> {
    let version = packument
        .dist_tags
        .get("latest")
        .context("the tsrs packument has no latest tag")?;
    packument.versions.get(version).with_context(|| {
        format!("the tsrs packument tags {version} as latest but lists no such version")
    })
}

/// The publish date the window is ordered by, as `YYYY-MM-DD`.
fn published(packument: &Packument, version: &str) -> Result<String> {
    let time = packument
        .time
        .get(version)
        .with_context(|| format!("the tsrs packument has no publish time for {version}"))?;
    time.split('T')
        .next()
        .filter(|date| date.len() == 10)
        .map(str::to_owned)
        .with_context(|| {
            format!(
                "the tsrs packument's publish time for {version} is {time}, not an ISO 8601 date"
            )
        })
}

/// The launcher must install exactly this release's executable for the
/// platform; anything else means a half-published or renamed release.
fn expect_dependency(launcher: &Manifest, package: &str) -> Result<()> {
    match launcher.optional_dependencies.get(package) {
        Some(version) if *version == launcher.version => Ok(()),
        Some(version) => bail!(
            "tsrs {} installs {package}@{version}, not the same release",
            launcher.version
        ),
        None => bail!(
            "tsrs {} has no {package} optional dependency; check whether the platform packages were renamed",
            launcher.version
        ),
    }
}

/// One platform's tarball, by its registry integrity. npm publishes SRI
/// sha512 here; say so explicitly rather than waiting for a fetchurl with an
/// unexpected algorithm to fail in the Nix build.
fn source(package: &str, version: &str, manifest: &Manifest) -> Result<Source> {
    if manifest.version != version {
        bail!(
            "crucible: {package} {version} reports version {}",
            manifest.version
        );
    }
    Ok(Source {
        url: manifest.dist.tarball.clone(),
        // tsrs is newer than npm's key rotation, so no retired-key
        // signature needs its publish time.
        hash: npm::checked_integrity(package, version, &manifest.dist, None)?.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn packument() -> Packument {
        serde_json::from_str(
            r#"{
              "dist-tags": { "latest": "7.1.0-beta.tsrs9" },
              "versions": {
                "7.1.0-beta.tsrs9": {
                  "version": "7.1.0-beta.tsrs9",
                  "optionalDependencies": {
                    "@tsrs/linux-x64-gnu": "7.1.0-beta.tsrs9",
                    "@tsrs/darwin-arm64": "7.1.0-beta.tsrs8"
                  },
                  "dist": { "integrity": "sha512-nine", "tarball": "nine.tgz" }
                },
                "7.1.0-beta.tsrs10": {
                  "version": "7.1.0-beta.tsrs10",
                  "dist": { "integrity": "sha512-ten", "tarball": "ten.tgz" }
                }
              }
            }"#,
        )
        .unwrap()
    }

    #[test]
    fn follows_the_latest_tag_rather_than_semver() {
        assert_eq!(latest(&packument()).unwrap().version, "7.1.0-beta.tsrs9");
    }

    #[test]
    fn checks_the_launcher_installs_the_same_release() {
        let packument = packument();
        let launcher = latest(&packument).unwrap();
        assert!(expect_dependency(launcher, "@tsrs/linux-x64-gnu").is_ok());
        assert!(expect_dependency(launcher, "@tsrs/darwin-arm64").is_err());
        assert!(expect_dependency(launcher, "@tsrs/linux-arm64-gnu").is_err());
    }

    #[test]
    fn rejects_an_integrity_that_is_not_sha512() {
        let manifest = Manifest {
            version: "1.0.0".to_string(),
            optional_dependencies: IndexMap::new(),
            dist: npm::Dist {
                integrity: "sha1-deadbeef".to_string(),
                tarball: "x.tgz".to_string(),
                signatures: Vec::new(),
            },
        };
        assert!(source("@tsrs/darwin-arm64", "1.0.0", &manifest).is_err());
        assert!(source("@tsrs/darwin-arm64", "2.0.0", &manifest).is_err());
    }

    #[test]
    fn a_publish_time_must_carry_a_date() {
        let mut packument = packument();
        packument.time.insert(
            "7.1.0-rc.4".to_string(),
            "2026-12-12T15:38:29.000Z".to_string(),
        );
        assert_eq!(published(&packument, "7.1.0-rc.4").unwrap(), "2026-12-12");
        assert!(published(&packument, "7.1.0-rc.3").is_err());
    }

    // A real npm signature (pnpm 11.29.0) exercises source()'s verify path;
    // tsrs's own signatures change with each release, so it is not pinned as
    // a fixture here. The helper itself is package-agnostic.
    const SIGNED_INTEGRITY: &str = "sha512-2RP5s3zV/meABS6Al3Ttq7e9z2mm5tm4/Ts4vAUvqKfYkbbCAaOPtQSgf/zi5ejCYu9U+49X22LyLTU6MLyKlg==";
    const SIGNED_SIG: &str = "MEYCIQCzLZw9XFDgpVrQ1WaKxkh7x0XkoSA2ipD/WIsexKzOEAIhAIHETzPKLjbep48f/J9O9tIC/hNhYzPMPxgBIgp3Zpfj";
    const SIGNED_KEY: &str = "SHA256:DhQ8wR5APBvFHLF/+Tc+AYvPOdTpcIDqOhxsBHRwC7U";

    #[test]
    fn accepts_a_real_signature_through_source() {
        let manifest = Manifest {
            version: "11.29.0".to_string(),
            optional_dependencies: IndexMap::new(),
            dist: npm::Dist {
                integrity: SIGNED_INTEGRITY.to_string(),
                tarball: "signed.tgz".to_string(),
                signatures: vec![npm::Signature {
                    keyid: SIGNED_KEY.to_string(),
                    sig: SIGNED_SIG.to_string(),
                }],
            },
        };
        let source = source("pnpm", "11.29.0", &manifest).unwrap();
        assert_eq!(source.hash, SIGNED_INTEGRITY);
        assert_eq!(source.url, "signed.tgz");
    }

    #[test]
    fn rejects_a_signature_over_another_version() {
        let manifest = Manifest {
            version: "11.29.0".to_string(),
            optional_dependencies: IndexMap::new(),
            dist: npm::Dist {
                integrity: SIGNED_INTEGRITY.to_string(),
                tarball: "signed.tgz".to_string(),
                signatures: vec![npm::Signature {
                    keyid: SIGNED_KEY.to_string(),
                    sig: SIGNED_SIG.to_string(),
                }],
            },
        };
        assert!(source("pnpm", "11.29.1", &manifest).is_err());
    }
}
