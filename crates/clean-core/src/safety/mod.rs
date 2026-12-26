//! Safety primitives for fd-relative traversal, denylist protection, whitelist matching, and process probes.

use std::ffi::OsStr;
use std::time::{SystemTime, UNIX_EPOCH};

pub mod deny;
pub mod git;
pub mod path;
#[doc(hidden)]
pub use common::proc_exec;
pub mod process;
pub mod trash;
pub mod whitelist;

/// Return true if `name` matches a protected key-material or credential filename.
///
/// Inspects entry names only — never reads file contents.
pub fn is_key_material_name(name: &OsStr) -> bool {
    let lossy = name.to_string_lossy();
    let lower = lossy.to_ascii_lowercase();

    if matches!(
        lower.as_str(),
        ".git"
            | ".env"
            | "id_rsa"
            | "id_ed25519"
            | "id_ecdsa"
            | "id_dsa"
            | ".npmrc"
            | ".yarnrc"
            | ".yarnrc.yml"
            | ".pnpmfile.cjs"
            | ".netrc"
            | "credentials"
            | "credentials.json"
            | "secrets.json"
            | "secrets.yaml"
            | "secrets.yml"
            | "secrets.toml"
    ) {
        return true;
    }

    if lower.starts_with(".env.") {
        return true;
    }

    if lower.starts_with("service-account") && lower.ends_with(".json") {
        return true;
    }

    if lower.ends_with("-keypair.json") {
        return true;
    }

    [
        ".pem",
        ".key",
        ".p12",
        ".pfx",
        ".mobileprovision",
        ".keystore",
        ".jks",
    ]
    .iter()
    .any(|ext| lower.ends_with(ext) && lower.len() > ext.len())
}

/// Convert `SystemTime` to nanoseconds since `UNIX_EPOCH` (returning `None` on overflow).
pub fn system_time_to_ns(time: SystemTime) -> Option<i128> {
    match time.duration_since(UNIX_EPOCH) {
        Ok(d) => i128::try_from(d.as_nanos()).ok(),
        Err(err) => {
            let neg = i128::try_from(err.duration().as_nanos()).ok()?;
            Some(-neg)
        }
    }
}
