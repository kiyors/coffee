//! App family derivation and sibling / replacement / incomplete-inventory guards.
//!
//! Before any app data or user LaunchAgent action is planned or executed, coffee
//! re-inventories installed apps. If any of the following holds, the entire
//! leftover family is kept and its cause is reported:
//! - inventory is incomplete -> `owner-unknown`
//! - a replacement app appeared at the original path -> `app-reappeared`
//! - a surviving app has the same bundle ID, an inverse-name/shared-identity
//!   variant, or the same product family -> `shared-owner`

use super::inventory::{AppInventory, InstalledApp};
use std::path::PathBuf;

/// Documented cause codes for keeping a leftover family (plan section 9.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FamilyHoldCause {
    AppReappeared,
    SharedOwner,
    OwnerUnknown,
}

impl FamilyHoldCause {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::AppReappeared => "app-reappeared",
            Self::SharedOwner => "shared-owner",
            Self::OwnerUnknown => "owner-unknown",
        }
    }
}

/// Result of evaluating the family/sibling guard for one app being uninstalled.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FamilyGuardVerdict {
    /// Safe to proceed with owned data rows for this app.
    Clear,
    /// Keep the entire leftover family for this app.
    Hold {
        cause: FamilyHoldCause,
        detail: String,
    },
}

/// Vendor prefixes where the third bundle-ID segment identifies distinct products
/// Generic reverse-DNS vendor prefixes where the first two segments belong to
/// an organization/platform rather than a single app. For `com.github.<org>.<repo>`
/// and `io.github.<org>.<repo>`, include the 4th segment so unrelated repos under
/// the same GitHub org are not grouped into one family.
const HOSTING_VENDOR_PREFIXES: &[&str] = &["io.github", "com.github"];

/// Derive a stable product family identifier from an app's bundle ID and `.app` stem.
///
/// Examples:
/// - `com.vendor.Product` and `com.vendor.ProductHelper` -> `com.vendor.product`
/// - `com.vendor.Product.beta` -> `com.vendor.product`
/// - `com.jetbrains.intellij.ce` -> `com.jetbrains.intellij`
/// - `com.github.org.repo` -> `com.github.org.repo`
/// - missing bundle ID -> `stem:<normalized>`
pub fn derive_family_id(bundle_id: Option<&str>, stem: &str) -> String {
    if let Some(bid) = bundle_id.filter(|s| !s.is_empty()) {
        let lower = bid.to_ascii_lowercase();
        let parts: Vec<&str> = lower.split('.').collect();
        if parts.len() >= 3 {
            let vendor_two = format!("{}.{}", parts[0], parts[1]);
            if HOSTING_VENDOR_PREFIXES.contains(&vendor_two.as_str()) && parts.len() >= 4 {
                return format!(
                    "{vendor_two}.{}.{}",
                    parts[2],
                    strip_variant_suffix(parts[3])
                );
            }
            let product = strip_variant_suffix(parts[2]);
            return format!("{vendor_two}.{product}");
        }
        if parts.len() == 2 {
            return format!("{}.{}", parts[0], strip_variant_suffix(parts[1]));
        }
        return strip_variant_suffix(&lower).to_string();
    }
    format!("stem:{}", normalize_name_token(stem))
}

fn strip_variant_suffix(mut segment: &str) -> &str {
    // Allow peeling up to two chained variant suffixes (e.g. `product-beta-helper`).
    for _ in 0..2 {
        let mut changed = false;
        for suffix in [
            "-helper",
            "helper",
            "-agent",
            "agent",
            "-updater",
            "updater",
            "-launcher",
            "launcher",
            "-beta",
            "beta",
            "-nightly",
            "nightly",
            "-canary",
            "canary",
            "-insiders",
            "insiders",
            "-preview",
            "preview",
            "-dev",
            "-ce",
            "-eap",
            "-lite",
            "-pro",
        ] {
            if let Some(stem) = segment.strip_suffix(suffix) {
                if stem.len() >= 3 {
                    segment = stem;
                    changed = true;
                    break;
                }
            }
        }
        if !changed {
            break;
        }
    }
    segment
}

