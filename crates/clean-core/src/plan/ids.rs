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
    System,
    Caches,
    Tools,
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
            Self::System => 1,
            Self::Caches => 2,
            Self::Tmp => 3,
            Self::Clutter => 4,
            Self::Orphans => 5,
            Self::Trash => 6,
            Self::External => 7,
            Self::Purge => 8,
            Self::Uninstall => 9,
            Self::Tools => 10,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Nix => "nix",
            Self::System => "system",
            Self::Caches => "caches",
            Self::Tools => "tools",
            Self::Tmp => "tmp",
            Self::Clutter => "clutter",
            Self::Orphans => "orphans",
            Self::Trash => "trash",
            Self::External => "external",
            Self::Purge => "purge",
            Self::Uninstall => "uninstall",
        }
    }

    /// Human-friendly section label used in live progress and compact reports.
    pub const fn display_label(self) -> &'static str {
        match self {
            Self::Nix => "Nix",
            Self::System => "macOS system",
            Self::Caches => "App caches",
            Self::Tools => "Developer tools",
            Self::Tmp => "Temporary files",
            Self::Clutter => "Project clutter",
            Self::Orphans => "App leftovers",
            Self::Trash => "Trash",
            Self::External => "External volume",
            Self::Purge => "Project artifacts",
            Self::Uninstall => "Applications",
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
