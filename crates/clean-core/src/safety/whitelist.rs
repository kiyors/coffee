//! Whitelist pattern compilation and conservative path protection.
//!
//! Matching semantics (plan sections 7.7 and 8.4):
//! - `*` matches any characters within a single segment (never crosses `/`).
//! - `**` spans zero or more path segments.
//! - Bare non-path patterns (no `/` and no leading `~`) never match absolute paths.
//! - Extglob syntax (`@(...)`, `+(...)`, `!(...)`, `*(...)`, `?(...)`) and
//!   backslash escapes are treated literally and never widen a match.
//! - Matching is ASCII-case-insensitive on case-insensitive volumes and when
//!   volume case behavior cannot be determined (fail closed).
//! - A matching pattern protects the target, its descendants, and its ancestors.

use crate::safety::deny::{normalize_lexical, resolve_physical_best_effort};
use std::fmt;
use std::path::{Component, Path};

/// Compiled segment within a whitelist pattern.
#[derive(Debug, Clone, PartialEq, Eq)]
enum PatternSegment {
    /// `**`: matches zero or more path segments.
    DoubleStar,
    /// Single segment glob where `*` matches within the segment and `?` matches one char.
    /// Backslashes and extglob sequences are literal characters.
    Segment(Vec<SegmentToken>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SegmentToken {
    Literal(char),
    Star,
    Question,
}

/// One compiled whitelist entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WhitelistRule {
    raw: String,
    is_absolute: bool,
    segments: Vec<PatternSegment>,
}

impl WhitelistRule {
    pub fn raw(&self) -> &str {
        &self.raw
    }

    pub fn is_absolute(&self) -> bool {
        self.is_absolute
    }

    /// Compile a single whitelist pattern, expanding a leading `~` or `~/` against `home`.
    pub fn compile(pattern: &str, home: &Path) -> Result<Self, WhitelistError> {
        let trimmed = pattern.trim();
        if trimmed.is_empty() {
            return Err(WhitelistError::new(
                "coffee: whitelist pattern cannot be empty; remove the blank entry from config.toml",
            ));
        }

        let expanded = expand_tilde(trimmed, home);
        let is_absolute = expanded.starts_with('/');

        // Reject NUL bytes explicitly.
        if expanded.contains('\0') {
            return Err(WhitelistError::new(format!(
                "coffee: whitelist pattern `{trimmed}` contains a NUL byte; remove or fix the pattern"
            )));
        }

        let mut segments = Vec::new();
        for raw_seg in expanded.split('/') {
            if raw_seg.is_empty() || raw_seg == "." {
                continue;
            }
            if raw_seg == ".." {
                return Err(WhitelistError::new(format!(
                    "coffee: whitelist pattern `{trimmed}` contains `..`; use an explicit path instead"
                )));
            }
            if raw_seg == "**" {
                // Collapse adjacent `**` segments.
                if segments.last() != Some(&PatternSegment::DoubleStar) {
                    segments.push(PatternSegment::DoubleStar);
                }
            } else {
                segments.push(PatternSegment::Segment(compile_segment(raw_seg)));
            }
        }

        if segments.is_empty() && !is_absolute {
            return Err(WhitelistError::new(format!(
                "coffee: whitelist pattern `{trimmed}` has no path segments; specify a pattern or path"
            )));
        }

        Ok(Self {
            raw: trimmed.to_string(),
            is_absolute,
            segments,
        })
    }

    fn classify_match(
        &self,
        candidate_segs: &[String],
        candidate_is_abs: bool,
        case_insensitive: bool,
    ) -> Option<WhitelistHitKind> {
        if self.is_absolute != candidate_is_abs {
            return None;
        }
        classify_segments(&self.segments, candidate_segs, case_insensitive)
    }
}

/// Reason a candidate path is protected by the whitelist.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WhitelistHitKind {
    Exact,
    DescendantOfProtected,
    AncestorOfProtected,
}

/// Match evidence returned when a candidate is protected by the whitelist.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WhitelistMatch {
    pub pattern: String,
    pub kind: WhitelistHitKind,
    pub via_physical_path: bool,
}

