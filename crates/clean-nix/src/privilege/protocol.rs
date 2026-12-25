use super::*;

/// Helper execution mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum HelperMode {
    /// Read-only discovery of policy-filtered candidates; performs zero mutation.
    Plan,
    /// Re-enumerate fixed roots, verify exact expected identities, then unlink
    /// validated symlinks and run requested owner commands.
    Execute,
}

/// Fixed root selectors accepted by the privileged helper.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HelperSelectors {
    pub system: bool,
    pub all_users: bool,
}

/// Versioned request sent to `coffee __nix-helper` on stdin.
///
/// Deliberately contains no path list, profile path, config path, or env map.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HelperRequest {
    pub schema_version: u32,
    pub mode: HelperMode,
    pub policy: NixPolicy,
    pub selectors: HelperSelectors,
    /// Sealed candidate identities expected in `Execute` mode. Must be empty in `Plan` mode.
    #[serde(default)]
    pub expected_identities: Vec<NixLinkIdentity>,
    /// Sealed candidate identities protected by user-side policy (for example the
    /// coffee whitelist). They must still exist unchanged in the helper's freshly
    /// enumerated fixed roots, but are never mutated. Must be empty in `Plan` mode.
    #[serde(default)]
    pub keep_identities: Vec<NixLinkIdentity>,
}

impl HelperRequest {
    /// Build a read-only `plan` request.
    pub fn plan(policy: NixPolicy, selectors: HelperSelectors) -> Self {
        Self {
            schema_version: HELPER_PROTOCOL_VERSION,
            mode: HelperMode::Plan,
            policy,
            selectors,
            expected_identities: Vec::new(),
            keep_identities: Vec::new(),
        }
    }

    /// Build an `execute` request carrying sealed identities from a prior `plan`.
    pub fn execute(
        policy: NixPolicy,
        selectors: HelperSelectors,
        expected_identities: Vec<NixLinkIdentity>,
    ) -> Self {
        Self {
            schema_version: HELPER_PROTOCOL_VERSION,
            mode: HelperMode::Execute,
            policy,
            selectors,
            expected_identities,
            keep_identities: Vec::new(),
        }
    }

    /// Attach user-protected identities that must remain unchanged but must not be
    /// mutated by the helper.
    pub fn with_keep_identities(mut self, keep_identities: Vec<NixLinkIdentity>) -> Self {
        self.keep_identities = keep_identities;
        self
    }

    /// Strictly validate version, policy, selectors, and mode invariants.
    pub fn validate(&self) -> Result<(), String> {
        if self.schema_version != HELPER_PROTOCOL_VERSION {
            return Err(format!(
                "coffee: unsupported __nix-helper schema version {}; expected {HELPER_PROTOCOL_VERSION}",
                self.schema_version
            ));
        }
        self.policy.validate()?;
        if !self.selectors.system && !self.selectors.all_users {
            return Err(
                "coffee: __nix-helper requires at least one fixed root selector (system or all_users)"
                    .into(),
            );
        }
        if self.mode == HelperMode::Plan
            && (!self.expected_identities.is_empty() || !self.keep_identities.is_empty())
        {
            return Err(
                "coffee: __nix-helper plan mode must not receive expected_identities or keep_identities"
                    .into(),
            );
        }
        for id in self
            .expected_identities
            .iter()
            .chain(self.keep_identities.iter())
        {
            if crate::safety::path::validate_relative_components(&id.relative).is_err() {
                return Err(format!(
                    "coffee: __nix-helper identity `{}` must be a strict relative path",
                    id.relative.display()
                ));
            }
            if id.root.as_os_str().is_empty() || !id.root.is_absolute() {
                return Err(format!(
                    "coffee: __nix-helper identity root `{}` must be an absolute root path",
                    id.root.display()
                ));
            }
        }
        // Expected and protected identities must be disjoint and unique; the
        // helper compares their union against re-enumerated candidates.
        let expected_keys: std::collections::BTreeSet<(&Path, &Path, NixLinkKind)> = self
            .expected_identities
            .iter()
            .map(|id| (id.root.as_path(), id.relative.as_path(), id.kind))
            .collect();
        if expected_keys.len() != self.expected_identities.len() {
            return Err(
                "coffee: __nix-helper expected_identities contains duplicate candidates".into(),
            );
        }
        let keep_keys: std::collections::BTreeSet<(&Path, &Path, NixLinkKind)> = self
            .keep_identities
            .iter()
            .map(|id| (id.root.as_path(), id.relative.as_path(), id.kind))
            .collect();
        if keep_keys.len() != self.keep_identities.len() {
            return Err(
                "coffee: __nix-helper keep_identities contains duplicate candidates".into(),
            );
        }
        if expected_keys.intersection(&keep_keys).next().is_some() {
            return Err(
                "coffee: __nix-helper keep_identities must not overlap expected_identities".into(),
            );
        }
        Ok(())
    }
}

