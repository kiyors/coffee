//! Per-target manifest and `node_modules` workspace proof rules (plan sections 7.3 and 9.2).

use crate::guards::system_time_to_ns;
use crate::registry::{ProofKind, PurgeTargetEntry};
use clean::plan::ExclusionReason;
use std::fs;
use std::path::{Path, PathBuf};

/// Evidence produced when a candidate satisfies its target's manifest/context proof.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManifestProof {
    pub manager: String,
    pub manifest: PathBuf,
    pub lockfile: PathBuf,
    pub record: PathBuf,
    /// For `node_modules`, the mtime (ns) of the verified install record file.
    pub install_record_mtime_ns: Option<i128>,
    /// For `node_modules`, the owning workspace root path.
    pub workspace_root: Option<PathBuf>,
    /// Extra detail recorded in `Guard::TargetSpecific`.
    pub note: Option<String>,
}

/// Reason a candidate failed manifest/context proof.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProofFailure {
    pub reason: ExclusionReason,
    pub detail: String,
}

impl ProofFailure {
    pub(super) fn no_manifest(detail: impl Into<String>) -> Self {
        Self {
            reason: ExclusionReason::NoManifest,
            detail: detail.into(),
        }
    }

    pub(super) fn no_lockfile(detail: impl Into<String>) -> Self {
        Self {
            reason: ExclusionReason::NoLockfile,
            detail: detail.into(),
        }
    }

    pub(super) fn no_record(detail: impl Into<String>) -> Self {
        Self {
            reason: ExclusionReason::NoInstallRecord,
            detail: detail.into(),
        }
    }
}

/// Verify the manifest/context proof for `candidate` according to `entry.proof_kind`.
///
/// `scan_root` bounds ancestor workspace resolution so coffee never escapes the configured root.
pub fn prove_target(
    entry: &PurgeTargetEntry,
    candidate: &Path,
    scan_root: &Path,
) -> Result<ManifestProof, ProofFailure> {
    let Some(project) = candidate.parent() else {
        return Err(ProofFailure::no_manifest(
            "candidate has no parent directory",
        ));
    };

    match entry.proof_kind {
        ProofKind::NodeModules => prove_node_modules(candidate, project, scan_root),
        ProofKind::CargoOrMavenTarget => prove_cargo_or_maven(project),
        ProofKind::PythonVenv => prove_python_venv(candidate, project),
        ProofKind::PythonCache => prove_python_cache(entry.name, project),
        ProofKind::Gradle => prove_gradle(project),
        ProofKind::Terragrunt => prove_terragrunt(project),
        ProofKind::JsFramework => prove_js_framework(entry.name, project),
        ProofKind::DartTool => prove_any_file(project, "dart", &["pubspec.yaml"]),
        ProofKind::Zig => prove_any_file(project, "zig", &["build.zig", "build.zig.zon"]),
        ProofKind::Coverage => prove_coverage(project),
        ProofKind::XcodeDerivedData => prove_xcode_derived_data(project),
        ProofKind::CocoaPods => prove_any_file(project, "cocoapods", &["Podfile"]),
        ProofKind::ReactNativeOrExpo => prove_rn_or_expo(entry.name, project),
        ProofKind::SwiftPmBuild => prove_swiftpm_build(candidate, project),
        ProofKind::Vendor => prove_vendor(project),
        ProofKind::DotNetOrUnity => prove_dotnet_or_unity(project),
        ProofKind::BuildOrDist => prove_build_or_dist(entry.name, project),
        ProofKind::Deferred => Err(ProofFailure {
            reason: ExclusionReason::ProtectedPath,
            detail: format!("target `{}` is deferred", entry.name),
        }),
    }
}

/// Lockfile <-> install record pairs for supported Node package managers.
mod node_modules;
mod projects;

use node_modules::prove_node_modules;
pub(crate) use projects::SWIFT_OUTPUTS;
use projects::{
    prove_any_file, prove_build_or_dist, prove_cargo_or_maven, prove_coverage,
    prove_dotnet_or_unity, prove_gradle, prove_js_framework, prove_python_cache, prove_python_venv,
    prove_rn_or_expo, prove_swiftpm_build, prove_terragrunt, prove_vendor,
    prove_xcode_derived_data,
};
