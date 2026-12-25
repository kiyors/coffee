//! Sealed cleanup plan data model, evidence-bearing proofs/guards, and invariants.
//!
//! A [`Plan`] is built once during discovery, validated and sealed into a
//! deterministic order, and passed unchanged to execution. Execution may only
//! skip or fail actions after revalidation; it never expands the plan.

use crate::accounting::SizeEstimate;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, SystemTime};

/// Current schema version for serialized cleanup plans.
pub const PLAN_SCHEMA_VERSION: u32 = 1;

mod evidence;
mod ids;
mod model;
mod seal;
mod target;
mod validate;

pub use evidence::{DryRunMode, Guard, OutputParser, OwnerCommand, PolicySnapshot, Proof, Sink};
pub use ids::{ActionId, ActionKind, CommandKind, PlanId, Scope};
pub use model::{Action, Exclusion, ExclusionReason, Outcome, Plan, PlanError, Warning};
pub use target::{FileIdentity, TargetKind, TargetRef};

#[doc(hidden)]
pub use validate::action_sort_key;

#[cfg(test)]
mod tests;
