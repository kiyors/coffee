//! `update llvm`: pin an official LLVM release from llvm/llvm-project's
//! GitHub releases, and keep the recent releases beside it.
//!
//! Every release ships `.tar.zst` archives per platform next to `.tar.xz`
//! copies and small `.sig`/`.jsonl` assets. The GitHub API lists each asset
//! with its sha256 digest, so only metadata is downloaded here: the Nix side
//! fetches the `.tar.zst` archive with that hash. GitHub's recorded digest is
//! the trust anchor; an archive without one is fatal rather than falling back
//! to an unverified source. LLVM's `.sig`/`.jsonl` files are not checked
//! locally, so this is the same trust tier as Deno, not an independent anchor.
//!
//! Not every release builds every platform (the 23.1.6-23.1.8 releases have no
//! macOS ARM64 archive). A release is pinned with the platforms it ships, and
//! the Nix side refuses a system the release lacks; "latest" and lines skip
//! releases without a build for the current system.

use std::path::Path;

use anyhow::Result;

use super::github_window::{self, AssetDigestSpec};
use super::{Fetch, Plan};
use crate::http::Http;

/// llvm/llvm-project's GitHub repository.
pub(crate) const REPO: &str = "llvm/llvm-project";

/// The prefix on LLVM release tags: `llvmorg-<version>`.
pub(crate) const TAG_PREFIX: &str = "llvmorg-";

const PATH: &str = "data/llvm/llvm.json";

/// Nix system -> the platform token in `LLVM-<version>-<token>.tar.zst`, in
/// `lib/common/systems.nix` order.
pub(crate) const PLATFORMS: [(&str, &str); 3] = [
    ("x86_64-linux", "Linux-X64"),
    ("aarch64-linux", "Linux-ARM64"),
    ("aarch64-darwin", "macOS-ARM64"),
];

// The literal stays for the text-based sync check; `platforms` is the
// canonical system list that the compiler checks it against.
const _: () = assert!(crate::platforms::matches(PLATFORMS));

const SPEC: AssetDigestSpec = AssetDigestSpec {
    name: "LLVM",
    scope: "llvm",
    repo: REPO,
    tag_prefix: TAG_PREFIX,
    path: PATH,
    platforms: &PLATFORMS,
    archive,
    parse_version: release_version,
};

/// Fetch and validate `data/llvm/llvm.json`, without writing it. `version`
/// pins a specific release; `None` pins the newest stable release with a
/// build for at least one supported system.
pub(crate) fn plan(http: &Http, version: Option<String>, root: &Path) -> Result<Plan> {
    github_window::plan_asset_digests(&SPEC, http, version, root)
}

/// Re-verify every pinned release against the digest GitHub recorded for its
/// assets; a newer release does not invalidate an older pin.
pub(crate) fn verify<F: Fetch>(http: &F, root: &Path) -> Result<()> {
    github_window::verify_asset_digests(&SPEC, http, root)
}

/// `LLVM-<version>-<platform>.tar.zst`, the archive name upstream publishes.
fn archive(version: &str, platform: &str) -> String {
    format!("LLVM-{version}-{platform}.tar.zst")
}

