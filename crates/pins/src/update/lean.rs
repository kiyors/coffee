//! `update lean`: pin a Lean 4 release from leanprover/lean4's GitHub
//! releases, and keep the recent releases beside it.
//!
//! Every release publishes `.tar.zst` (and `.zip`) archives per platform next
//! to a Windows build. The GitHub API lists each asset with its sha256 digest,
//! so only metadata is downloaded here: the Nix side fetches the `.tar.zst`
//! archive with that hash. GitHub's recorded digest is the trust anchor, the
//! same tier as Deno and LLVM; an archive without one is fatal rather than
//! falling back to an unverified source.
//!
//! Lean publishes an archive for every supported system today, but a release
//! is still pinned with only the platforms it ships, and the Nix side refuses
//! a system the release lacks; "latest" and lines skip releases without a
//! build for the current system.

use std::path::Path;

use anyhow::Result;

use super::github_window::{self, AssetDigestSpec};
use super::{Fetch, Plan};
use crate::http::Http;

/// leanprover/lean4's GitHub repository.
pub(crate) const REPO: &str = "leanprover/lean4";

/// The prefix on Lean release tags: `v<version>`.
pub(crate) const TAG_PREFIX: &str = "v";

const PATH: &str = "data/lean/lean.json";

/// Nix system -> the platform token in `lean-<version>-<token>.tar.zst`, in
/// `lib/common/systems.nix` order.
pub(crate) const PLATFORMS: [(&str, &str); 3] = [
    ("x86_64-linux", "linux"),
    ("aarch64-linux", "linux_aarch64"),
    ("aarch64-darwin", "darwin_aarch64"),
];

// The literal stays for the text-based sync check; `platforms` is the
// canonical system list that the compiler checks it against.
const _: () = assert!(crate::platforms::matches(PLATFORMS));

const SPEC: AssetDigestSpec = AssetDigestSpec {
    name: "Lean",
    scope: "lean",
    repo: REPO,
    tag_prefix: TAG_PREFIX,
    path: PATH,
    platforms: &PLATFORMS,
    archive,
    parse_version: release_version,
};

/// Fetch and validate `data/lean/lean.json`, without writing it. `version`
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

/// `lean-<version>-<platform>.tar.zst`, the archive name upstream publishes.
fn archive(version: &str, platform: &str) -> String {
    format!("lean-{version}-{platform}.tar.zst")
}

