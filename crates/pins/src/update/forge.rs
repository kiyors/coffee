//! `update forge`: pin a Forge release, from its published manifest.
//!
//! Forge (0xtlt/forge) publishes one `.tar.gz` per system plus `manifest.json`
//! (which names the rustc releases its codegen backend loads into),
//! `SHA256SUMS.txt` (which lists every archive), and OpenSSH `.sig` files for
//! both. Since v0.1.5 every stable release is signed with the Ed25519 key
//! vendored in `data/rust/forge-allowed-signers`; both metadata files are
//! checked against GitHub's recorded asset digest and verified with
//! `ssh-keygen -Y verify` before any hash is trusted.
//!
//! A backend is built for one exact rustc release, so the pin records the
//! whole `rustc_toolchains` list, not just the version. It is part of
//! `Scope::All`: the pin has to move with the stable rustc pin, or
//! `packages.forge` (which wraps the pinned stable toolchain) would be left
//! without a backend for it.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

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

/// Upstream's OpenSSH release signing key (`0xtlt/forge` `keys/allowed_signers`).
const ALLOWED_SIGNERS: &str = include_str!("../../../../data/rust/forge-allowed-signers");
const SIGNER_IDENTITY: &str = "releases@forge.prismsdk.dev";
const SIGNER_NAMESPACE: &str = "file";

/// Nix system -> the release triple in the archive name, in
/// lib/common/systems.nix order. Forge also publishes a Windows MSVC build,
/// which coffee does not support.
pub(crate) const PLATFORMS: [(&str, &str); 3] = [
    ("x86_64-linux", "x86_64-unknown-linux-gnu"),
    ("aarch64-linux", "aarch64-unknown-linux-gnu"),
    ("aarch64-darwin", "aarch64-apple-darwin"),
];

// The literal stays for the text-based sync check; `platforms` is the
// canonical system list that the compiler checks it against.
const _: () = assert!(crate::platforms::matches(PLATFORMS));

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
    let release = source::resolve_github_release(http, REPO, "v", version.as_deref())?;
    let version = source::tag(&release)?;
    let date = source::published_date(&release, "forge")?;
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
    let mut failures = Vec::new();
    let releases = source::release_window(&pins, PATH, "forge", &mut failures)?;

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
            let pinned_url = source::pinned_url(pins, system);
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
    let text = verified_signed_asset(http, release, "manifest.json")?;
    let manifest: Manifest = serde_json::from_str(&text)
        .with_context(|| format!("failed to parse forge {version}'s manifest.json"))?;
    check_manifest(manifest, version)
}

fn sums<F: Fetch>(http: &F, release: &Value) -> Result<Vec<(String, String)>> {
    parse_sha256sums_checked(&verified_signed_asset(http, release, SUMS)?)
}

fn verified_signed_asset<F: Fetch>(http: &F, release: &Value, name: &str) -> Result<String> {
    let sig_name = format!("{name}.sig");
    let text = source::checked_asset(http, REPO, release, name)?;
    let sig = source::checked_asset(http, REPO, release, &sig_name)?;
    verify_ssh_sig(text.as_bytes(), sig.as_bytes(), ALLOWED_SIGNERS, name)?;
    Ok(text)
}

struct TempDir(PathBuf);

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn make_temp_dir(label: &str) -> Result<TempDir> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("coffee-{label}-{}-{id}", std::process::id()));
    std::fs::create_dir_all(&dir)
        .with_context(|| format!("failed to create temp dir {}", dir.display()))?;
    Ok(TempDir(dir))
}

/// Verify an OpenSSH detached signature (`ssh-keygen -Y verify`) against the
/// vendored `allowed_signers` allow-list.
fn verify_ssh_sig(payload: &[u8], sig: &[u8], allowed_signers: &str, name: &str) -> Result<()> {
    let dir = make_temp_dir("forge-sig")?;
    let signers_path = dir.0.join("allowed_signers");
    let sig_path = dir.0.join("asset.sig");
    std::fs::write(&signers_path, allowed_signers)
        .with_context(|| format!("failed to write {}", signers_path.display()))?;
    std::fs::write(&sig_path, sig)
        .with_context(|| format!("failed to write {}", sig_path.display()))?;

    let mut child = Command::new("ssh-keygen")
        .args(["-Y", "verify", "-f"])
        .arg(&signers_path)
        .args(["-I", SIGNER_IDENTITY, "-n", SIGNER_NAMESPACE, "-s"])
        .arg(&sig_path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("failed to run ssh-keygen to verify Forge release signature")?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(payload)
            .with_context(|| format!("failed to feed {name} to ssh-keygen"))?;
    }
    let output = child
        .wait_with_output()
        .context("failed to wait for ssh-keygen")?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        bail!(
            "forge signature verification failed for {name}: {}",
            stderr.trim()
        );
    }
    Ok(())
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
    fn platforms_cover_every_coffee_system() {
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

    #[test]
    fn verifies_openssh_release_signatures() {
        let dir = make_temp_dir("forge-sig-test").unwrap();
        let key_path = dir.0.join("id_ed25519");
        let other_key_path = dir.0.join("other_ed25519");
        let payload_path = dir.0.join("SHA256SUMS.txt");
        let payload = b"deadbeef  forge-v0.2.4-aarch64-apple-darwin.tar.gz\n";
        std::fs::write(&payload_path, payload).unwrap();

        for path in [&key_path, &other_key_path] {
            let status = Command::new("ssh-keygen")
                .args(["-q", "-t", "ed25519", "-N", "", "-f"])
                .arg(path)
                .status()
                .expect("ssh-keygen must be available for forge signature tests");
            assert!(status.success());
        }
        let status = Command::new("ssh-keygen")
            .args(["-q", "-Y", "sign", "-f"])
            .arg(&key_path)
            .args(["-n", SIGNER_NAMESPACE])
            .arg(&payload_path)
            .status()
            .unwrap();
        assert!(status.success());

        let pubkey = std::fs::read_to_string(dir.0.join("id_ed25519.pub")).unwrap();
        let other_pubkey = std::fs::read_to_string(dir.0.join("other_ed25519.pub")).unwrap();
        let allowed = format!("{SIGNER_IDENTITY} namespaces=\"{SIGNER_NAMESPACE}\" {pubkey}");
        let wrong_allowed =
            format!("{SIGNER_IDENTITY} namespaces=\"{SIGNER_NAMESPACE}\" {other_pubkey}");
        let sig = std::fs::read(dir.0.join("SHA256SUMS.txt.sig")).unwrap();

        verify_ssh_sig(payload, &sig, &allowed, SUMS).unwrap();
        assert!(verify_ssh_sig(b"tampered", &sig, &allowed, SUMS).is_err());
        assert!(verify_ssh_sig(payload, &sig, &wrong_allowed, SUMS).is_err());
        // The vendored key itself must be well-formed for ssh-keygen.
        assert!(ALLOWED_SIGNERS.contains(SIGNER_IDENTITY));
        assert!(ALLOWED_SIGNERS.contains("ssh-ed25519 "));
        assert!(verify_ssh_sig(payload, &sig, ALLOWED_SIGNERS, SUMS).is_err());
    }
}
