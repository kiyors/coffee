use super::*;

/// Unique identifier for a sealed plan.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct PlanId(pub String);

impl PlanId {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for PlanId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Unique identifier for an action inside a plan.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ActionId(pub String);

impl ActionId {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ActionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Top-level command that produced the plan.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CommandKind {
    Clean,
    Purge,
    Uninstall,
}

impl CommandKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Clean => "clean",
            Self::Purge => "purge",
            Self::Uninstall => "uninstall",
        }
    }
}

/// Cleanup scope exercised by an action.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Scope {
    Nix,
    Caches,
    Tmp,
    Clutter,
    Orphans,
    Trash,
    External,
    Purge,
    Uninstall,
}

impl Scope {
    /// Deterministic ordering rank across all cleanup scopes.
    pub const fn order_rank(self) -> u8 {
        match self {
            Self::Nix => 0,
            Self::Caches => 1,
            Self::Tmp => 2,
            Self::Clutter => 3,
            Self::Orphans => 4,
            Self::Trash => 5,
            Self::External => 6,
            Self::Purge => 7,
            Self::Uninstall => 8,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Nix => "nix",
            Self::Caches => "caches",
            Self::Tmp => "tmp",
            Self::Clutter => "clutter",
            Self::Orphans => "orphans",
            Self::Trash => "trash",
            Self::External => "external",
            Self::Purge => "purge",
            Self::Uninstall => "uninstall",
        }
    }
}

/// Kind of operation an action performs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ActionKind {
    Unlink,
    Remove,
    MoveToTrash,
    OwnerCommand,
    ReportOnly,
}

impl ActionKind {
    pub const fn order_rank(self) -> u8 {
        match self {
            Self::Unlink => 0,
            Self::Remove => 1,
            Self::MoveToTrash => 2,
            Self::OwnerCommand => 3,
            Self::ReportOnly => 4,
        }
    }
}
