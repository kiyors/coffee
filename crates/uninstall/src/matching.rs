//! App query matching following plan section 9.3.
//!
//! Rules:
//! - A query containing `/` or ending with `.app` is a **path query** and matches
//!   only by listed or physical path (never by name or bundle ID).
//! - Otherwise, split whitespace words and drop blank words. If no words remain,
//!   match nothing.
//! - Join the remaining words with a single space and try the joined query as:
//!   1. exact bundle ID match;
//!   2. exact name match (display name, `CFBundleName`, or `.app` stem) — if
//!      several apps match exactly, skip the query and report ambiguity with
//!      all candidate paths;
//!   3. literal substring match against name/stem/bundle ID;
//!   4. only if the joined query matches nothing, per-word literal matching
//!      requiring every non-blank word to appear.
//! - Glob characters (`*`, `?`, `[`, `]`, `\`) are strictly literal.
//! - Stored and matched bytes are raw and un-sanitized.

use super::inventory::InstalledApp;
use clean::safety::deny::{normalize_lexical, resolve_physical_best_effort};
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

/// Result of resolving one user query against an app inventory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MatchOutcome {
    /// Unambiguously matched one or more apps (single exact match, or unique
    /// substring/word matches).
    Matched(Vec<usize>),
    /// Exact name matched multiple apps; skipped and all paths must be shown.
    Ambiguous { query: String, paths: Vec<PathBuf> },
    /// No app matched the query (including blank/whitespace-only queries).
    NotFound { query: String },
}

/// Returns true if raw query bytes denote a path query (contains `/` or ends with `.app`).
pub fn is_path_query_bytes(raw: &[u8]) -> bool {
    raw.contains(&b'/') || raw.ends_with(b".app")
}

/// Match a single raw query (preserving raw non-UTF-8 bytes) against `apps`.
pub fn match_app_query_os(query: &OsStr, apps: &[InstalledApp]) -> MatchOutcome {
    let raw = query.as_bytes();
    let display = query.to_string_lossy().into_owned();

    if is_path_query_bytes(raw) {
        return match_path_query(query, apps);
    }

    // Split on ASCII/Unicode whitespace while keeping raw bytes intact for matching.
    let words: Vec<&str> = display.split_whitespace().collect();
    if words.is_empty() {
        return MatchOutcome::NotFound { query: display };
    }

    // Check raw exact match first when query has no surrounding whitespace change,
    // so control characters or non-UTF-8 bytes match literally without sanitization.
    let exact_raw_name: Vec<usize> = apps
        .iter()
        .enumerate()
        .filter(|(_, app)| {
            app.display_name.as_bytes() == raw
                || app.bundle_name.as_deref().map(str::as_bytes) == Some(raw)
                || app.stem.as_bytes() == raw
        })
        .map(|(idx, _)| idx)
        .collect();
    if exact_raw_name.len() == 1 {
        return MatchOutcome::Matched(exact_raw_name);
    }
    if exact_raw_name.len() > 1 {
        return MatchOutcome::Ambiguous {
            query: display,
            paths: exact_raw_name
                .into_iter()
                .map(|i| apps[i].path.clone())
                .collect(),
        };
    }

    let joined = words.join(" ");
    let joined_lower = joined.to_lowercase();

    // 1. Exact bundle ID match (exact case first, then case-insensitive ASCII).
    let exact_bid: Vec<usize> = apps
        .iter()
        .enumerate()
        .filter(|(_, app)| app.bundle_id.as_deref() == Some(joined.as_str()))
        .map(|(idx, _)| idx)
        .collect();
    if exact_bid.len() == 1 {
        return MatchOutcome::Matched(exact_bid);
    }
    if exact_bid.len() > 1 {
        return MatchOutcome::Ambiguous {
            query: display,
            paths: exact_bid
                .into_iter()
                .map(|i| apps[i].path.clone())
                .collect(),
        };
    }

    let ci_bid: Vec<usize> = apps
        .iter()
        .enumerate()
        .filter(|(_, app)| {
            app.bundle_id
                .as_deref()
                .is_some_and(|bid| bid.eq_ignore_ascii_case(&joined))
        })
        .map(|(idx, _)| idx)
        .collect();
    if ci_bid.len() == 1 {
        return MatchOutcome::Matched(ci_bid);
    }
    if ci_bid.len() > 1 {
        return MatchOutcome::Ambiguous {
            query: display,
            paths: ci_bid.into_iter().map(|i| apps[i].path.clone()).collect(),
        };
    }

    // 2. Joined exact name match (case-insensitive). Multiple exact hits are ambiguous and skipped.
    let exact_name: Vec<usize> = apps
        .iter()
        .enumerate()
        .filter(|(_, app)| {
            app.display_name.to_lowercase() == joined_lower
                || app
                    .bundle_name
                    .as_deref()
                    .is_some_and(|n| n.to_lowercase() == joined_lower)
                || app.stem.to_lowercase() == joined_lower
        })
        .map(|(idx, _)| idx)
        .collect();
    if exact_name.len() == 1 {
        return MatchOutcome::Matched(exact_name);
    }
    if exact_name.len() > 1 {
        return MatchOutcome::Ambiguous {
            query: display,
            paths: exact_name
                .into_iter()
                .map(|i| apps[i].path.clone())
                .collect(),
        };
    }

    // 3. Joined literal substring match (before per-word matching).
    let joined_sub: Vec<usize> = apps
        .iter()
        .enumerate()
        .filter(|(_, app)| app_contains_literal(app, &joined_lower))
        .map(|(idx, _)| idx)
        .collect();
    if !joined_sub.is_empty() {
        return MatchOutcome::Matched(joined_sub);
    }

    // 4. Per-word literal match (every non-blank word must match literally).
    let lower_words: Vec<String> = words.iter().map(|w| w.to_lowercase()).collect();
    let per_word: Vec<usize> = apps
        .iter()
        .enumerate()
        .filter(|(_, app)| {
            lower_words
                .iter()
                .all(|word| app_contains_literal(app, word))
        })
        .map(|(idx, _)| idx)
        .collect();
    if !per_word.is_empty() {
        return MatchOutcome::Matched(per_word);
    }

    MatchOutcome::NotFound { query: display }
}

