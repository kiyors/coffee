//! The pinned window shared by the packages that keep more than their newest
//! release: tsrs, the Laravel CLI, LLVM, Lean, blaze and forge.
//!
//! `crucible update` learns about one release per run, so pinning only that
//! one meant every scheduled run evicted the release a project was still
//! building with, and the project could not get it back. The pin is instead
//!
//!   { latest, releases.<version> = { version, date, ..., platforms } }
//!
//! and this module keeps it: merge the release just pinned, order by upstream
//! date, drop the oldest beyond [`RETAIN`]. Nix resolves the same window in
//! `lib/common/releases.nix`.
//!
//! Dates, not versions, order the window: tsrs versions are not comparable
//! (`beta.tsrs9` sorts below `beta.tsrs10`), and `--version` can add a
//! release older than the one already pinned.

use std::cmp::Ordering;
use std::path::Path;

use anyhow::{bail, Context, Result};
use indexmap::IndexMap;
use serde_json::{Map, Value};

use super::json;
use crate::source;

/// How many releases a window keeps. Enough to cover a project that skips a
/// few scheduled updates, few enough that `update --check`, which re-verifies
/// every retained release, stays quick.
pub(crate) const RETAIN: usize = 5;

/// The window already pinned at `path`, oldest first. A file without
/// `releases` predates the window and starts empty; the run that reads it
/// pins the newest release into it. A missing file also starts empty, so the
/// first run of a new scope creates it instead of failing.
pub(crate) fn existing(root: &Path, path: &str) -> Result<IndexMap<String, Value>> {
    if !root.join(path).exists() {
        return Ok(IndexMap::new());
    }
    let pins = source::read_json(root, path)?;
    let mut releases: Vec<(String, Value)> = pins
        .get("releases")
        .and_then(Value::as_object)
        .map(|releases| {
            releases
                .iter()
                .map(|(version, release)| (version.clone(), release.clone()))
                .collect()
        })
        .unwrap_or_default();
    releases.sort_by(|a, b| order(a, b, ""));
    Ok(releases.into_iter().collect())
}

/// Insert `release` into the window, prune the oldest beyond `retain`, and
/// return the serialized file, with `latest` naming its newest release.
///
/// A release already in the window is replaced in place, so re-running an
/// update for the same version is idempotent and refreshes its hashes. The
/// release being pinned wins a same-day tie: it is the one upstream called
/// latest.
pub(crate) fn merge(
    releases: IndexMap<String, Value>,
    release: Value,
    retain: usize,
) -> Result<Vec<u8>> {
    let version = release
        .get("version")
        .and_then(Value::as_str)
        .with_context(|| "a pinned release has no version")?
        .to_owned();
    // Every released entry carries a date; without one the window cannot be
    // ordered, and Nix's resolver would silently fall back to key order.
    if release.get("date").and_then(Value::as_str).is_none() {
        bail!("crucible: {version} has no publish date; the pinned window is ordered by date");
    }

    let mut ordered: Vec<(String, Value)> = releases
        .into_iter()
        .filter(|(_, existing)| {
            existing.get("version").and_then(Value::as_str) != Some(version.as_str())
        })
        .collect();
    ordered.push((version.clone(), release));
    ordered.sort_by(|a, b| order(a, b, &version));

    while ordered.len() > retain {
        // Keep the release this run pinned when `--version` names one older
        // than the current window, dropping the oldest other entry instead.
        let drop_index = ordered
            .iter()
            .position(|(candidate, _)| candidate != &version)
            .unwrap_or(0);
        ordered.remove(drop_index);
    }
    let latest = ordered
        .last()
        .and_then(|(_, release)| release.get("version"))
        .and_then(Value::as_str)
        .with_context(|| "the pinned window is empty")?
        .to_owned();

    let mut pins = Map::new();
    pins.insert("latest".to_string(), Value::String(latest));
    pins.insert(
        "releases".to_string(),
        Value::Object(ordered.into_iter().collect()),
    );
    json(&Value::Object(pins))
}

