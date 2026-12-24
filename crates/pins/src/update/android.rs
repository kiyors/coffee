//! `update android`: pin Android SDK archives from Google's official
//! `repository2-3.xml` index into `data/android/android.json`.
//!
//! Google's XML index publishes SHA-1 checksums and ships x86_64-only Linux
//! binaries for `cmdline-tools`, `platform-tools`, and `build-tools`, plus
//! macOS arm64/universal builds (`x86_64-linux` and `aarch64-darwin`).
//! `aarch64-linux` has no upstream host binaries in `repository2-3.xml` and is
//! rejected at evaluation time in `lib/android/sdk.nix`.
//!
//! Parsing uses a narrow pure-Rust `<remotePackage>` scanner so the workspace
//! stays free of an extra XML dependency.

use std::collections::BTreeSet;
use std::path::Path;

use anyhow::{bail, Context, Result};
use indexmap::IndexMap;
use serde::Serialize;
use serde_json::Value;

use super::{json, Fetch, Plan};
use crate::http::Http;
use crate::source::{self, Source};
use crate::sri;

pub(crate) const REPO_XML: &str = "https://dl.google.com/android/repository/repository2-3.xml";
pub(crate) const DL_BASE: &str = "https://dl.google.com/android/repository";
const DATA_PATH: &str = "data/android/android.json";

/// The Nix systems Google publishes native Android SDK host binaries for.
/// (Subset of `lib/common/systems.nix`, matching `blaze`'s pattern.)
pub(crate) const PLATFORMS: [(&str, &str); 2] =
    [("x86_64-linux", "linux"), ("aarch64-darwin", "macosx")];

const BUILD_TOOL_MAJORS: usize = 2;
const PLATFORM_APIS: usize = 3;

#[derive(Debug, Clone)]
struct RemotePackage {
    path: String,
    revision: String,
    archives: Vec<Archive>,
}

#[derive(Debug, Clone)]
struct Archive {
    host_os: Option<String>,
    host_arch: Option<String>,
    url: String,
    checksum_type: String,
    checksum: String,
}

#[derive(Debug, Serialize)]
struct AndroidPins {
    #[serde(rename = "cmdlineTools")]
    cmdline_tools: PlatformedPin,
    #[serde(rename = "platformTools")]
    platform_tools: PlatformedPin,
    #[serde(rename = "buildTools")]
    build_tools: IndexMap<String, PlatformedPin>,
    platforms: IndexMap<String, UniversalPin>,
}

#[derive(Debug, Serialize)]
struct PlatformedPin {
    version: String,
    platforms: IndexMap<String, Source>,
}

#[derive(Debug, Serialize)]
struct UniversalPin {
    version: String,
    url: String,
    hash: String,
}

fn tag_text<'a>(block: &'a str, tag: &str) -> Option<&'a str> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let start = block.find(&open)? + open.len();
    let end = block[start..].find(&close)?;
    Some(block[start..start + end].trim())
}

fn attr_value<'a>(open_tag: &'a str, name: &str) -> Option<&'a str> {
    let needle = format!("{name}=\"");
    let start = open_tag.find(&needle)? + needle.len();
    let end = open_tag[start..].find('"')?;
    Some(&open_tag[start..start + end])
}

fn parse_revision(block: &str) -> String {
    let Some(rev) = tag_text(block, "revision") else {
        return String::new();
    };
    let mut parts = Vec::new();
    for key in ["major", "minor", "micro"] {
        if let Some(value) = tag_text(rev, key) {
            parts.push(value);
        }
    }
    parts.join(".")
}

fn parse_checksum(complete: &str) -> Option<(String, String)> {
    let marker = "<checksum";
    let start = complete.find(marker)?;
    let rest = &complete[start..];
    let gt = rest.find('>')?;
    let open_tag = &rest[..gt];
    let ctype = attr_value(open_tag, "type")?.to_string();
    let after = &rest[gt + 1..];
    let end = after.find("</checksum>")?;
    Some((ctype, after[..end].trim().to_string()))
}