fn normalize_name_token(input: &str) -> String {
    input
        .chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// Check whether two apps share identity via exact bundle ID, embedded extension ID,
/// inverse-name/shared-identity variant, or product family.
pub fn apps_share_family(target: &InstalledApp, other: &InstalledApp) -> Option<String> {
    // 1. Exact bundle ID collision.
    if let (Some(t_id), Some(o_id)) = (&target.bundle_id, &other.bundle_id) {
        if !t_id.is_empty() && t_id.eq_ignore_ascii_case(o_id) {
            return Some(format!(
                "surviving app `{}` shares bundle ID `{o_id}`",
                other.path.display()
            ));
        }
    }

    // 2. One app embeds the other's bundle ID (or shares an embedded extension ID).
    let target_ids = target.owned_bundle_ids();
    let other_ids = other.owned_bundle_ids();
    for tid in &target_ids {
        for oid in &other_ids {
            if tid.eq_ignore_ascii_case(oid) {
                return Some(format!(
                    "surviving app `{}` shares identity `{oid}`",
                    other.path.display()
                ));
            }
        }
    }

    // 3. Inverse-name / reversed-segment bundle ID or parent/child bundle-ID prefix
    //    (e.g. `com.example.App` vs `App.example.com` or `com.example.App.helper`).
    if let (Some(t_id), Some(o_id)) = (&target.bundle_id, &other.bundle_id) {
        let t_low = t_id.to_ascii_lowercase();
        let o_low = o_id.to_ascii_lowercase();
        if is_inverse_bundle_id(&t_low, &o_low) {
            return Some(format!(
                "surviving app `{}` has inverse-name identity `{o_id}`",
                other.path.display()
            ));
        }
        if is_child_bundle_id(&t_low, &o_low) || is_child_bundle_id(&o_low, &t_low) {
            return Some(format!(
                "surviving app `{}` shares bundle-ID hierarchy `{o_id}`",
                other.path.display()
            ));
        }
    }

    // 4. Same product family ID (ignore empty or trivially short stems).
    if !target.family_id.is_empty() && target.family_id == other.family_id {
        if let Some(stem_part) = target.family_id.strip_prefix("stem:") {
            if stem_part.len() >= 3 {
                return Some(format!(
                    "surviving app `{}` shares product family `{}`",
                    other.path.display(),
                    target.family_id
                ));
            }
        } else {
            return Some(format!(
                "surviving app `{}` shares product family `{}`",
                other.path.display(),
                target.family_id
            ));
        }
    }

    // 5. Same normalized display name/stem when both lack distinct bundle IDs or share one stem.
    let t_stem = normalize_name_token(&target.stem);
    let o_stem = normalize_name_token(&other.stem);
    if t_stem.len() >= 4 && (t_stem == o_stem || is_inverse_name_variant(&target.stem, &other.stem))
    {
        return Some(format!(
            "surviving app `{}` is a name/shared-identity variant of `{}`",
            other.path.display(),
            target.stem
        ));
    }

    None
}

fn is_inverse_bundle_id(a: &str, b: &str) -> bool {
    let a_parts: Vec<&str> = a.split('.').collect();
    let b_parts: Vec<&str> = b.split('.').collect();
    a_parts.len() >= 2 && a_parts.len() == b_parts.len() && a_parts.iter().eq(b_parts.iter().rev())
}

fn is_child_bundle_id(parent: &str, child: &str) -> bool {
    child
        .strip_prefix(parent)
        .is_some_and(|rest| rest.starts_with('.'))
}

fn is_inverse_name_variant(a: &str, b: &str) -> bool {
    let a_words: Vec<String> = a
        .split_whitespace()
        .map(normalize_name_token)
        .filter(|w| !w.is_empty())
        .collect();
    let b_words: Vec<String> = b
        .split_whitespace()
        .map(normalize_name_token)
        .filter(|w| !w.is_empty())
        .collect();
    a_words.len() >= 2 && a_words.len() == b_words.len() && a_words.iter().eq(b_words.iter().rev())
}

/// Evaluate the family/sibling/replacement/completeness guard against a fresh inventory.
///
/// - When `allow_target_present` is `true` (used during initial discovery before the
///   app bundle has been removed), the target itself at `target.path` is ignored.
/// - When `allow_target_present` is `false` (used right before executing a data action
///   after the bundle action ran), ANY app present at `target.path` (or `target.physical_path`)
///   triggers `FamilyHoldCause::AppReappeared`.
pub fn evaluate_family_guard(
    target: &InstalledApp,
    fresh: &AppInventory,
    allow_target_present: bool,
    also_removing_paths: &[PathBuf],
) -> FamilyGuardVerdict {
    if fresh.incomplete {
        let err_note = fresh
            .errors
            .first()
            .map(|e| format!(" ({e})"))
            .unwrap_or_default();
        return FamilyGuardVerdict::Hold {
            cause: FamilyHoldCause::OwnerUnknown,
            detail: format!(
                "owner-unknown: app inventory is incomplete; keeping leftover family for `{}`{err_note}",
                target.display_name
            ),
        };
    }

    for app in &fresh.apps {
        let is_same_location = paths_match(&app.path, &target.path)
            || paths_match(&app.physical_path, &target.physical_path);
        if is_same_location {
            if !allow_target_present {
                return FamilyGuardVerdict::Hold {
                    cause: FamilyHoldCause::AppReappeared,
                    detail: format!(
                        "app-reappeared: an app is present at `{}`; keeping leftover family",
                        target.path.display()
                    ),
                };
            }
            // During discovery, ignore the target app itself.
            continue;
        }

        // Apps that are also being removed in this same plan are not surviving siblings.
        if also_removing_paths
            .iter()
            .any(|p| paths_match(p, &app.path) || paths_match(p, &app.physical_path))
        {
            continue;
        }

        if let Some(reason) = apps_share_family(target, app) {
            return FamilyGuardVerdict::Hold {
                cause: FamilyHoldCause::SharedOwner,
                detail: format!("shared-owner: {reason}; keeping leftover family"),
            };
        }
    }

    FamilyGuardVerdict::Clear
}

fn paths_match(a: &std::path::Path, b: &std::path::Path) -> bool {
    #[cfg(target_os = "macos")]
    {
        a.as_os_str().eq_ignore_ascii_case(b.as_os_str())
    }
    #[cfg(not(target_os = "macos"))]
    {
        a == b
    }
}
