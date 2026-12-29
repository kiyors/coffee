//! Compiled 34-target purge vocabulary plus 8 explicitly deferred names (plan section 7.3).
//!
//! Includes 34 enabled names; plan section 7.3 additionally
//! records 8 deferred names that must never be discovered as generic targets and
//! must fail with a `coffee:` error if requested via `--target`.
//! Total registry entries: 42 (34 enabled + 8 deferred).

use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fmt;

/// Count of enabled purge target names in the registry.
pub const ENABLED_TARGET_COUNT: usize = 34;

/// Count of deferred purge target names in the registry.
pub const DEFERRED_TARGET_COUNT: usize = 8;

/// Total entries in [`PURGE_TARGETS`] (34 enabled + 8 deferred).
pub const TOTAL_TARGET_COUNT: usize = ENABLED_TARGET_COUNT + DEFERRED_TARGET_COUNT;

/// Eligibility status of a purge target entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TargetStatus {
    Enabled,
    Deferred,
}

impl TargetStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Enabled => "enabled",
            Self::Deferred => "deferred",
        }
    }
}

/// Logical family used to select the manifest/context proof rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ProofKind {
    NodeModules,
    CargoOrMavenTarget,
    PythonVenv,
    PythonCache,
    Gradle,
    Terragrunt,
    JsFramework,
    DartTool,
    Zig,
    Coverage,
    XcodeDerivedData,
    CocoaPods,
    ReactNativeOrExpo,
    SwiftPmBuild,
    Vendor,
    DotNetOrUnity,
    BuildOrDist,
    Deferred,
}

/// One compiled entry in the project-purge target registry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PurgeTargetEntry {
    pub name: &'static str,
    pub status: TargetStatus,
    pub proof_kind: ProofKind,
    pub proof_summary: &'static str,
    pub non_targets: &'static [&'static str],
}

mod table;

pub use table::PURGE_TARGETS;

/// Serializable view of a registry entry for `--list-targets` output.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TargetInfo {
    pub name: String,
    pub status: TargetStatus,
    pub proof_summary: String,
    pub non_targets: Vec<String>,
}

impl From<&PurgeTargetEntry> for TargetInfo {
    fn from(entry: &PurgeTargetEntry) -> Self {
        Self {
            name: entry.name.to_string(),
            status: entry.status,
            proof_summary: entry.proof_summary.to_string(),
            non_targets: entry.non_targets.iter().map(|s| (*s).to_string()).collect(),
        }
    }
}

/// Look up a registry entry by exact target basename.
pub fn lookup_target(name: &str) -> Option<&'static PurgeTargetEntry> {
    PURGE_TARGETS.iter().find(|entry| entry.name == name)
}

/// Return all enabled registry entries in canonical order.
pub fn enabled_targets() -> impl Iterator<Item = &'static PurgeTargetEntry> {
    PURGE_TARGETS
        .iter()
        .filter(|entry| entry.status == TargetStatus::Enabled)
}

/// Return all deferred registry entries in canonical order.
pub fn deferred_targets() -> impl Iterator<Item = &'static PurgeTargetEntry> {
    PURGE_TARGETS
        .iter()
        .filter(|entry| entry.status == TargetStatus::Deferred)
}

/// Return serializable registry info for all entries (used by `--list-targets`).
pub fn list_targets_info() -> Vec<TargetInfo> {
    PURGE_TARGETS.iter().map(TargetInfo::from).collect()
}

/// Render `--list-targets` output without touching the filesystem.
pub fn format_targets_table(json: bool) -> Result<String, String> {
    format_targets_table_styled(json, false)
}

/// Render `--list-targets` output, optionally applying ANSI colors to human output.
pub fn format_targets_table_styled(json: bool, use_color: bool) -> Result<String, String> {
    if json {
        let info = list_targets_info();
        return serde_json::to_string_pretty(&info)
            .map_err(|err| format!("coffee: failed to serialize target registry: {err}"));
    }

    let pal = ui::Palette::new(use_color);
    let mut out = String::new();
    for entry in PURGE_TARGETS {
        let name = ui::text::pad_to_width(entry.name, 22);
        let name_styled = if entry.status == TargetStatus::Enabled {
            pal.bold(&name)
        } else {
            pal.dim(&name)
        };
        let status_padded = ui::text::pad_to_width(entry.status.as_str(), 9);
        let status_styled = match entry.status {
            TargetStatus::Enabled => pal.green(&status_padded),
            TargetStatus::Deferred => pal.yellow(&status_padded),
        };
        let summary = if entry.status == TargetStatus::Deferred {
            pal.dim(entry.proof_summary)
        } else {
            entry.proof_summary.to_owned()
        };
        out.push_str(&format!("{name_styled} {status_styled} {summary}\n"));
    }
    Ok(out)
}

/// Validate `--target` selections and return the effective enabled target set.
///
/// An empty `requested` slice enables every `Enabled` target in the registry.
/// Unknown or `Deferred` target names fail with an actionable `coffee:` error.
pub fn resolve_target_filter(requested: &[String]) -> Result<BTreeSet<&'static str>, String> {
    if requested.is_empty() {
        return Ok(enabled_targets().map(|e| e.name).collect());
    }

    let mut selected = BTreeSet::new();
    for raw in requested {
        let name = raw.trim();
        let Some(entry) = lookup_target(name) else {
            return Err(format!(
                "coffee: unknown purge target `{raw}`; run `coffee purge --list-targets` to see valid targets"
            ));
        };
        if entry.status == TargetStatus::Deferred {
            return Err(format!(
                "coffee: purge target `{}` is deferred and cannot be selected yet: {}",
                entry.name, entry.proof_summary
            ));
        }
        selected.insert(entry.name);
    }
    Ok(selected)
}

impl fmt::Display for TargetStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}