fn parse_archives(pkg_block: &str) -> Vec<Archive> {
    let mut out = Vec::new();
    let mut rest = pkg_block;
    while let Some(start) = rest.find("<archive>") {
        let after_start = &rest[start + "<archive>".len()..];
        let Some(end) = after_start.find("</archive>") else {
            break;
        };
        let block = &after_start[..end];
        rest = &after_start[end + "</archive>".len()..];

        let Some(complete) = tag_text(block, "complete") else {
            continue;
        };
        let Some(url) = tag_text(complete, "url") else {
            continue;
        };
        let Some((checksum_type, checksum)) = parse_checksum(complete) else {
            continue;
        };
        out.push(Archive {
            host_os: tag_text(block, "host-os").map(str::to_owned),
            host_arch: tag_text(block, "host-arch").map(str::to_owned),
            url: url.to_string(),
            checksum_type,
            checksum,
        });
    }
    out
}

fn parse_repo_xml(xml: &str) -> Vec<RemotePackage> {
    let mut packages = Vec::new();
    let mut rest = xml;
    while let Some(start) = rest.find("<remotePackage ") {
        let after_open = &rest[start..];
        let Some(gt) = after_open.find('>') else {
            break;
        };
        let open_tag = &after_open[..gt];
        let body_start = &after_open[gt + 1..];
        let Some(end) = body_start.find("</remotePackage>") else {
            break;
        };
        let body = &body_start[..end];
        rest = &body_start[end + "</remotePackage>".len()..];

        let Some(path) = attr_value(open_tag, "path") else {
            continue;
        };
        // Skip obsolete packages.
        if open_tag.contains("obsolete=\"true\"") {
            continue;
        }
        packages.push(RemotePackage {
            path: path.to_string(),
            revision: parse_revision(body),
            archives: parse_archives(body),
        });
    }
    packages
}

fn archive_for<'a>(pkg: &'a RemotePackage, system: &str, host_os: &str) -> Option<&'a Archive> {
    // Prefer an architecture-specific archive when present (cmdline-tools has
    // mac_arm64 vs mac_x86_64); otherwise take the OS-wide archive.
    let wanted_arch = match system {
        "aarch64-darwin" => Some("aarch64"),
        _ => None,
    };
    if let Some(arch) = wanted_arch {
        if let Some(found) = pkg
            .archives
            .iter()
            .find(|a| a.host_os.as_deref() == Some(host_os) && a.host_arch.as_deref() == Some(arch))
        {
            return Some(found);
        }
    }
    pkg.archives
        .iter()
        .find(|a| a.host_os.as_deref() == Some(host_os) && a.host_arch.is_none())
}

fn archive_source(archive: &Archive, label: &str) -> Result<Source> {
    if archive.checksum_type != "sha1" {
        bail!(
            "coffee: {label} uses unsupported checksum type {:?}; expected sha1",
            archive.checksum_type
        );
    }
    let hash = sri::sha1_from_hex(&archive.checksum)
        .with_context(|| format!("{label} has a bad sha1 checksum"))?;
    Ok(Source {
        url: format!("{DL_BASE}/{}", archive.url),
        hash,
    })
}

fn version_key(version: &str) -> Vec<u32> {
    version
        .split('.')
        .map(|part| part.parse().unwrap_or(0))
        .collect()
}

fn newest_package<'a>(packages: &'a [RemotePackage], path: &str) -> Result<&'a RemotePackage> {
    packages
        .iter()
        .filter(|pkg| pkg.path == path)
        .max_by(|a, b| version_key(&a.revision).cmp(&version_key(&b.revision)))
        .with_context(|| format!("repository2-3.xml has no {path}"))
}

fn platformed_pin(pkg: &RemotePackage, label: &str) -> Result<PlatformedPin> {
    let mut platforms = IndexMap::new();
    for &(system, host_os) in &PLATFORMS {
        let archive = archive_for(pkg, system, host_os)
            .with_context(|| format!("{label} ({}) has no {host_os} archive", pkg.path))?;
        platforms.insert(system.to_string(), archive_source(archive, label)?);
    }
    Ok(PlatformedPin {
        version: pkg.revision.clone(),
        platforms,
    })
}