/// A release's publish date; `merge` refuses one without it, so an entry read
/// back from an older file is the only case that can reach the empty default.
fn date(release: &Value) -> &str {
    release.get("date").and_then(Value::as_str).unwrap_or("")
}

/// Oldest first. `just` is the release this run pinned; it wins a same-day tie
/// so `--version` cannot leave `latest` pointing at an older release than the
/// one upstream tags.
fn order(a: &(String, Value), b: &(String, Value), just: &str) -> Ordering {
    date(&a.1).cmp(date(&b.1)).then_with(|| {
        if !just.is_empty() && a.0 == just {
            Ordering::Greater
        } else if !just.is_empty() && b.0 == just {
            Ordering::Less
        } else {
            a.0.cmp(&b.0)
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn release(version: &str, date: &str) -> Value {
        json!({ "version": version, "date": date, "platforms": {} })
    }

    fn window(releases: Vec<Value>) -> IndexMap<String, Value> {
        releases
            .into_iter()
            .map(|release| (release["version"].as_str().unwrap().to_string(), release))
            .collect()
    }

    fn versions(bytes: &[u8]) -> (String, Vec<String>) {
        let pins: Value = serde_json::from_slice(bytes).unwrap();
        (
            pins["latest"].as_str().unwrap().to_string(),
            pins["releases"]
                .as_object()
                .unwrap()
                .keys()
                .cloned()
                .collect(),
        )
    }

    #[test]
    fn appends_the_new_release_and_names_it_latest() {
        let existing = window(vec![release("0.4.0", "2026-12-01")]);
        let bytes = merge(existing, release("0.5.0", "2026-12-02"), RETAIN).unwrap();
        assert_eq!(
            versions(&bytes),
            (
                "0.5.0".to_string(),
                vec!["0.4.0".to_string(), "0.5.0".to_string()]
            )
        );
    }

    #[test]
    fn keeps_the_dates_in_order_and_prunes_the_oldest() {
        let existing = window(vec![
            release("0.1.0", "2026-01-01"),
            release("0.2.0", "2026-02-01"),
            release("0.3.0", "2026-03-01"),
        ]);
        let bytes = merge(existing, release("0.4.0", "2026-04-01"), 3).unwrap();
        let (latest, versions) = versions(&bytes);
        assert_eq!(latest, "0.4.0");
        assert_eq!(versions, ["0.2.0", "0.3.0", "0.4.0"]);
    }

    #[test]
    fn re_pinning_a_version_replaces_it_instead_of_duplicating() {
        let existing = window(vec![release("0.1.0", "2026-01-01")]);
        let bytes = merge(existing, release("0.1.0", "2026-01-01"), RETAIN).unwrap();
        assert_eq!(
            versions(&bytes),
            ("0.1.0".to_string(), vec!["0.1.0".to_string()])
        );
    }

    #[test]
    fn an_older_version_does_not_become_latest() {
        let existing = window(vec![release("0.2.0", "2026-12-02")]);
        let bytes = merge(existing, release("0.1.0", "2026-12-01"), RETAIN).unwrap();
        let (latest, versions) = versions(&bytes);
        assert_eq!(latest, "0.2.0");
        assert_eq!(versions, ["0.1.0", "0.2.0"]);
    }

    #[test]
    fn an_explicit_older_version_survives_pruning() {
        let existing = window(vec![
            release("0.2.0", "2026-02-01"),
            release("0.3.0", "2026-03-01"),
            release("0.4.0", "2026-04-01"),
        ]);
        let bytes = merge(existing, release("0.1.0", "2026-01-01"), 3).unwrap();
        let (latest, versions) = versions(&bytes);
        assert_eq!(latest, "0.4.0");
        assert_eq!(versions, ["0.1.0", "0.3.0", "0.4.0"]);
    }

    #[test]
    fn rejects_a_release_without_a_date() {
        let existing = window(Vec::new());
        assert!(merge(existing, json!({ "version": "0.1.0" }), RETAIN).is_err());
    }
}
