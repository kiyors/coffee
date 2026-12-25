use super::*;

/// One planned action inside a sealed [`Plan`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Action {
    pub id: ActionId,
    pub scope: Scope,
    pub kind: ActionKind,
    pub target: TargetRef,
    pub display: String,
    pub estimate: SizeEstimate,
    pub proof: Proof,
    pub guards: Vec<Guard>,
    pub sink: Sink,
    pub owner: Option<OwnerCommand>,
    pub dependencies: Vec<ActionId>,
    pub timeout: Duration,
}

/// Why a considered candidate was kept out of the plan.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(tag = "reason", rename_all = "kebab-case")]
pub enum ExclusionReason {
    Whitelisted,
    ActiveProcess,
    NotOwned,
    Tracked,
    NestedRepo,
    KeyMaterial,
    Cloud,
    Dataless,
    MountPoint,
    TooYoung,
    TooDeep,
    NoManifest,
    NoLockfile,
    NoInstallRecord,
    UnknownProbe,
    ProtectedPath,
    SystemPath,
    TrashConflict,
    Other { message: String },
}

/// Record of a candidate that discovery considered and kept.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Exclusion {
    pub scope: Scope,
    pub path: PathBuf,
    pub reason: ExclusionReason,
    pub detail: Option<String>,
}

/// Non-fatal caveat attached to a plan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Warning {
    pub scope: Option<Scope>,
    pub code: String,
    pub message: String,
}

/// Execution result of a single planned action.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "kebab-case")]
pub enum Outcome {
    Removed {
        logical: u64,
        allocated: u64,
        files: u64,
        shared_links: u64,
    },
    Trashed {
        logical: u64,
        allocated: u64,
        files: u64,
    },
    Unlinked,
    OwnerCompleted {
        reported_bytes: Option<u64>,
        detail: String,
    },
    Skipped {
        reason: String,
    },
    Failed {
        error: String,
        partial: bool,
    },
    TimedOut {
        partial: bool,
    },
    Cancelled {
        partial: bool,
    },
}

impl Outcome {
    /// Whether this outcome satisfied downstream action dependencies.
    pub const fn succeeded(&self) -> bool {
        matches!(
            self,
            Self::Removed { .. }
                | Self::Trashed { .. }
                | Self::Unlinked
                | Self::OwnerCompleted { .. }
        )
    }
}

/// Immutable, sealed plan produced by discovery and consumed by execution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Plan {
    pub schema_version: u32,
    pub id: PlanId,
    pub command: CommandKind,
    pub scopes: Vec<Scope>,
    pub policy: PolicySnapshot,
    pub actions: Vec<Action>,
    pub exclusions: Vec<Exclusion>,
    pub warnings: Vec<Warning>,
    pub created_at: SystemTime,
}

/// Error returned when sealing or validating a [`Plan`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanError {
    pub message: String,
}

impl PlanError {
    pub(super) fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl fmt::Display for PlanError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for PlanError {}