fn build_pins(packages: &[RemotePackage]) -> Result<AndroidPins> {
    let cmdline_tools = platformed_pin(
        newest_package(packages, "cmdline-tools;latest")?,
        "cmdline-tools",
    )?;
    let platform_tools = platformed_pin(
        newest_package(packages, "platform-tools")?,
        "platform-tools",
    )?;
    println!("android cmdline-tools: {}", cmdline_tools.version);
    println!("android platform-tools: {}", platform_tools.version);

    // Keep every stable (non-RC) build-tools release of the newest 2 majors so
    // projects pinning e.g. `36.0.0` alongside `36.1.0` and `37.0.0` resolve.
    let mut stable_bts: Vec<(&str, &RemotePackage)> = packages
        .iter()
        .filter_map(|pkg| {
            let ver = pkg.path.strip_prefix("build-tools;")?;
            if ver.contains('-')
                || !ver
                    .split('.')
                    .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
            {
                return None;
            }
            Some((ver, pkg))
        })
        .collect();
    let bt_majors: BTreeSet<u32> = stable_bts
        .iter()
        .filter_map(|(ver, _)| ver.split('.').next()?.parse().ok())
        .collect();
    let kept_bt_majors: BTreeSet<u32> = bt_majors
        .into_iter()
        .rev()
        .take(BUILD_TOOL_MAJORS)
        .collect();
    stable_bts.sort_by_key(|a| version_key(a.0));

    let mut build_tools = IndexMap::new();
    for (ver, pkg) in stable_bts {
        let major: u32 = ver.split('.').next().unwrap().parse().unwrap_or(0);
        if !kept_bt_majors.contains(&major) {
            continue;
        }
        let pin = platformed_pin(pkg, &format!("build-tools;{ver}"))?;
        println!("android build-tools: {ver}");
        build_tools.insert(ver.to_string(), pin);
    }

    // Keep the newest numeric stable Android API levels (e.g. 34, 35, 36).
    let mut api_pkgs: Vec<(u32, &RemotePackage)> = packages
        .iter()
        .filter_map(|pkg| {
            let api = pkg.path.strip_prefix("platforms;android-")?;
            if !api.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            Some((api.parse().ok()?, pkg))
        })
        .collect();
    let apis: BTreeSet<u32> = api_pkgs.iter().map(|(api, _)| *api).collect();
    let kept_apis: BTreeSet<u32> = apis.into_iter().rev().take(PLATFORM_APIS).collect();
    api_pkgs.sort_by_key(|(api, _)| *api);

    let mut platforms = IndexMap::new();
    for api in kept_apis {
        let pkg = api_pkgs
            .iter()
            .filter(|(a, _)| *a == api)
            .map(|(_, p)| *p)
            .max_by(|a, b| version_key(&a.revision).cmp(&version_key(&b.revision)))
            .with_context(|| format!("repository2-3.xml has no platforms;android-{api}"))?;
        let archive = pkg
            .archives
            .iter()
            .find(|a| a.host_os.is_none())
            .or_else(|| pkg.archives.first())
            .with_context(|| format!("platforms;android-{api} has no archive"))?;
        let src = archive_source(archive, &format!("platforms;android-{api}"))?;
        println!("android platform: {api} (r{})", pkg.revision);
        platforms.insert(
            api.to_string(),
            UniversalPin {
                version: pkg.revision.clone(),
                url: src.url,
                hash: src.hash,
            },
        );
    }

    Ok(AndroidPins {
        cmdline_tools,
        platform_tools,
        build_tools,
        platforms,
    })
}

pub(crate) fn plan(http: &Http, root: &Path) -> Result<Plan> {
    let body = http.get(REPO_XML)?;
    let xml = std::str::from_utf8(&body).context("repository2-3.xml is not UTF-8")?;
    let packages = parse_repo_xml(xml);
    let pins = build_pins(&packages)?;
    Ok(vec![(root.join(DATA_PATH), json(&pins)?)])
}