impl fmt::Display for WhitelistMatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let relation = match self.kind {
            WhitelistHitKind::Exact => "exact match",
            WhitelistHitKind::DescendantOfProtected => "descendant of whitelisted path",
            WhitelistHitKind::AncestorOfProtected => "ancestor of whitelisted pattern",
        };
        let space = if self.via_physical_path {
            "physical path"
        } else {
            "lexical path"
        };
        write!(
            f,
            "protected by whitelist pattern `{}` ({relation} on {space})",
            self.pattern
        )
    }
}

/// Error returned when compiling or loading whitelist patterns.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WhitelistError {
    pub message: String,
}

impl WhitelistError {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl fmt::Display for WhitelistError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for WhitelistError {}

/// Compiled set of whitelist protection rules.
#[derive(Debug, Clone, Default)]
pub struct Whitelist {
    rules: Vec<WhitelistRule>,
}

impl Whitelist {
    /// Compile all patterns against `home`.
    pub fn compile(patterns: &[String], home: &Path) -> Result<Self, WhitelistError> {
        let mut rules = Vec::with_capacity(patterns.len());
        for pattern in patterns {
            rules.push(WhitelistRule::compile(pattern, home)?);
        }
        Ok(Self { rules })
    }

    /// Empty whitelist matching nothing.
    pub fn empty() -> Self {
        Self { rules: Vec::new() }
    }

    pub fn rules(&self) -> &[WhitelistRule] {
        &self.rules
    }

    pub fn is_empty(&self) -> bool {
        self.rules.is_empty()
    }

    /// Load and compile a standalone whitelist file (one pattern per line, `#` comments).
    /// Fails closed on any unreadable file.
    pub fn load_file(path: &Path, home: &Path) -> Result<Self, WhitelistError> {
        let content = crate::fs_util::read_string_bounded(path, 1024 * 1024).map_err(|err| {
            WhitelistError::new(format!(
                "coffee: failed to read whitelist `{}`: {err}; refusing mutation until the file is readable",
                path.display()
            ))
        })?;
        let patterns: Vec<String> = content
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty() && !line.starts_with('#'))
            .map(String::from)
            .collect();
        Self::compile(&patterns, home)
    }

    /// Check `candidate` against all rules using both lexical and physical paths.
    ///
    /// `case_sensitive`:
    /// - `Some(true)`: case-sensitive matching.
    /// - `Some(false)` or `None` (unknown volume): conservative ASCII-case-insensitive matching.
    pub fn check(&self, candidate: &Path, case_sensitive: Option<bool>) -> Option<WhitelistMatch> {
        if self.rules.is_empty() {
            return None;
        }
        let case_insensitive = case_sensitive != Some(true);
        let lex = normalize_lexical(candidate);
        let phys = resolve_physical_best_effort(&lex);

        if let Some(hit) = self.check_path(&lex, case_insensitive, false) {
            return Some(hit);
        }
        if phys != lex {
            if let Some(hit) = self.check_path(&phys, case_insensitive, true) {
                return Some(hit);
            }
        }
        None
    }

    /// Fast variant of [`Self::check`] when `phys` is already physically resolved
    /// (for example during an `O_NOFOLLOW` traversal under a canonicalized root).
    pub fn check_physical(
        &self,
        phys: &Path,
        case_sensitive: Option<bool>,
    ) -> Option<WhitelistMatch> {
        if self.rules.is_empty() {
            return None;
        }
        let case_insensitive = case_sensitive != Some(true);
        self.check_path(phys, case_insensitive, true)
    }

    fn check_path(
        &self,
        path: &Path,
        case_insensitive: bool,
        via_physical: bool,
    ) -> Option<WhitelistMatch> {
        let (is_abs, segs) = split_path_segments(path);
        for rule in &self.rules {
            if let Some(kind) = rule.classify_match(&segs, is_abs, case_insensitive) {
                return Some(WhitelistMatch {
                    pattern: rule.raw.clone(),
                    kind,
                    via_physical_path: via_physical,
                });
            }
        }
        None
    }
}

mod matching;

use matching::{classify_segments, compile_segment, expand_tilde, split_path_segments};

#[cfg(test)]
mod tests;