/// Convenience wrapper for UTF-8 string queries.
pub fn match_app_query(query: &str, apps: &[InstalledApp]) -> MatchOutcome {
    match_app_query_os(OsStr::new(query), apps)
}

fn match_path_query(query: &OsStr, apps: &[InstalledApp]) -> MatchOutcome {
    let display = query.to_string_lossy().into_owned();
    let q_path = Path::new(query);
    let q_lex = normalize_lexical(q_path);
    let q_phys = resolve_physical_best_effort(&q_lex);

    let matches: Vec<usize> = apps
        .iter()
        .enumerate()
        .filter(|(_, app)| {
            let listed_raw = app.path.as_os_str().as_bytes();
            let q_raw = query.as_bytes();
            if listed_raw == q_raw {
                return true;
            }
            if !q_path.is_absolute() && !q_raw.contains(&b'/') {
                // Bare `Foo.app` query matches only the exact `.app` basename path component.
                return app.path.file_name().map(OsStr::as_bytes) == Some(q_raw);
            }
            let app_lex = normalize_lexical(&app.path);
            let app_phys = normalize_lexical(&app.physical_path);
            q_lex == app_lex || q_lex == app_phys || q_phys == app_lex || q_phys == app_phys
        })
        .map(|(idx, _)| idx)
        .collect();

    if matches.len() == 1 {
        MatchOutcome::Matched(matches)
    } else if matches.len() > 1 {
        MatchOutcome::Ambiguous {
            query: display,
            paths: matches.into_iter().map(|i| apps[i].path.clone()).collect(),
        }
    } else {
        MatchOutcome::NotFound { query: display }
    }
}

fn app_contains_literal(app: &InstalledApp, needle_lower: &str) -> bool {
    app.display_name.to_lowercase().contains(needle_lower)
        || app
            .bundle_name
            .as_deref()
            .is_some_and(|n| n.to_lowercase().contains(needle_lower))
        || app.stem.to_lowercase().contains(needle_lower)
        || app
            .bundle_id
            .as_deref()
            .is_some_and(|id| id.to_lowercase().contains(needle_lower))
}
