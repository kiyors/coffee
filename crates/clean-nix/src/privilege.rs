//! Privilege boundary and versioned JSON protocol for the hidden `__nix-helper`
//! command (plan section 8.5).
//!
//! Security invariants:
//! - Accepts only a versioned JSON request with `mode` (`plan` or `execute`),
//!   retention `policy`, fixed root `selectors` (`system`, `all_users`), and
//!   (in `execute` mode only) `expected_identities` from the sealed plan.
//! - Uses `#[serde(deny_unknown_fields)]`: rejects arbitrary delete paths,
//!   profile paths, user config paths, env overrides, and `--delete-current`.
//! - Never reads coffee config or Mole config.
//! - Re-enumerates only fixed allowed roots itself (`/nix/var/nix/profiles`,
//!   `/nix/var/nix/gcroots`, and with `all_users` direct subdirs of
//!   `/nix/var/nix/profiles/per-user/*`). Never scans arbitrary home directories.
//! - `execute` compares the full sealed identity set against freshly enumerated
//!   candidates; any mismatch returns `stale_plan` with zero mutation.
//! - User-side client refuses executables that are not root-owned regular files
//!   or that are group/world-writable before invoking `sudo` with an absolute path.
//! - Never handles sudo passwords; `--yes` never bypasses sudo.

use crate::nix::runner::{
    reduced_nix_env, CommandSpec, OwnerCommandRunner, SystemCommandRunner, DEFAULT_OWNER_TIMEOUT,
};
use crate::nix::{open_child_dir_no_follow, read_dir_entries_fd};
use crate::plan::{Action, ActionId, Exclusion, ExclusionReason, Outcome, Warning};
use crate::safety::deny::Denylist;
use crate::safety::path::{capture_identity, current_uid, open_root_no_follow};
use crate::safety::whitelist::Whitelist;
use crate::scope::{
    build_gc_action, build_optimise_action, execute_nix_owner_command, execute_nix_unlink,
    DiscoveryAccumulator, NixLinkIdentity, NixLinkKind, NixPolicy, NIX_STORE_DIR,
    PER_USER_PROFILES_DIR, SYSTEM_GCROOTS_DIR, SYSTEM_PROFILES_DIR,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::io::{self, Read, Write};
use std::os::fd::AsFd;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, SystemTime};

/// Current protocol schema version for `__nix-helper` JSON messages.
pub const HELPER_PROTOCOL_VERSION: u32 = 1;

/// Hidden subcommand name invoked by `sudo`.
pub const HELPER_SUBCOMMAND: &str = "__nix-helper";

/// Default sudo binary path.
pub const SUDO_PROGRAM: &str = "/usr/bin/sudo";

/// Maximum accepted `__nix-helper` response size on stdout (8 MiB).
pub const MAX_HELPER_RESPONSE_BYTES: usize = 8 * 1024 * 1024;

/// Resolve the host's setuid `sudo` binary path (preferring NixOS's wrapper).
pub fn resolve_sudo_program() -> PathBuf {
    for candidate in ["/run/wrappers/bin/sudo", SUDO_PROGRAM] {
        let p = Path::new(candidate);
        if p.is_file() {
            return p.to_path_buf();
        }
    }
    PathBuf::from(SUDO_PROGRAM)
}

mod client;
mod handler;
mod protocol;

pub use client::*;
pub use handler::*;
pub use protocol::*;

#[cfg(test)]
mod tests;