fn verify_platformed(
    label: &str,
    pinned: &Value,
    packages: &[RemotePackage],
    path: &str,
    failures: &mut Vec<String>,
) {
    let version = pinned.get("version").and_then(Value::as_str).unwrap_or("");
    let Some(pkg) = packages
        .iter()
        .find(|p| p.path == path && p.revision == version)
    else {
        failures.push(format!(
            "android {label}: upstream has no {path} r{version}"
        ));
        return;
    };
    for &(system, host_os) in &PLATFORMS {
        let Some(archive) = archive_for(pkg, system, host_os) else {
            failures.push(format!(
                "android {label} {system}: missing {host_os} archive"
            ));
            continue;
        };
        let expected = match archive_source(archive, label) {
            Ok(src) => src,
            Err(err) => {
                failures.push(format!("android {label} {system}: {err:#}"));
                continue;
            }
        };
        match source::platform_hash(pinned, system) {
            Ok(hash) if hash == expected.hash => {}
            Ok(hash) => failures.push(format!(
                "android {label} {system}: pinned {hash}, upstream serves {}",
                expected.hash
            )),
            Err(err) => failures.push(format!("android {label} {system}: {err:#}")),
        }
        let url = source::pinned_url(pinned, system);
        if url != expected.url {
            failures.push(format!(
                "android {label} {system}: pinned {url}, upstream serves {}",
                expected.url
            ));
        }
    }
}

