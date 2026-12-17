//! `update laravel`: pin the newest Laravel CLI (`laravel/cli`) release from
//! `laravel/cli-releases`, and keep the recent releases beside it.
//!
//! Every release publishes `sha256.sum` alongside per-platform `.tar.xz`
//! archives. The checksum file itself is checked against the sha256 digest
//! GitHub recorded for the asset before any row is trusted.
//!
//! `--version` pins one release explicitly, which is also how a window that
//! predates the retention starts with more than its newest release.

use std::path::Path;

use anyhow::{bail, Context, Result};
use serde_json::{Map, Value};

use super::{history, parse_sha256sums_checked, Fetch, Plan};
use crate::http::Http;
use crate::source::{self, hash_of};

const REPO: &str = "laravel/cli-releases";
const SUMS: &str = "sha256.sum";
const PATH: &str = "data/laravel/laravel.json";

/// Nix system -> Rust host triple in `laravel-cli-<triple>.tar.xz`, in
/// `lib/common/systems.nix` order.
pub(crate) const PLATFORMS: [(&str, &str); 3] = [
    ("x86_64-linux", "x86_64-unknown-linux-gnu"),
    ("aarch64-linux", "aarch64-unknown-linux-gnu"),
    ("aarch64-darwin", "aarch64-apple-darwin"),
];

// The literal stays for the text-based sync check; `platforms` is the
// canonical system list that the compiler checks it against.
const _: () = assert!(crate::platforms::matches(PLATFORMS));

/// Fetch and validate `data/laravel/laravel.json`, without writing it.
pub(crate) fn plan(http: &Http, version: Option<String>, root: &Path) -> Result<Plan> {
    let release = match version {
        Some(version) => {
            let tag = format!("v{}", version.trim().trim_start_matches('v'));
            source::release_by_tag(http, REPO, &tag)?
        }
        None => source::latest_release(http, REPO)?,
    };
    let version = source::tag(&release)?;
    let date = published(&release)?;
    println!("laravel: {version} ({date})");

    let sums = checksums(http, &release)?;
    let mut platforms = Map::new();
    for (system, triple) in PLATFORMS {
        let file = archive_name(triple);
        let hash = hash_of(&sums, &file, &format!("{SUMS} of v{version}"))?;
        println!("  {system}: {hash}");

        let platform = Map::from_iter([
            (
                "url".to_string(),
                Value::String(release_url(&version, &file)),
            ),
            ("hash".to_string(), Value::String(hash)),
        ]);
        platforms.insert(system.to_string(), Value::Object(platform));
    }

    let mut entry = Map::new();
    entry.insert("version".to_string(), Value::String(version));
    entry.insert("date".to_string(), Value::String(date));
    entry.insert("platforms".to_string(), Value::Object(platforms));

    let releases = history::existing(root, PATH)?;
    Ok(vec![(
        root.join(PATH),
        history::merge(releases, Value::Object(entry), history::RETAIN)?,
    )])
}

fn archive_name(triple: &str) -> String {
    format!("laravel-cli-{triple}.tar.xz")
}

fn release_url(version: &str, file: &str) -> String {
    format!("https://github.com/{REPO}/releases/download/v{version}/{file}")
}

/// The publish date the window is ordered by, as `YYYY-MM-DD`.
fn published(release: &Value) -> Result<String> {
    let time = release
        .get("published_at")
        .and_then(Value::as_str)
        .context("the laravel release has no published_at")?;
    time.split('T')
        .next()
        .filter(|date| date.len() == 10)
        .map(str::to_owned)
        .with_context(|| {
            format!("the laravel release's published_at is {time}, not an ISO 8601 date")
        })
}

/// Fetch `sha256.sum`, refusing it unless its bytes match the digest GitHub
/// recorded for the asset, then parse every row strictly.
fn checksums<F: Fetch>(http: &F, release: &Value) -> Result<Vec<(String, String)>> {
    let text = source::checked_asset(http, REPO, release, SUMS)?;
    parse_sha256sums_checked(&text)
}

/// Re-verify every pinned release against its tag's `sha256.sum`; a newer
/// release does not invalidate an older pin.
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
            "laravel: latest names {latest}, which the releases window does not have"
        ));
    }

    for (version, release) in releases {
        if release.get("version").and_then(Value::as_str) != Some(version.as_str()) {
            failures.push(format!("laravel {version}: entry names another version"));
            continue;
        }
        let upstream = match source::release_by_tag(http, REPO, &format!("v{version}")) {
            Ok(upstream) => upstream,
            Err(err) => {
                failures.push(format!("laravel {version}: {err:#}"));
                continue;
            }
        };
        let sums = match checksums(http, &upstream) {
            Ok(sums) => sums,
            Err(err) => {
                failures.push(format!("laravel {version}: {err:#}"));
                continue;
            }
        };
        for (system, triple) in PLATFORMS {
            let file = archive_name(triple);
            let upstream = match hash_of(&sums, &file, &format!("{SUMS} of v{version}")) {
                Ok(hash) => hash,
                Err(err) => {
                    failures.push(format!("laravel {version} {system}: {err:#}"));
                    continue;
                }
            };
            match source::platform_hash(release, system) {
                Ok(pinned) if pinned == upstream => {}
                Ok(pinned) => failures.push(format!(
                    "laravel {version} {system}: pinned {pinned}, but v{version}'s {SUMS} says {upstream}"
                )),
                Err(err) => failures.push(format!("laravel {version} {system}: {err:#}")),
            }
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
    use crate::sri;

    const DIGEST: &str = "06d5891825f32e03628aa1ca607f1403f32b5c5f86ae2b187ca213fb150be094";
    const BODY: &[u8] = b"3207205d52878b3f7b19812bba97a59d03421fe622f075edb4bac94bfcac8de0 *laravel-cli-aarch64-apple-darwin.tar.xz\n5013680355246a3c449afc78cb592e63846208337bd0843025198e2693b85ec0 *laravel-cli-aarch64-unknown-linux-gnu.tar.xz\nc7985534a0aeb10aa105315ea11cab2d4f624cd9b8f8b5148a69bbb4c6f81cc4 *laravel-cli-x86_64-unknown-linux-gnu.tar.xz\n";

    #[test]
    fn parses_verified_star_prefixed_sha256sum() {
        let release = serde_json::json!({
            "tag_name": "v0.5.3",
            "assets": [{ "name": SUMS, "digest": format!("sha256:{DIGEST}") }]
        });
        let text = source::verified_asset(&release, SUMS, BODY).unwrap();
        let sums = parse_sha256sums_checked(&text).unwrap();
        let hash = hash_of(&sums, &archive_name("aarch64-apple-darwin"), SUMS).unwrap();
        assert_eq!(
            hash,
            sri::from_hex("3207205d52878b3f7b19812bba97a59d03421fe622f075edb4bac94bfcac8de0")
                .unwrap()
        );
    }

    #[test]
    fn rejects_tampered_sha256sum() {
        let release = serde_json::json!({
            "tag_name": "v0.5.3",
            "assets": [{ "name": SUMS, "digest": format!("sha256:{}", "0".repeat(64)) }]
        });
        assert!(source::verified_asset(&release, SUMS, BODY).is_err());
    }

    #[test]
    fn a_publish_time_must_carry_a_date() {
        let release = serde_json::json!({ "published_at": "2026-12-12T15:38:29Z" });
        assert_eq!(published(&release).unwrap(), "2026-12-12");
        assert!(published(&serde_json::json!({ "tag_name": "v0.5.5" })).is_err());
    }
}
