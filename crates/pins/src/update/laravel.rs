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

use anyhow::Result;

use super::github_window::{self, ChecksumSpec};
use super::{Fetch, Plan};
use crate::http::Http;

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

const SPEC: ChecksumSpec = ChecksumSpec {
    name: "laravel",
    repo: REPO,
    path: PATH,
    sums_asset: SUMS,
    platforms: &PLATFORMS,
    archive: archive_name,
};

/// Fetch and validate `data/laravel/laravel.json`, without writing it.
pub(crate) fn plan(http: &Http, version: Option<String>, root: &Path) -> Result<Plan> {
    github_window::plan_checksums(&SPEC, http, version, root)
}

fn archive_name(_version: &str, triple: &str) -> String {
    format!("laravel-cli-{triple}.tar.xz")
}

/// Re-verify every pinned release against its tag's `sha256.sum`; a newer
/// release does not invalidate an older pin.
pub(crate) fn verify<F: Fetch>(http: &F, root: &Path) -> Result<()> {
    github_window::verify_checksums(&SPEC, http, root)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source::{self, hash_of};
    use crate::sri;
    use crate::update::parse_sha256sums_checked;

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
        let hash = hash_of(&sums, &archive_name("", "aarch64-apple-darwin"), SUMS).unwrap();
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
        assert_eq!(
            source::published_date(&release, "laravel").unwrap(),
            "2026-12-12"
        );
        assert!(
            source::published_date(&serde_json::json!({ "tag_name": "v0.5.5" }), "laravel")
                .is_err()
        );
    }
}