/// The bare version of a stable `v<X.Y.Z>` tag, or `None` for an rc, draft
/// or otherwise non-release tag.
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
        assert_eq!(release_version("v4.37.0"), Some("4.37.0"));
        for tag in [
            "v4.38.0-rc1",
            "4.37.0",
            "v4.37",
            "v4.37.0.1",
            "v4.37.0-rc2",
            "v",
            "v4.a.0",
        ] {
            assert_eq!(release_version(tag), None, "{tag}");
        }
        assert_eq!(source::tag_for(TAG_PREFIX, "4.37.0"), "v4.37.0");
        assert_eq!(source::tag_for(TAG_PREFIX, " v4.37.0 "), "v4.37.0");
    }

    #[test]
    fn archive_names_match_upstream() {
        assert_eq!(archive("4.37.0", "linux"), "lean-4.37.0-linux.tar.zst");
        assert_eq!(
            archive("4.37.0", "linux_aarch64"),
            "lean-4.37.0-linux_aarch64.tar.zst"
        );
        assert_eq!(
            archive("4.37.0", "darwin_aarch64"),
            "lean-4.37.0-darwin_aarch64.tar.zst"
        );
    }

    #[test]
    fn newest_stable_skips_rc_draft_and_unsupported_releases() {
        let list = releases(
            r#"[
              { "tag_name": "v4.38.0-rc1", "published_at": "2026-12-17T01:47:50Z", "prerelease": true, "assets": [
                  { "name": "lean-4.38.0-rc1-linux.tar.zst", "digest": null } ] },
              { "tag_name": "v4.37.9", "published_at": "2026-12-16T00:00:00Z", "draft": true, "assets": [
                  { "name": "lean-4.37.9-linux.tar.zst", "digest": null } ] },
              { "tag_name": "v4.37.0", "published_at": "2026-12-14T21:29:22Z", "assets": [
                  { "name": "lean-4.37.0-linux.tar.zst", "digest": "sha256:00" } ] },
              { "tag_name": "v4.37.1-windows", "published_at": "2026-12-17T00:00:00Z", "assets": [
                  { "name": "lean-4.37.1-windows.tar.zst", "digest": "sha256:00" } ] },
              { "tag_name": "v4.36.0", "published_at": "2026-11-16T15:45:27Z", "assets": [
                  { "name": "lean-4.36.0-linux.tar.zst", "digest": "sha256:00" } ] }
            ]"#,
        );
        assert_eq!(newest_stable(&SPEC, &list).unwrap().tag_name, "v4.37.0");

        let windows_only = releases(
            r#"[
              { "tag_name": "v4.38.0", "published_at": "2026-12-16T00:00:00Z", "assets": [
                  { "name": "lean-4.38.0-windows.tar.zst", "digest": null } ] },
              { "tag_name": "v4.37.0", "published_at": "2026-12-14T21:29:22Z", "assets": [
                  { "name": "lean-4.37.0-darwin_aarch64.tar.zst", "digest": "sha256:00" } ] }
            ]"#,
        );
        assert_eq!(
            newest_stable(&SPEC, &windows_only).unwrap().tag_name,
            "v4.37.0"
        );

        assert!(newest_stable(&SPEC, &[]).is_err());
        let unsupported = releases(r#"[ { "tag_name": "v4.38.0-rc1", "assets": [] } ]"#);
        assert!(newest_stable(&SPEC, &unsupported).is_err());
    }

    #[test]
    fn pins_only_platforms_with_assets() {
        let list = releases(&format!(
            r#"[{{ "tag_name": "v4.37.0", "published_at": "2026-12-14T21:29:22Z", "assets": [
                  {{ "name": "lean-4.37.0-linux.tar.zst", "digest": "sha256:{HEX}" }},
                  {{ "name": "lean-4.37.0-linux_aarch64.tar.zst", "digest": "sha256:{HEX}" }},
                  {{ "name": "lean-4.37.0-linux.zip", "digest": "sha256:{HEX}" }},
                  {{ "name": "lean-4.37.0-windows.tar.zst", "digest": "sha256:{HEX}" }}
                ] }}]"#
        ));
        let entry = pin_asset_digest_release(&SPEC, &list[0], "4.37.0", "2026-12-14").unwrap();
        assert_eq!(entry["version"], "4.37.0");
        assert_eq!(entry["date"], "2026-12-14");
        let platforms = entry["platforms"].as_object().unwrap();
        assert_eq!(
            platforms.keys().map(String::as_str).collect::<Vec<_>>(),
            ["x86_64-linux", "aarch64-linux"]
        );
        let x64 = &platforms["x86_64-linux"];
        assert_eq!(
            x64["url"],
            "https://github.com/leanprover/lean4/releases/download/v4.37.0/lean-4.37.0-linux.tar.zst"
        );
        assert_eq!(x64["hash"], sri::from_hex(HEX).unwrap());

        let no_digest = releases(
            r#"[{ "tag_name": "v4.37.0", "published_at": "2026-12-14T21:29:22Z", "assets": [
              { "name": "lean-4.37.0-linux.tar.zst", "digest": null }
            ] }]"#,
        );
        let err = pin_asset_digest_release(&SPEC, &no_digest[0], "4.37.0", "2026-12-14")
            .unwrap_err()
            .to_string();
        assert!(err.contains("no sha256 digest"), "{err}");

        let windows_only = releases(
            r#"[{ "tag_name": "v4.38.0", "published_at": "2026-12-16T00:00:00Z", "assets": [
              { "name": "lean-4.38.0-windows.tar.zst", "digest": "sha256:00" }
            ] }]"#,
        );
        assert!(pin_asset_digest_release(&SPEC, &windows_only[0], "4.38.0", "2026-12-16").is_err());
    }

    #[test]
    fn a_publish_time_must_carry_a_date() {
        let release = |published_at: Option<&str>| Release {
            tag_name: "v4.37.0".to_string(),
            published_at: published_at.map(str::to_string),
            prerelease: false,
            draft: false,
            assets: Vec::new(),
        };
        assert_eq!(
            published("Lean", &release(Some("2026-12-14T21:29:22Z"))).unwrap(),
            "2026-12-14"
        );
        assert!(published("Lean", &release(None)).is_err());
        assert!(published("Lean", &release(Some("December 2026"))).is_err());
    }
}