/// Top-level outcome status returned by `__nix-helper`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HelperStatus {
    Ok,
    StalePlan,
    Partial,
    Refused,
    Error,
}

impl HelperStatus {
    /// Map helper status to the CLI exit code table in plan section 7.5.
    pub const fn exit_code(self) -> i32 {
        match self {
            Self::Ok => 0,
            Self::StalePlan | Self::Partial => 1,
            Self::Error => 2,
            Self::Refused => 4,
        }
    }
}

/// Typed owner-command kind carried by [`HelperActionOutcome`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum HelperOwnerKind {
    Gc,
    Optimise,
}

/// One action outcome reported by `execute` mode.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HelperActionOutcome {
    pub root: PathBuf,
    pub relative: PathBuf,
    pub kind: Option<NixLinkKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_kind: Option<HelperOwnerKind>,
    pub display: String,
    pub outcome: Outcome,
}

/// Structured JSON response written by `coffee __nix-helper` on stdout.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HelperResponse {
    pub schema_version: u32,
    pub status: HelperStatus,
    pub mode: HelperMode,
    pub candidates: Vec<NixLinkIdentity>,
    /// Policy-filtered proposed actions corresponding to `candidates` (populated
    /// by `plan` mode so the user-side plan can be sealed without reimplementing
    /// proof/guard construction).
    #[serde(default)]
    pub proposed_actions: Vec<Action>,
    pub exclusions: Vec<Exclusion>,
    pub warnings: Vec<Warning>,
    pub outcomes: Vec<HelperActionOutcome>,
    pub gc_planned: bool,
    pub optimise_planned: bool,
    pub error: Option<String>,
}

/// Sidecar metadata needed to execute helper-backed Nix actions from a sealed plan.
#[derive(Debug, Clone)]
pub struct HelperExecutionMeta {
    pub selectors: HelperSelectors,
    pub base_policy: NixPolicy,
    pub expected_identities: Vec<NixLinkIdentity>,
    pub keep_identities: Vec<NixLinkIdentity>,
    pub link_action_ids: BTreeMap<(PathBuf, PathBuf, NixLinkKind), ActionId>,
    pub gc_action_id: Option<ActionId>,
    pub optimise_action_id: Option<ActionId>,
}

impl HelperResponse {
    pub(super) fn error(
        mode: HelperMode,
        status: HelperStatus,
        message: impl Into<String>,
    ) -> Self {
        Self {
            schema_version: HELPER_PROTOCOL_VERSION,
            status,
            mode,
            candidates: Vec::new(),
            proposed_actions: Vec::new(),
            exclusions: Vec::new(),
            warnings: Vec::new(),
            outcomes: Vec::new(),
            gc_planned: false,
            optimise_planned: false,
            error: Some(message.into()),
        }
    }
}

/// Injectable environment for the helper server (production uses fixed constants).
pub struct HelperEnv<'a> {
    pub system_profiles: PathBuf,
    pub per_user_profiles_base: PathBuf,
    pub system_gcroots: PathBuf,
    pub store_root: PathBuf,
    pub nix_program: PathBuf,
    pub nix_store_program: PathBuf,
    pub owner_timeout: Duration,
    pub euid: u32,
    pub now: SystemTime,
    pub runner: &'a dyn OwnerCommandRunner,
    pub cancel: Option<&'a AtomicBool>,
}

impl<'a> HelperEnv<'a> {
    /// Build the production helper environment anchored strictly to fixed Nix paths.
    pub fn production(runner: &'a dyn OwnerCommandRunner, owner_timeout: Duration) -> Self {
        Self {
            system_profiles: PathBuf::from(SYSTEM_PROFILES_DIR),
            per_user_profiles_base: PathBuf::from(PER_USER_PROFILES_DIR),
            system_gcroots: PathBuf::from(SYSTEM_GCROOTS_DIR),
            store_root: PathBuf::from(NIX_STORE_DIR),
            nix_program: PathBuf::from("nix"),
            nix_store_program: PathBuf::from("nix-store"),
            owner_timeout,
            euid: current_uid(),
            now: SystemTime::now(),
            runner,
            cancel: None,
        }
    }
}
