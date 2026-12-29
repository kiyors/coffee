use super::*;

/// Evidence explaining why a target is eligible for its action.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "proof", rename_all = "kebab-case")]
pub enum Proof {
    TrashEntry {
        contents: PathBuf,
    },
    GitIgnored {
        repo_root: PathBuf,
        relative_path: PathBuf,
    },
    ManifestRecord {
        manager: String,
        manifest: PathBuf,
        lockfile: PathBuf,
        record: PathBuf,
    },
    CachePath {
        target_id: String,
        canonical_path: PathBuf,
    },
    OwnerAbsent {
        bundle_id: String,
        inventory_snapshot_id: String,
        checked_sources: Vec<String>,
    },
    DanglingLink {
        link_target: PathBuf,
    },
    NixGeneration {
        profile: PathBuf,
        generation: u64,
        selected_generation: u64,
        retention_reason: String,
    },
    OwnerCommand {
        command_id: String,
        declared_roots: Vec<PathBuf>,
        dry_run_supported: bool,
    },
    ReportOnly {
        note: String,
    },
}

/// Evidence-bearing record of a safety guard that passed for an action.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "guard", rename_all = "kebab-case")]
pub enum Guard {
    Executable {
        identity: FileIdentity,
    },
    SharedInodes {
        original: SizeEstimate,
        // (device, inode, logical bytes, allocated bytes)
        entries: Vec<(u64, u64, u64, u64)>,
    },
    NotWhitelisted {
        config_fingerprint: String,
    },
    OwnedByUser {
        uid: u32,
    },
    NoProcessHolder {
        snapshot_id: String,
    },
    NoTrackedContent {
        repo_root: PathBuf,
    },
    NoNestedRepo {
        scanned_entries: u64,
    },
    NoKeyMaterial {
        scanned_entries: u64,
    },
    NotCloud {
        root: PathBuf,
    },
    NotDataless {
        checked_entries: u64,
    },
    SameFilesystem {
        dev: u64,
    },
    Age {
        min_age_secs: u64,
        observed_age_secs: u64,
    },
    Depth {
        max_depth: usize,
        observed_depth: usize,
    },
    NotSystemPath {
        lexical_path: PathBuf,
        physical_path: PathBuf,
        denylist_version: u32,
    },
    NotTrash {
        path: PathBuf,
    },
    TargetSpecific {
        name: String,
        evidence: String,
    },
}

/// Deletion or reporting sink executed for an action.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "sink", rename_all = "kebab-case")]
pub enum Sink {
    DirectDelete,
    Trash,
    NixUnlink,
    OwnerCommand { program: PathBuf },
    ReportOnly,
}

/// How an owner command supports dry-run previews.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "kebab-case")]
pub enum DryRunMode {
    Flag { flag: String },
    Subcommand { subcommand: String },
    Unsupported,
}

/// How coffee parses machine-readable output from an owner command.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "parser", rename_all = "kebab-case")]
pub enum OutputParser {
    None,
    JsonField { field: String },
    NixStoreGc,
    BrewCask,
}

/// Narrow contract for an external program that owns state coffee must not edit directly.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwnerCommand {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub dry_run: Option<DryRunMode>,
    pub roots: Vec<PathBuf>,
    pub expected_effect: String,
    pub timeout: Duration,
    pub parse: OutputParser,
    pub requires_root: bool,
}

/// Policy values captured when a plan was created so execution can detect drift.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PolicySnapshot {
    pub config_fingerprint: String,
    pub config_version: u32,
    pub dry_run: bool,
    pub permanent: bool,
    pub allow_cloud: bool,
    pub min_age_secs: Option<u64>,
    pub max_depth: Option<usize>,
    pub keep_generations: Option<u32>,
    pub keep_since_secs: Option<u64>,
}