/// The bare version of a stable `llvmorg-<X.Y.Z>` tag, or `None` for an rc,
/// init or otherwise non-release tag.
fn release_version(tag: &str) -> Option<&str> {
    github_window::semver3_after_prefix(tag, TAG_PREFIX)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source;
    use crate::sri;
    use github_window::{newest_stable, pin_asset_digest_release, published, Release};

    const HEX: &str = "c3107384835f788768f614db610e87fba7077f125ca950eb02a78bab0a308065";

    fn releases(json: &str) -> Vec<Release> {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn accepts_stable_release_tags_only() {
        assert_eq!(release_version("llvmorg-23.1.8"), Some("23.1.8"));
        for tag in [
            "llvmorg-23.1.8-rc3",
            "llvmorg-24-init",
            "llvmorg-23.1",
            "llvmorg-23.1.8.1",
            "v23.1.8",
            "llvmorg-",
            "llvmorg-a.b.c",
        ] {
            assert_eq!(release_version(tag), None, "{tag}");
        }
        assert_eq!(source::tag_for(TAG_PREFIX, "23.1.5"), "llvmorg-23.1.5");
        assert_eq!(
            source::tag_for(TAG_PREFIX, " llvmorg-23.1.5 "),
            "llvmorg-23.1.5"
        );
    }

    #[test]
    fn archive_names_match_upstream() {
        assert_eq!(
            archive("23.1.5", "Linux-X64"),
            "LLVM-23.1.5-Linux-X64.tar.zst"
        );
        assert_eq!(
            archive("23.1.5", "Linux-ARM64"),
            "LLVM-23.1.5-Linux-ARM64.tar.zst"
        );
        assert_eq!(
            archive("23.1.5", "macOS-ARM64"),
            "LLVM-23.1.5-macOS-ARM64.tar.zst"
        );
    }

    #[test]
    fn newest_stable_skips_rc_init_draft_and_unsupported_releases() {
        let list = releases(
            r#"[
              { "tag_name": "llvmorg-24-init", "published_at": "2026-12-16T00:00:00Z", "assets": [] },
              { "tag_name": "llvmorg-23.2.0-rc1", "published_at": "2026-12-16T00:00:00Z", "prerelease": true, "assets": [
                  { "name": "LLVM-23.2.0-rc1-Linux-X64.tar.zst", "digest": null } ] },
              { "tag_name": "llvmorg-23.1.9", "published_at": "2026-12-16T00:00:00Z", "draft": true, "assets": [
                  { "name": "LLVM-23.1.9-Linux-X64.tar.zst", "digest": null } ] },
              { "tag_name": "llvmorg-23.1.8", "published_at": "2026-12-15T12:17:35Z", "assets": [
                  { "name": "LLVM-23.1.8-Linux-X64.tar.zst", "digest": "sha256:00" } ] },
              { "tag_name": "llvmorg-23.1.9-windows", "published_at": "2026-12-17T00:00:00Z", "assets": [
                  { "name": "LLVM-23.1.9-windows-Windows-X64.tar.zst", "digest": "sha256:00" } ] },
              { "tag_name": "llvmorg-23.1.7", "published_at": "2026-12-02T02:35:09Z", "assets": [
                  { "name": "LLVM-23.1.7-Linux-X64.tar.zst", "digest": "sha256:00" } ] }
            ]"#,
        );
        assert_eq!(
            newest_stable(&SPEC, &list).unwrap().tag_name,
            "llvmorg-23.1.8"
        );

        let windows_only = releases(
            r#"[
              { "tag_name": "llvmorg-23.2.0", "published_at": "2026-12-16T00:00:00Z", "assets": [
                  { "name": "LLVM-23.2.0-Windows-X64.tar.zst", "digest": null } ] },
              { "tag_name": "llvmorg-23.1.8", "published_at": "2026-12-15T12:17:35Z", "assets": [
                  { "name": "LLVM-23.1.8-Linux-ARM64.tar.zst", "digest": "sha256:00" } ] }
            ]"#,
        );
        assert_eq!(
            newest_stable(&SPEC, &windows_only).unwrap().tag_name,
            "llvmorg-23.1.8"
        );

        assert!(newest_stable(&SPEC, &[]).is_err());
        let unsupported = releases(r#"[ { "tag_name": "llvmorg-24-init", "assets": [] } ]"#);
        assert!(newest_stable(&SPEC, &unsupported).is_err());
    }

    #[test]
    fn pins_only_platforms_with_assets() {
        let list = releases(&format!(
            r#"[{{ "tag_name": "llvmorg-23.1.8", "published_at": "2026-12-15T12:17:35Z", "assets": [
                  {{ "name": "LLVM-23.1.8-Linux-X64.tar.zst", "digest": "sha256:{HEX}" }},
                  {{ "name": "LLVM-23.1.8-Linux-ARM64.tar.zst", "digest": "sha256:{HEX}" }},
                  {{ "name": "LLVM-23.1.8-Linux-X64.tar.xz", "digest": "sha256:{HEX}" }}
                ] }}]"#
        ));
        let entry = pin_asset_digest_release(&SPEC, &list[0], "23.1.8", "2026-12-15").unwrap();
        assert_eq!(entry["version"], "23.1.8");
        assert_eq!(entry["date"], "2026-12-15");
        let platforms = entry["platforms"].as_object().unwrap();
        assert_eq!(
            platforms.keys().map(String::as_str).collect::<Vec<_>>(),
            ["x86_64-linux", "aarch64-linux"]
        );
        let x64 = &platforms["x86_64-linux"];
        assert_eq!(
            x64["url"],
            "https://github.com/llvm/llvm-project/releases/download/llvmorg-23.1.8/LLVM-23.1.8-Linux-X64.tar.zst"
        );
        assert_eq!(x64["hash"], sri::from_hex(HEX).unwrap());

        let no_digest = releases(
            r#"[{ "tag_name": "llvmorg-23.1.8", "published_at": "2026-12-15T12:17:35Z", "assets": [
              { "name": "LLVM-23.1.8-Linux-X64.tar.zst", "digest": null }
            ] }]"#,
        );
        let err = pin_asset_digest_release(&SPEC, &no_digest[0], "23.1.8", "2026-12-15")
            .unwrap_err()
            .to_string();
        assert!(err.contains("no sha256 digest"), "{err}");

        let windows_only = releases(
            r#"[{ "tag_name": "llvmorg-23.2.0", "published_at": "2026-12-16T00:00:00Z", "assets": [
              { "name": "LLVM-23.2.0-Windows-X64.tar.zst", "digest": "sha256:00" }
            ] }]"#,
        );
        assert!(pin_asset_digest_release(&SPEC, &windows_only[0], "23.2.0", "2026-12-16").is_err());
    }

    #[test]
    fn a_publish_time_must_carry_a_date() {
        let release = |published_at: Option<&str>| Release {
            tag_name: "llvmorg-23.1.8".to_string(),
            published_at: published_at.map(str::to_string),
            prerelease: false,
            draft: false,
            assets: Vec::new(),
        };
        assert_eq!(
            published("LLVM", &release(Some("2026-12-15T12:17:35Z"))).unwrap(),
            "2026-12-15"
        );
        assert!(published("LLVM", &release(None)).is_err());
        assert!(published("LLVM", &release(Some("December 2026"))).is_err());
    }
}
