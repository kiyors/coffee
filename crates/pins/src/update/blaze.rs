//! `update blaze`: pin a blaze release, from its published checksums, and keep
//! the recent releases beside it.
//!
//! blaze (indexable-inc/blaze, not nixpkgs' unrelated `blaze` C++ math
//! library) publishes per-system `.tar.xz` archives on GitHub releases and on
//! `https://blaze-releases.ix.dev`, with one `SHA256SUMS` listing every
//! asset. The `SHA256SUMS` itself is checked against the sha256 GitHub
//! recorded for it when it was uploaded; neither upstream nor GitHub signs
//! the checksums beyond TLS. blaze ships no binary for every system crucible
//! supports: only `aarch64-linux` and `aarch64-darwin` are pinned.
//!
//! `Scope::Blaze` is deliberately not part of `Scope::All`: blaze is young
//! and picks upstream's latest release only when asked; pass
//! `--version <x.y.z>` to pin a specific release.

use std::path::Path;

use anyhow::Result;

use super::github_window::{self, ChecksumSpec};
use super::{Fetch, Plan};
use crate::http::Http;

/// blaze's GitHub repository.
pub(crate) const REPO: &str = "indexable-inc/blaze";
const PATH: &str = "data/blaze/blaze.json";

/// Nix system -> the release triple in the archive name, in
/// lib/common/systems.nix order. Not every crucible system has a build.
pub(crate) const PLATFORMS: [(&str, &str); 2] = [
    ("aarch64-linux", "aarch64-unknown-linux-gnu"),
    ("aarch64-darwin", "aarch64-apple-darwin"),
];

const SPEC: ChecksumSpec = ChecksumSpec {
    name: "blaze",
    repo: REPO,
    path: PATH,
    sums_asset: "SHA256SUMS",
    platforms: &PLATFORMS,
    archive,
};

/// Fetch and validate `data/blaze/blaze.json`, without writing it. `version`
/// pins a specific release; `None` pins the one GitHub tags latest.
pub(crate) fn plan(http: &Http, version: Option<String>, root: &Path) -> Result<Plan> {
    github_window::plan_checksums(&SPEC, http, version, root)
}

/// Re-verify every pinned release's checksums against what upstream serves
/// for that exact release; a newer release does not invalidate an older pin.
pub(crate) fn verify<F: Fetch>(http: &F, root: &Path) -> Result<()> {
    github_window::verify_checksums(&SPEC, http, root)
}

/// `blaze-v<version>-<triple>.tar.xz`, the `.tar.xz` asset name.
fn archive(version: &str, triple: &str) -> String {
    format!("blaze-v{version}-{triple}.tar.xz")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source;

    #[test]
    fn archive_names_match_upstream() {
        assert_eq!(
            archive("0.20261127.0", "aarch64-unknown-linux-gnu"),
            "blaze-v0.20261127.0-aarch64-unknown-linux-gnu.tar.xz"
        );
    }

    #[test]
    fn platforms_are_arm64_only() {
        assert_eq!(
            PLATFORMS.map(|(system, _)| system),
            ["aarch64-linux", "aarch64-darwin"]
        );
    }

    #[test]
    fn a_publish_time_must_carry_a_date() {
        let release = serde_json::json!({ "published_at": "2026-12-08T10:18:52Z" });
        assert_eq!(
            source::published_date(&release, "blaze").unwrap(),
            "2026-12-08"
        );
        assert!(source::published_date(
            &serde_json::json!({ "tag_name": "v0.20261208.0" }),
            "blaze"
        )
        .is_err());
    }
}