pub(crate) fn verify<F: Fetch>(http: &F, root: &Path) -> Result<()> {
    let pins = source::read_json(root, DATA_PATH)?;
    let body = http.get(REPO_XML)?;
    let xml = std::str::from_utf8(&body).context("repository2-3.xml is not UTF-8")?;
    let packages = parse_repo_xml(xml);
    let mut failures = Vec::new();

    if let Some(ct) = pins.get("cmdlineTools") {
        verify_platformed(
            "cmdlineTools",
            ct,
            &packages,
            "cmdline-tools;latest",
            &mut failures,
        );
    } else {
        failures.push("android: missing cmdlineTools".to_string());
    }
    if let Some(pt) = pins.get("platformTools") {
        verify_platformed(
            "platformTools",
            pt,
            &packages,
            "platform-tools",
            &mut failures,
        );
    } else {
        failures.push("android: missing platformTools".to_string());
    }
    if let Some(bts) = pins.get("buildTools").and_then(Value::as_object) {
        for (ver, bt) in bts {
            verify_platformed(
                &format!("buildTools.{ver}"),
                bt,
                &packages,
                &format!("build-tools;{ver}"),
                &mut failures,
            );
        }
    } else {
        failures.push("android: missing buildTools".to_string());
    }
    if let Some(pls) = pins.get("platforms").and_then(Value::as_object) {
        for (api, pl) in pls {
            let path = format!("platforms;android-{api}");
            let version = pl.get("version").and_then(Value::as_str).unwrap_or("");
            let Some(pkg) = packages
                .iter()
                .find(|p| p.path == path && p.revision == version)
            else {
                failures.push(format!(
                    "android platforms.{api}: upstream has no {path} r{version}"
                ));
                continue;
            };
            let Some(archive) = pkg
                .archives
                .iter()
                .find(|a| a.host_os.is_none())
                .or_else(|| pkg.archives.first())
            else {
                failures.push(format!("android platforms.{api}: no archive"));
                continue;
            };
            let expected = match archive_source(archive, &path) {
                Ok(src) => src,
                Err(err) => {
                    failures.push(format!("android platforms.{api}: {err:#}"));
                    continue;
                }
            };
            let pinned_hash = pl.get("hash").and_then(Value::as_str).unwrap_or("");
            if pinned_hash != expected.hash {
                failures.push(format!(
                    "android platforms.{api}: pinned {pinned_hash}, upstream serves {}",
                    expected.hash
                ));
            }
            let pinned_url = pl.get("url").and_then(Value::as_str).unwrap_or("");
            if pinned_url != expected.url {
                failures.push(format!(
                    "android platforms.{api}: pinned {pinned_url}, upstream serves {}",
                    expected.url
                ));
            }
        }
    } else {
        failures.push("android: missing platforms".to_string());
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

    const SAMPLE_XML: &str = r#"
<sdk:sdk-repository>
  <remotePackage path="cmdline-tools;latest">
    <revision><major>21</major><minor>0</minor></revision>
    <archives>
      <archive>
        <complete><checksum type="sha1">004febf4fc1c08a429c3a8bb9811ce5b48c69652</checksum><url>cmdline-linux.zip</url></complete>
        <host-os>linux</host-os>
      </archive>
      <archive>
        <complete><checksum type="sha1">cb496b3939f2e07eb999cf766d5201641c485d2f</checksum><url>cmdline-mac-x64.zip</url></complete>
        <host-os>macosx</host-os><host-arch>x64</host-arch>
      </archive>
      <archive>
        <complete><checksum type="sha1">5b48dd166df0f8c1fd468a2420f1b763df069a9c</checksum><url>cmdline-mac-arm64.zip</url></complete>
        <host-os>macosx</host-os><host-arch>aarch64</host-arch>
      </archive>
    </archives>
  </remotePackage>
  <remotePackage path="platform-tools">
    <revision><major>37</major><minor>0</minor><micro>4</micro></revision>
    <archives>
      <archive>
        <complete><checksum type="sha1">ea47cb02c83c6194957d618fe62c3d68bccd7f38</checksum><url>pt-linux.zip</url></complete>
        <host-os>linux</host-os>
      </archive>
      <archive>
        <complete><checksum type="sha1">d3a7b6bec229a1f6d4a820ca5b22eefbafdeb08f</checksum><url>pt-darwin.zip</url></complete>
        <host-os>macosx</host-os>
      </archive>
    </archives>
  </remotePackage>
  <remotePackage path="build-tools;36.0.0">
    <revision><major>36</major><minor>0</minor><micro>0</micro></revision>
    <archives>
      <archive>
        <complete><checksum type="sha1">b0b6376977657e8ad9b969bacf4093601da2c6fb</checksum><url>bt-36-linux.zip</url></complete>
        <host-os>linux</host-os>
      </archive>
      <archive>
        <complete><checksum type="sha1">199ae0047ee61e842f8ee0c6d3918e44fb9a1f83</checksum><url>bt-36-mac.zip</url></complete>
        <host-os>macosx</host-os>
      </archive>
    </archives>
  </remotePackage>
  <remotePackage path="build-tools;38.0.0-rc1">
    <revision><major>38</major><minor>0</minor><micro>0</micro></revision>
    <archives></archives>
  </remotePackage>
  <remotePackage path="platforms;android-36">
    <revision><major>2</major></revision>
    <archives>
      <archive>
        <complete><checksum type="sha1">2c1a80dd4d9f7d0e6dd336ec603d9b5c55a6f576</checksum><url>platform-36_r02.zip</url></complete>
      </archive>
    </archives>
  </remotePackage>
</sdk:sdk-repository>
"#;

    #[test]
    fn parses_android_xml_and_prefers_arm64_on_darwin() {
        let packages = parse_repo_xml(SAMPLE_XML);
        let pins = build_pins(&packages).unwrap();
        assert_eq!(
            pins.cmdline_tools.platforms["aarch64-darwin"].url,
            format!("{DL_BASE}/cmdline-mac-arm64.zip")
        );
        assert_eq!(
            pins.cmdline_tools.platforms["x86_64-linux"].url,
            format!("{DL_BASE}/cmdline-linux.zip")
        );
        assert!(pins.build_tools.contains_key("36.0.0"));
        assert!(!pins.build_tools.contains_key("38.0.0-rc1"));
        assert_eq!(
            pins.platforms["36"].hash,
            "sha1-LBqA3U2ffQ5t0zbsYD2bXFWm9XY="
        );
    }
}
