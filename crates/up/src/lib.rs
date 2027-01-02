//! `coffee up` — update flake inputs (`flake.lock`), packages (`pkgs/`), and overlays (`overlays/`).
//!
//! Uses `serde_json` and `common::sri` from the workspace; with the optional
//! `http` feature it fetches GitHub metadata via `upstream::http`, and with
//! `live` it renders the full-screen interactive selector.

mod flake;
mod lexer;
#[cfg(feature = "live")]
mod selector;
mod version;

use flake::{FlakeCheck, FlakeSource, FlakeUpdateOutcome};
use lexer::{tokenize_nix, Token};
use version::compare_versions;

use clap::Args;
use common::{cmd, sri, tool};
use serde_json::Value;
use std::cmp::Ordering;
use std::collections::HashSet;
use std::io::{BufRead as _, IsTerminal as _, Write as _};
use std::path::{Path, PathBuf};
use ui::{self, strip_ansi, Align, Printer};

const FAKE_SRI_HASH: &str = "sha256-AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";

/// Arguments for `coffee up`.
#[derive(Debug, Args)]
pub struct UpArgs {
    /// Specific flake inputs, packages, overlays, or `flake` to update (defaults to all)
    #[arg(value_name = "TARGET")]
    pub targets: Vec<String>,

    /// Path to the dotfiles repository (defaults to current git repo, `$DOTFILES_DIR`, or `~/dotfiles`)
    #[arg(long, value_name = "PATH")]
    pub repo: Option<PathBuf>,

    /// Limit updates to `pkgs/`
    #[arg(
        long,
        default_value_t = false,
        conflicts_with_all = ["overlays_only", "flake_only"]
    )]
    pub pkgs_only: bool,

    /// Limit updates to `overlays/`
    #[arg(
        long,
        default_value_t = false,
        conflicts_with_all = ["pkgs_only", "flake_only"]
    )]
    pub overlays_only: bool,

    /// Limit updates to `flake.lock` inputs
    #[arg(
        long,
        default_value_t = false,
        conflicts_with_all = ["pkgs_only", "overlays_only"]
    )]
    pub flake_only: bool,

    /// Skip entries commented out in `pkgs/default.nix` or `overlays/default.nix`
    #[arg(long, default_value_t = false)]
    pub active_only: bool,

    /// Build updated derivations with `nix build --no-link` after updating
    #[arg(long, default_value_t = false)]
    pub build: bool,

    /// Skip confirmation prompt and update all outdated items
    #[arg(short = 'y', long, default_value_t = false)]
    pub yes: bool,

    /// Check for updates without modifying any files
    #[arg(short = 'n', long, default_value_t = false)]
    pub dry_run: bool,

    /// Suppress routine progress output
    #[arg(short, long, default_value_t = false)]
    pub quiet: bool,
}

/// Which repository source an update entry comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Section {
    Flake,
    Packages,
    Overlays,
}

impl Section {
    fn dir_name(self) -> &'static str {
        match self {
            Section::Flake => "flake",
            Section::Packages => "pkgs",
            Section::Overlays => "overlays",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Section::Flake => "flake",
            Section::Packages => "pkgs",
            Section::Overlays => "overlay",
        }
    }

    #[cfg(feature = "live")]
    fn sort_rank(self) -> u8 {
        match self {
            Section::Flake => 0,
            Section::Packages => 1,
            Section::Overlays => 2,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum FodAttr {
    Src,
    CargoDeps,
    PnpmDeps,
    GoModules,
    NpmDeps,
    YarnOfflineCache,
}

impl FodAttr {
    fn nix_attr(self) -> &'static str {
        match self {
            FodAttr::Src => "src",
            FodAttr::CargoDeps => "cargoDeps",
            FodAttr::PnpmDeps => "pnpmDeps",
            FodAttr::GoModules => "goModules",
            FodAttr::NpmDeps => "npmDeps",
            FodAttr::YarnOfflineCache => "yarnOfflineCache",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Span {
    start: usize,
    end: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct UrlHashEntry {
    url_template: String,
    hash_span: Span,
    current_hash: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct FodEntry {
    kind: FodAttr,
    hash_span: Span,
    current_hash: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct GitHubSource {
    owner: String,
    repo: String,
    tag_template: Option<String>,
    hash_span: Span,
    current_hash: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum SourceKind {
    Local,
    FlakeInput(FlakeSource),
    FetchUrl {
        owner: String,
        repo: String,
        tag_prefix: String,
        entries: Vec<UrlHashEntry>,
    },
    FetchFromGitHub {
        github: GitHubSource,
        extra_fods: Vec<FodEntry>,
    },
}

#[derive(Debug, Clone)]
struct NixPackageSpec {
    section: Section,
    stem: String,
    pname: String,
    path: PathBuf,
    active: bool,
    version: Option<String>,
    version_span: Option<Span>,
    source: SourceKind,
}

#[derive(Debug, Clone)]
struct ReleaseAsset {
    name: String,
    download_url: String,
    sha256_hex: Option<String>,
}

#[derive(Debug, Clone)]
struct UpstreamRelease {
    tag_name: String,
    assets: Vec<ReleaseAsset>,
}

#[derive(Debug, Clone)]
enum Outcome {
    UpToDate { version: String },
    Updated { from: String, to: String },
    WouldUpdate { from: String, to: String },
    SkippedByUser { from: String, to: String },
    SkippedLocal,
    Failed(String),
}

#[derive(Debug, Clone)]
struct UpdateCandidate {
    spec: NixPackageSpec,
    current_version: String,
    latest_version: String,
    version_span: Option<Span>,
    release: Option<UpstreamRelease>,
}

impl UpdateCandidate {
    #[cfg(feature = "live")]
    fn detail(&self) -> String {
        match &self.spec.source {
            SourceKind::FlakeInput(src) => src.display_source(),
            SourceKind::FetchFromGitHub { github, .. } => {
                format!("{}/{}", github.owner, github.repo)
            }
            SourceKind::FetchUrl { owner, repo, .. } => format!("{owner}/{repo}"),
            SourceKind::Local => self.spec.path.display().to_string(),
        }
    }
}

#[derive(Debug, Clone)]
struct PackageResult {
    section: Section,
    name: String,
    active: bool,
    outcome: Outcome,
}

struct FileRollback {
    path: PathBuf,
    original: String,
    committed: bool,
}

impl FileRollback {
    fn capture(path: &Path) -> Result<Self, String> {
        let original = std::fs::read_to_string(path)
            .map_err(|err| format!("failed to read {}: {err}", path.display()))?;
        Ok(Self {
            path: path.to_path_buf(),
            original,
            committed: false,
        })
    }

    fn commit(&mut self) {
        self.committed = true;
    }
}

impl Drop for FileRollback {
    fn drop(&mut self) {
        if !self.committed {
            let _ = std::fs::write(&self.path, &self.original);
        }
    }
}

/// Run `coffee up`.
pub fn run(args: &UpArgs) -> bool {
    let out = Printer::quiet(args.quiet);

    let repo_root = match find_repo_root(args.repo.as_deref()) {
        Ok(root) => root,
        Err(err) => {
            out.fatal(format!("coffee: {err}"));
            return false;
        }
    };

    let specs = match discover_packages(&repo_root, args) {
        Ok(specs) => specs,
        Err(err) => {
            out.fatal(format!("coffee: {err}"));
            return false;
        }
    };

    if specs.is_empty() {
        out.warn("No matching flake inputs, packages, or overlays found.");
        return true;
    }

    if !args.dry_run && tool::which("nix").is_none() {
        out.fatal(
            "coffee: `nix` is not on PATH — required to update flake inputs or compute hashes.",
        );
        return false;
    }

    out.heading(if args.dry_run {
        "coffee up (dry run)"
    } else {
        "coffee up"
    });
    out.note(format!("Repository: {}", repo_root.display()));

    let mut results: Vec<Option<PackageResult>> = vec![None; specs.len()];
    let mut candidates: Vec<(usize, UpdateCandidate)> = Vec::new();

    for (idx, (spec, explicit_target)) in specs.iter().enumerate() {
        match check_package(spec, *explicit_target, &out) {
            CheckStatus::SkippedLocal => {
                results[idx] = Some(PackageResult {
                    section: spec.section,
                    name: spec.stem.clone(),
                    active: spec.active,
                    outcome: Outcome::SkippedLocal,
                });
            }
            CheckStatus::UpToDate { version } => {
                out.ok(format!(
                    "{} [{}] is up to date ({version})",
                    spec.stem,
                    spec.section.label()
                ));
                results[idx] = Some(PackageResult {
                    section: spec.section,
                    name: spec.stem.clone(),
                    active: spec.active,
                    outcome: Outcome::UpToDate { version },
                });
            }
            CheckStatus::Outdated(candidate) => {
                candidates.push((idx, *candidate));
            }
            CheckStatus::Failed(err) => {
                out.failure(format!("{} [{}]: {err}", spec.stem, spec.section.label()));
                results[idx] = Some(PackageResult {
                    section: spec.section,
                    name: spec.stem.clone(),
                    active: spec.active,
                    outcome: Outcome::Failed(err),
                });
            }
        }
    }

    if args.dry_run {
        for (idx, cand) in candidates {
            out.dry_run(format!(
                "{} [{}]: {} -> {}",
                cand.spec.stem,
                cand.spec.section.label(),
                cand.current_version,
                cand.latest_version
            ));
            results[idx] = Some(PackageResult {
                section: cand.spec.section,
                name: cand.spec.stem,
                active: cand.spec.active,
                outcome: Outcome::WouldUpdate {
                    from: cand.current_version,
                    to: cand.latest_version,
                },
            });
        }
    } else if !candidates.is_empty() {
        let selected_positions: HashSet<usize> = if args.yes {
            (0..candidates.len()).collect()
        } else if args.quiet {
            out.fatal("coffee: cannot prompt for update selection in --quiet mode without `--yes`");
            return false;
        } else if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
            out.fatal(
                "coffee: cannot prompt on a non-interactive terminal (pass `--yes` to apply updates)",
            );
            return false;
        } else {
            let items: Vec<&UpdateCandidate> = candidates.iter().map(|(_, c)| c).collect();
            match select_updates(&items, &out) {
                Ok(Some(chosen)) => chosen.into_iter().collect(),
                Ok(None) => {
                    out.note("Update cancelled; no files were changed.");
                    return true;
                }
                Err(err) => {
                    out.fatal(format!("coffee: {err}"));
                    return false;
                }
            }
        };

        let mut selected_flake: Vec<(usize, UpdateCandidate)> = Vec::new();
        let mut selected_nix: Vec<(usize, UpdateCandidate)> = Vec::new();

        for (pos, (idx, cand)) in candidates.into_iter().enumerate() {
            if !selected_positions.contains(&pos) {
                out.note(format!(
                    "  Skipped {} [{}] ({} -> {})",
                    cand.spec.stem,
                    cand.spec.section.label(),
                    cand.current_version,
                    cand.latest_version
                ));
                results[idx] = Some(PackageResult {
                    section: cand.spec.section,
                    name: cand.spec.stem,
                    active: cand.spec.active,
                    outcome: Outcome::SkippedByUser {
                        from: cand.current_version,
                        to: cand.latest_version,
                    },
                });
                continue;
            }

            if cand.spec.section == Section::Flake {
                selected_flake.push((idx, cand));
            } else {
                selected_nix.push((idx, cand));
            }
        }

        if !selected_flake.is_empty() {
            let names: Vec<String> = selected_flake
                .iter()
                .map(|(_, c)| c.spec.stem.clone())
                .collect();
            match flake::apply_flake_updates(&repo_root, &names, &out) {
                Ok(outcomes) => {
                    for (idx, cand) in selected_flake {
                        let outcome = match outcomes.get(&cand.spec.stem) {
                            Some(FlakeUpdateOutcome::Updated { from, to }) => {
                                out.ok(format!("{} [flake]: {from} -> {to}", cand.spec.stem));
                                Outcome::Updated {
                                    from: from.clone(),
                                    to: to.clone(),
                                }
                            }
                            Some(FlakeUpdateOutcome::UpToDate { version }) => {
                                out.ok(format!(
                                    "{} [flake] is up to date ({version})",
                                    cand.spec.stem
                                ));
                                Outcome::UpToDate {
                                    version: version.clone(),
                                }
                            }
                            None => Outcome::UpToDate {
                                version: cand.current_version,
                            },
                        };
                        results[idx] = Some(PackageResult {
                            section: cand.spec.section,
                            name: cand.spec.stem,
                            active: cand.spec.active,
                            outcome,
                        });
                    }
                }
                Err(err) => {
                    for (idx, cand) in selected_flake {
                        out.failure(format!("{} [flake]: {err}", cand.spec.stem));
                        results[idx] = Some(PackageResult {
                            section: cand.spec.section,
                            name: cand.spec.stem,
                            active: cand.spec.active,
                            outcome: Outcome::Failed(err.clone()),
                        });
                    }
                }
            }
        }

        for (idx, cand) in selected_nix {
            let outcome = apply_update(&repo_root, &cand, args, &out);
            if let Outcome::Failed(ref err) = outcome {
                out.failure(format!(
                    "{} [{}]: {err}",
                    cand.spec.stem,
                    cand.spec.section.label()
                ));
            }
            results[idx] = Some(PackageResult {
                section: cand.spec.section,
                name: cand.spec.stem,
                active: cand.spec.active,
                outcome,
            });
        }
    }

    let final_results: Vec<PackageResult> = results.into_iter().flatten().collect();
    print_summary(&final_results, &out);

    !final_results
        .iter()
        .any(|r| matches!(r.outcome, Outcome::Failed(_)))
}

fn select_updates(
    candidates: &[&UpdateCandidate],
    out: &Printer,
) -> Result<Option<Vec<usize>>, String> {
    #[cfg(feature = "live")]
    if !ui::style::term_is_dumb_from_env() {
        let color = ui::color_enabled(ui::ColorStream::Stderr, false);
        return selector::choose(candidates, color)
            .map_err(|err| format!("interactive selector failed: {err}"));
    }

    prompt_selection(candidates, out).map(Some)
}

fn find_repo_root(explicit: Option<&Path>) -> Result<PathBuf, String> {
    if let Some(path) = explicit {
        if is_dotfiles_root(path) || has_flake(path) {
            return Ok(path.to_path_buf());
        }
        return Err(format!(
            "{} does not contain `flake.nix`, `pkgs/`, or `overlays/`",
            path.display()
        ));
    }

    if let Ok(env_dir) = std::env::var("DOTFILES_DIR") {
        let path = PathBuf::from(env_dir);
        if is_dotfiles_root(&path) || has_flake(&path) {
            return Ok(path);
        }
    }

    if let Ok(cwd) = std::env::current_dir() {
        for ancestor in cwd.ancestors() {
            if has_flake(ancestor) && is_dotfiles_root(ancestor) {
                return Ok(ancestor.to_path_buf());
            }
        }
    }

    if let Ok(home) = std::env::var("HOME") {
        let path = PathBuf::from(home).join("dotfiles");
        if is_dotfiles_root(&path) || has_flake(&path) {
            return Ok(path);
        }
    }

    Err(
        "could not locate the dotfiles repository (pass `--repo <PATH>` or set `DOTFILES_DIR`)"
            .to_string(),
    )
}

fn is_dotfiles_root(path: &Path) -> bool {
    path.join("pkgs").is_dir() || path.join("overlays").is_dir()
}

fn has_flake(path: &Path) -> bool {
    path.join("flake.nix").is_file()
}

fn discover_packages(
    repo_root: &Path,
    args: &UpArgs,
) -> Result<Vec<(NixPackageSpec, bool)>, String> {
    let mut all_specs = Vec::new();

    if !args.pkgs_only && !args.overlays_only {
        collect_flake_inputs(repo_root, &mut all_specs)?;
    }
    if !args.overlays_only && !args.flake_only {
        collect_section(repo_root, Section::Packages, &mut all_specs)?;
    }
    if !args.pkgs_only && !args.flake_only {
        collect_section(repo_root, Section::Overlays, &mut all_specs)?;
    }

    if args.active_only {
        all_specs.retain(|spec| spec.active);
    }

    if args.targets.is_empty() {
        return Ok(all_specs.into_iter().map(|spec| (spec, false)).collect());
    }

    let mut matched: Vec<(NixPackageSpec, bool)> = Vec::new();
    let mut unmatched = Vec::new();

    for query in &args.targets {
        let q = query.trim().trim_end_matches(".nix").to_ascii_lowercase();
        let mut found = false;
        for spec in &all_specs {
            let qualified =
                format!("{}/{}", spec.section.dir_name(), spec.stem).to_ascii_lowercase();
            let section_qualified =
                format!("{}/{}", spec.section.label(), spec.stem).to_ascii_lowercase();
            if spec.stem.to_ascii_lowercase() == q
                || spec.pname.to_ascii_lowercase() == q
                || qualified == q
                || section_qualified == q
            {
                push_unique_match(&mut matched, spec, true);
                found = true;
            }
        }
        // `co up flake` selects every flake.lock input when no package/overlay is named `flake`.
        if !found && q == "flake" {
            for spec in &all_specs {
                if spec.section == Section::Flake {
                    push_unique_match(&mut matched, spec, false);
                    found = true;
                }
            }
        }
        if !found {
            unmatched.push(query.clone());
        }
    }

    if !unmatched.is_empty() {
        let available: Vec<String> = all_specs
            .iter()
            .map(|s| format!("{}/{}", s.section.dir_name(), s.stem))
            .collect();
        return Err(format!(
            "unknown flake input, package, or overlay target(s): {} (available: {})",
            unmatched.join(", "),
            available.join(", ")
        ));
    }

    Ok(matched)
}

fn push_unique_match(
    matched: &mut Vec<(NixPackageSpec, bool)>,
    spec: &NixPackageSpec,
    explicit: bool,
) {
    if let Some((_, existing_explicit)) = matched
        .iter_mut()
        .find(|(m, _)| m.section == spec.section && m.stem == spec.stem && m.path == spec.path)
    {
        *existing_explicit |= explicit;
    } else {
        matched.push((spec.clone(), explicit));
    }
}

fn collect_flake_inputs(repo_root: &Path, out: &mut Vec<NixPackageSpec>) -> Result<(), String> {
    let lock_path = repo_root.join("flake.lock");
    if !lock_path.is_file() {
        return Ok(());
    }
    let content = std::fs::read_to_string(&lock_path)
        .map_err(|err| format!("failed to read {}: {err}", lock_path.display()))?;
    let inputs = flake::parse_flake_lock(&content)?;
    for (name, source) in inputs {
        let version = source.locked_rev().map(flake::short_rev);
        out.push(NixPackageSpec {
            section: Section::Flake,
            stem: name.clone(),
            pname: name,
            path: lock_path.clone(),
            active: true,
            version,
            version_span: None,
            source: SourceKind::FlakeInput(source),
        });
    }
    Ok(())
}

fn collect_section(
    repo_root: &Path,
    section: Section,
    out: &mut Vec<NixPackageSpec>,
) -> Result<(), String> {
    let dir = repo_root.join(section.dir_name());
    if !dir.is_dir() {
        return Ok(());
    }

    let default_nix = std::fs::read_to_string(dir.join("default.nix")).ok();
    let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)
        .map_err(|err| format!("failed to read {}: {err}", dir.display()))?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.is_file()
                && path.extension().is_some_and(|ext| ext == "nix")
                && path.file_name().is_some_and(|name| name != "default.nix")
        })
        .collect();
    files.sort();

    for path in files {
        let content = std::fs::read_to_string(&path)
            .map_err(|err| format!("failed to read {}: {err}", path.display()))?;
        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or_default()
            .to_string();
        let active = default_nix
            .as_deref()
            .is_none_or(|src| is_entry_active(src, &stem));
        out.push(parse_nix_package(&path, &content, section, active));
    }

    Ok(())
}

fn is_entry_active(default_nix: &str, stem: &str) -> bool {
    let needle = format!("./{stem}.nix");
    for line in default_nix.lines() {
        let code = strip_line_comment(line);
        if code.contains(&needle) {
            return true;
        }
    }
    false
}

fn strip_line_comment(line: &str) -> &str {
    let mut in_string = false;
    let mut escaped = false;
    for (idx, ch) in line.char_indices() {
        if in_string {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
        } else if ch == '"' {
            in_string = true;
        } else if ch == '#' {
            return &line[..idx];
        }
    }
    line
}

// ---------------------------------------------------------------------------
// Nix source extractor
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BlockKind {
    FetchFromGitHub,
    FetchUrl,
    Fod(FodAttr),
    Other,
}

#[derive(Debug, Default)]
struct BlockState {
    kind: Option<BlockKind>,
    is_src_attr: bool,
    owner: Option<String>,
    repo: Option<String>,
    tag_template: Option<String>,
    url: Option<String>,
    hash: Option<(Span, String)>,
}

impl BlockState {
    fn new(kind: BlockKind, is_src_attr: bool) -> Self {
        Self {
            kind: Some(kind),
            is_src_attr,
            ..Self::default()
        }
    }
}

fn is_src_assignment(tokens: &[Token], lbrace_idx: usize) -> bool {
    let mut idx = lbrace_idx.checked_sub(1).and_then(|i| i.checked_sub(1));
    // Walk past optional attribute chain (`prev.`, `pkgs.`, ...).
    while let Some(i) = idx {
        if matches!(tokens.get(i), Some(Token::Dot))
            && matches!(
                i.checked_sub(1).and_then(|j| tokens.get(j)),
                Some(Token::Ident(_))
            )
        {
            idx = i.checked_sub(2);
        } else {
            break;
        }
    }
    matches!(idx.and_then(|i| tokens.get(i)), Some(Token::Equals))
        && matches!(
            idx.and_then(|i| i.checked_sub(1))
                .and_then(|j| tokens.get(j)),
            Some(Token::Ident("src"))
        )
}

fn classify_lbrace(tokens: &[Token], lbrace_idx: usize) -> BlockKind {
    if lbrace_idx == 0 {
        return BlockKind::Other;
    }
    if let Token::Ident(name) = &tokens[lbrace_idx - 1] {
        return match *name {
            "fetchFromGitHub" => BlockKind::FetchFromGitHub,
            "fetchurl" => BlockKind::FetchUrl,
            "fetchCargoVendor" => BlockKind::Fod(FodAttr::CargoDeps),
            "fetchPnpmDeps" | "fetchDeps" => BlockKind::Fod(FodAttr::PnpmDeps),
            "fetchYarnDeps" | "mkYarnCache" => BlockKind::Fod(FodAttr::YarnOfflineCache),
            "fetchNpmDeps" => BlockKind::Fod(FodAttr::NpmDeps),
            _ => BlockKind::Other,
        };
    }
    BlockKind::Other
}

fn parse_nix_package(path: &Path, content: &str, section: Section, active: bool) -> NixPackageSpec {
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_string();

    let tokens = tokenize_nix(content);
    let mut stack = vec![BlockState::new(BlockKind::Other, false)];

    let mut pname: Option<String> = None;
    let mut version: Option<String> = None;
    let mut version_span: Option<Span> = None;
    let mut homepage: Option<String> = None;
    let mut changelog: Option<String> = None;
    let mut github: Option<GitHubSource> = None;
    let mut github_is_src = false;
    let mut extra_fods: Vec<FodEntry> = Vec::new();
    let mut url_entries: Vec<UrlHashEntry> = Vec::new();

    let mut i = 0;
    while i < tokens.len() {
        match &tokens[i] {
            Token::LBrace => {
                let kind = classify_lbrace(&tokens, i);
                let is_src = kind == BlockKind::FetchFromGitHub && is_src_assignment(&tokens, i);
                stack.push(BlockState::new(kind, is_src));
                i += 1;
            }
            Token::RBrace => {
                if stack.len() > 1 {
                    let popped = stack.pop().expect("stack non-empty");
                    finalize_block(
                        popped,
                        &mut github,
                        &mut github_is_src,
                        &mut extra_fods,
                        &mut url_entries,
                    );
                }
                i += 1;
            }
            Token::Ident(key) if matches!(tokens.get(i + 1), Some(Token::Equals)) => {
                if let Some(Token::Str { value, span }) = tokens.get(i + 2) {
                    let val = value.clone();
                    let span = *span;
                    let current_kind = stack.last().and_then(|b| b.kind);

                    match current_kind {
                        Some(BlockKind::FetchFromGitHub) => {
                            let block = stack.last_mut().expect("stack non-empty");
                            match *key {
                                "owner" => block.owner = Some(val),
                                "repo" => block.repo = Some(val),
                                "tag" | "rev" => block.tag_template = Some(val),
                                "hash" | "sha256" => block.hash = Some((span, val)),
                                _ => {}
                            }
                        }
                        Some(BlockKind::Fod(_)) => {
                            if matches!(*key, "hash" | "sha256") {
                                stack.last_mut().expect("stack non-empty").hash = Some((span, val));
                            }
                        }
                        Some(BlockKind::FetchUrl | BlockKind::Other) | None => {
                            let block = stack.last_mut().expect("stack non-empty");
                            match *key {
                                "pname" if pname.is_none() => pname = Some(val),
                                "version" if version.is_none() => {
                                    version = Some(val);
                                    version_span = Some(span);
                                }
                                "homepage" if homepage.is_none() => homepage = Some(val),
                                "changelog" if changelog.is_none() => changelog = Some(val),
                                "url" => block.url = Some(val),
                                "sha256" | "hash" => block.hash = Some((span, val)),
                                "cargoHash" => extra_fods.push(FodEntry {
                                    kind: FodAttr::CargoDeps,
                                    hash_span: span,
                                    current_hash: val,
                                }),
                                "vendorHash" => extra_fods.push(FodEntry {
                                    kind: FodAttr::GoModules,
                                    hash_span: span,
                                    current_hash: val,
                                }),
                                "npmDepsHash" => extra_fods.push(FodEntry {
                                    kind: FodAttr::NpmDeps,
                                    hash_span: span,
                                    current_hash: val,
                                }),
                                _ => {}
                            }
                        }
                    }

                    i += 3;
                    continue;
                }
                i += 1;
            }
            _ => i += 1,
        }
    }

    let resolved_pname = pname.unwrap_or_else(|| stem.clone());

    let source = if let Some(gh) = github {
        SourceKind::FetchFromGitHub {
            github: gh,
            extra_fods,
        }
    } else if !url_entries.is_empty() {
        if let Some((owner, repo, tag_prefix)) =
            detect_github_from_urls(&url_entries, homepage.as_deref(), changelog.as_deref())
        {
            SourceKind::FetchUrl {
                owner,
                repo,
                tag_prefix,
                entries: url_entries,
            }
        } else {
            SourceKind::Local
        }
    } else {
        SourceKind::Local
    };

    NixPackageSpec {
        section,
        stem,
        pname: resolved_pname,
        path: path.to_path_buf(),
        active,
        version,
        version_span,
        source,
    }
}

fn finalize_block(
    block: BlockState,
    github: &mut Option<GitHubSource>,
    github_is_src: &mut bool,
    extra_fods: &mut Vec<FodEntry>,
    url_entries: &mut Vec<UrlHashEntry>,
) {
    match block.kind {
        Some(BlockKind::FetchFromGitHub) => {
            let prefer = github.is_none() || (block.is_src_attr && !*github_is_src);
            if prefer {
                if let (Some(owner), Some(repo), Some((hash_span, current_hash))) =
                    (block.owner, block.repo, block.hash)
                {
                    *github = Some(GitHubSource {
                        owner,
                        repo,
                        tag_template: block.tag_template,
                        hash_span,
                        current_hash,
                    });
                    *github_is_src = block.is_src_attr;
                }
            }
        }
        Some(BlockKind::Fod(kind)) => {
            if let Some((hash_span, current_hash)) = block.hash {
                extra_fods.push(FodEntry {
                    kind,
                    hash_span,
                    current_hash,
                });
            }
        }
        Some(BlockKind::FetchUrl | BlockKind::Other) | None => {
            if let (Some(url_template), Some((hash_span, current_hash))) = (block.url, block.hash) {
                url_entries.push(UrlHashEntry {
                    url_template,
                    hash_span,
                    current_hash,
                });
            }
        }
    }
}

fn detect_github_from_urls(
    entries: &[UrlHashEntry],
    homepage: Option<&str>,
    changelog: Option<&str>,
) -> Option<(String, String, String)> {
    for entry in entries {
        if let Some(parsed) = parse_github_release_url(&entry.url_template) {
            return Some(parsed);
        }
    }
    for url in [changelog, homepage].into_iter().flatten() {
        if let Some((owner, repo)) = parse_github_repo_url(url) {
            return Some((owner, repo, "v".to_string()));
        }
    }
    None
}

fn split_version_prefix(template: &str) -> String {
    for placeholder in ["${finalAttrs.version}", "${version}"] {
        if let Some((prefix, _)) = template.split_once(placeholder) {
            return prefix.to_string();
        }
    }
    template.to_string()
}

fn parse_github_release_url(url: &str) -> Option<(String, String, String)> {
    let rest = url
        .strip_prefix("https://github.com/")
        .or_else(|| url.strip_prefix("http://github.com/"))?;
    let parts: Vec<&str> = rest.split('/').collect();
    if parts.len() >= 5 && parts[2] == "releases" && parts[3] == "download" {
        let tag_template = parts[4];
        let prefix = split_version_prefix(tag_template);
        return Some((parts[0].to_string(), parts[1].to_string(), prefix));
    }
    None
}

fn parse_github_repo_url(url: &str) -> Option<(String, String)> {
    let rest = url
        .strip_prefix("https://github.com/")
        .or_else(|| url.strip_prefix("http://github.com/"))?;
    let mut parts = rest.split('/').filter(|p| !p.is_empty());
    let owner = parts.next()?.to_string();
    let repo = parts.next()?.trim_end_matches(".git").to_string();
    Some((owner, repo))
}

// ---------------------------------------------------------------------------
// GitHub release resolution & version comparison
// ---------------------------------------------------------------------------

fn fetch_latest_release(
    owner: &str,
    repo: &str,
    current_version: &str,
    pname: &str,
    tag_prefix: &str,
) -> Result<UpstreamRelease, String> {
    let release_endpoint = format!("repos/{owner}/{repo}/releases/latest");
    let release_err = match fetch_github_json(&release_endpoint) {
        Ok(val) => return parse_release_json(&val),
        Err(err) => err,
    };

    let tags_endpoint = format!("repos/{owner}/{repo}/tags?per_page=100");
    let val = fetch_github_json(&tags_endpoint).map_err(|tags_err| {
        format!("releases/latest failed ({release_err}); tags fallback failed ({tags_err})")
    })?;
    let tags = val
        .as_array()
        .ok_or_else(|| format!("unexpected tags JSON for {owner}/{repo}"))?;

    let best = tags
        .iter()
        .filter_map(|item| item.get("name").and_then(Value::as_str))
        .filter(|tag| !is_prerelease_tag(tag))
        .max_by(|a, b| {
            let va = normalize_tag(a, current_version, pname, tag_prefix);
            let vb = normalize_tag(b, current_version, pname, tag_prefix);
            compare_versions(&va, &vb)
        })
        .ok_or_else(|| format!("no releases or tags found for {owner}/{repo} ({release_err})"))?;

    Ok(UpstreamRelease {
        tag_name: best.to_string(),
        assets: Vec::new(),
    })
}

fn fetch_github_json(endpoint: &str) -> Result<Value, String> {
    if tool::which("gh").is_some() {
        if let Ok(out) = cmd::output("gh", &["api", endpoint]) {
            if out.status.success() {
                if let Ok(parsed) = serde_json::from_str::<Value>(&out.stdout) {
                    return Ok(parsed);
                }
            }
        }
    }

    let url = format!("https://api.github.com/{endpoint}");

    #[cfg(feature = "http")]
    {
        let body = upstream::http::Http::new()
            .get(&url)
            .map_err(|err| format!("GitHub API request failed for {endpoint}: {err}"))?;
        serde_json::from_slice(&body)
            .map_err(|err| format!("invalid GitHub JSON for {endpoint}: {err}"))
    }

    #[cfg(not(feature = "http"))]
    {
        let out = cmd::output(
            "curl",
            &[
                "-fsSL",
                "-H",
                "Accept: application/vnd.github+json",
                "-H",
                "User-Agent: coffee-updater",
                &url,
            ],
        )
        .map_err(|err| format!("failed to run curl: {err}"))?;

        if !out.status.success() {
            let msg = out.stderr.trim();
            return Err(if msg.is_empty() {
                format!("GitHub API request failed for {endpoint}")
            } else {
                msg.to_string()
            });
        }

        serde_json::from_str(&out.stdout)
            .map_err(|err| format!("invalid GitHub JSON for {endpoint}: {err}"))
    }
}

fn parse_release_json(val: &Value) -> Result<UpstreamRelease, String> {
    let tag_name = val
        .get("tag_name")
        .and_then(Value::as_str)
        .ok_or_else(|| "GitHub release JSON missing `tag_name`".to_string())?
        .to_string();

    let mut assets = Vec::new();
    if let Some(items) = val.get("assets").and_then(Value::as_array) {
        for item in items {
            let Some(name) = item.get("name").and_then(Value::as_str) else {
                continue;
            };
            let Some(download_url) = item.get("browser_download_url").and_then(Value::as_str)
            else {
                continue;
            };
            let sha256_hex = item
                .get("digest")
                .and_then(Value::as_str)
                .and_then(|d| d.strip_prefix("sha256:"))
                .map(str::to_string);

            assets.push(ReleaseAsset {
                name: name.to_string(),
                download_url: download_url.to_string(),
                sha256_hex,
            });
        }
    }

    Ok(UpstreamRelease { tag_name, assets })
}

fn is_prerelease_tag(tag: &str) -> bool {
    let lower = tag.to_ascii_lowercase();
    lower.contains("-alpha")
        || lower.contains("-beta")
        || lower.contains("-rc")
        || lower.contains("-dev")
        || lower.contains("-nightly")
}

fn infer_tag_prefix(tag_template: Option<&str>) -> String {
    match tag_template {
        Some(t) => split_version_prefix(t),
        None => "v".to_string(),
    }
}

fn normalize_tag(tag: &str, current_version: &str, pname: &str, tag_prefix: &str) -> String {
    if !tag_prefix.is_empty() && !current_version.starts_with(tag_prefix) {
        if let Some(stripped) = tag.strip_prefix(tag_prefix) {
            return stripped.to_string();
        }
    }
    let pname_v = format!("{pname}-v");
    let pname_dash = format!("{pname}-");
    if !current_version.starts_with(&pname_dash) {
        if let Some(stripped) = tag.strip_prefix(&pname_v) {
            return stripped.to_string();
        }
        if let Some(stripped) = tag.strip_prefix(&pname_dash) {
            return stripped.to_string();
        }
    }
    if !current_version.starts_with('v') {
        if let Some(stripped) = tag.strip_prefix('v') {
            return stripped.to_string();
        }
    }
    tag.to_string()
}

// ---------------------------------------------------------------------------
// Update execution
// ---------------------------------------------------------------------------

#[derive(Debug)]
enum CheckStatus {
    SkippedLocal,
    UpToDate { version: String },
    Outdated(Box<UpdateCandidate>),
    Failed(String),
}

fn check_package(spec: &NixPackageSpec, explicit_target: bool, out: &Printer) -> CheckStatus {
    let (owner, repo, tag_prefix) = match &spec.source {
        SourceKind::Local => return CheckStatus::SkippedLocal,
        SourceKind::FlakeInput(source) => {
            return match flake::check_flake_input(
                &spec.stem,
                source,
                explicit_target,
                &fetch_github_json,
                out,
            ) {
                FlakeCheck::SkippedLocal => CheckStatus::SkippedLocal,
                FlakeCheck::UpToDate { version } => CheckStatus::UpToDate { version },
                FlakeCheck::Outdated { current, latest } => {
                    CheckStatus::Outdated(Box::new(UpdateCandidate {
                        spec: spec.clone(),
                        current_version: current,
                        latest_version: latest,
                        version_span: None,
                        release: None,
                    }))
                }
                FlakeCheck::Failed(err) => CheckStatus::Failed(err),
            };
        }
        SourceKind::FetchUrl {
            owner,
            repo,
            tag_prefix,
            ..
        } => (owner.as_str(), repo.as_str(), tag_prefix.clone()),
        SourceKind::FetchFromGitHub { github, .. } => (
            github.owner.as_str(),
            github.repo.as_str(),
            infer_tag_prefix(github.tag_template.as_deref()),
        ),
    };

    let Some(current_version) = spec.version.as_deref() else {
        return CheckStatus::Failed("missing `version = \"...\"` attribute".to_string());
    };
    let Some(version_span) = spec.version_span else {
        return CheckStatus::Failed("could not locate `version` string literal".to_string());
    };

    out.step(
        "github",
        &[
            format!("{owner}/{repo}"),
            format!("current={current_version}"),
        ],
    );

    let release = match fetch_latest_release(owner, repo, current_version, &spec.pname, &tag_prefix)
    {
        Ok(rel) => rel,
        Err(err) => return CheckStatus::Failed(err),
    };

    let latest_version =
        normalize_tag(&release.tag_name, current_version, &spec.pname, &tag_prefix);

    if compare_versions(current_version, &latest_version) != Ordering::Less {
        return CheckStatus::UpToDate {
            version: current_version.to_string(),
        };
    }

    CheckStatus::Outdated(Box::new(UpdateCandidate {
        spec: spec.clone(),
        current_version: current_version.to_string(),
        latest_version,
        version_span: Some(version_span),
        release: Some(release),
    }))
}

fn prompt_selection(candidates: &[&UpdateCandidate], out: &Printer) -> Result<Vec<usize>, String> {
    let pal = out.stdout_palette();
    out.rule();
    out.line(pal.bold("Available updates:"));

    let name_width = candidates
        .iter()
        .map(|c| ui::text::display_width(&ui::text::sanitize_terminal(&c.spec.stem)))
        .max()
        .unwrap_or(0);
    let section_width = candidates
        .iter()
        .map(|c| {
            if c.spec.active {
                c.spec.section.label().len()
            } else {
                c.spec.section.label().len() + " (inactive)".len()
            }
        })
        .max()
        .unwrap_or(0);
    let current_width = candidates
        .iter()
        .map(|c| ui::text::display_width(&ui::text::sanitize_terminal(&c.current_version)))
        .max()
        .unwrap_or(0);

    for (idx, cand) in candidates.iter().enumerate() {
        let num = pal.bold_cyan(&format!("[{}]", idx + 1));
        let stem =
            ui::text::pad_to_width(&ui::text::sanitize_terminal(&cand.spec.stem), name_width);
        let section_label = if cand.spec.active {
            cand.spec.section.label().to_string()
        } else {
            format!("{} (inactive)", cand.spec.section.label())
        };
        let section_padded = ui::text::pad_to_width(&section_label, section_width);
        let current = ui::text::pad_to_width(
            &ui::text::sanitize_terminal(&cand.current_version),
            current_width,
        );
        let latest = ui::text::sanitize_terminal(&cand.latest_version);
        out.line(format!(
            "  {num} {}  {}  {} -> {}",
            pal.bold(&stem),
            pal.dim(&section_padded),
            pal.yellow(&current),
            pal.bold_green(&latest),
        ));
    }

    let choices: Vec<(&str, &str)> = candidates
        .iter()
        .map(|c| (c.spec.stem.as_str(), c.spec.pname.as_str()))
        .collect();

    let stdin = std::io::stdin();
    let mut reader = stdin.lock();
    let mut stdout = std::io::stdout();

    loop {
        let prompt = if candidates.len() == 1 {
            "Select package to update (1 / y / all / none) [none]: "
        } else {
            "Select packages to update (e.g. 1,2 / 1-2 / name / all / none) [none]: "
        };
        print!("{prompt}");
        stdout
            .flush()
            .map_err(|err| format!("failed to flush stdout: {err}"))?;

        let mut line = String::new();
        let bytes = reader
            .read_line(&mut line)
            .map_err(|err| format!("failed to read selection: {err}"))?;
        if bytes == 0 {
            return Ok(Vec::new());
        }

        match parse_selection(&line, &choices) {
            Ok(indices) => return Ok(indices),
            Err(err) => out.warn(err),
        }
    }
}

fn parse_selection(input: &str, choices: &[(&str, &str)]) -> Result<Vec<usize>, String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }

    let lower = trimmed.to_ascii_lowercase();
    match lower.as_str() {
        "none" | "n" | "0" | "q" | "quit" => return Ok(Vec::new()),
        "all" | "a" | "*" => return Ok((0..choices.len()).collect()),
        "y" | "yes" => {
            if choices.len() == 1 {
                return Ok(vec![0]);
            }
            return Err(
                "type `all` to update everything, or specify numbers/names (e.g. 1,2)".to_string(),
            );
        }
        _ => {}
    }

    let mut selected = Vec::new();
    let mut seen = HashSet::new();
    let mut push_idx = |idx: usize| {
        if seen.insert(idx) {
            selected.push(idx);
        }
    };

    for token in trimmed.split(|c: char| c == ',' || c.is_ascii_whitespace()) {
        if token.is_empty() {
            continue;
        }

        if let Some((start_raw, end_raw)) = token.split_once('-') {
            if let (Ok(start), Ok(end)) = (start_raw.parse::<usize>(), end_raw.parse::<usize>()) {
                if start == 0 || end == 0 || start > end || end > choices.len() {
                    return Err(format!(
                        "range `{token}` is out of bounds (valid: 1..={})",
                        choices.len()
                    ));
                }
                for num in start..=end {
                    push_idx(num - 1);
                }
                continue;
            }
        }

        if let Ok(num) = token.parse::<usize>() {
            if num == 0 || num > choices.len() {
                return Err(format!(
                    "selection `{num}` is out of bounds (valid: 1..={})",
                    choices.len()
                ));
            }
            push_idx(num - 1);
            continue;
        }

        let token_lower = token.to_ascii_lowercase();
        let matched: Vec<usize> = choices
            .iter()
            .enumerate()
            .filter_map(|(idx, (stem, pname))| {
                (stem.to_ascii_lowercase() == token_lower
                    || pname.to_ascii_lowercase() == token_lower)
                    .then_some(idx)
            })
            .collect();

        if matched.is_empty() {
            return Err(format!("unknown selection `{token}`"));
        }
        for idx in matched {
            push_idx(idx);
        }
    }

    selected.sort_unstable();
    Ok(selected)
}

fn apply_update(repo_root: &Path, cand: &UpdateCandidate, args: &UpArgs, out: &Printer) -> Outcome {
    let spec = &cand.spec;
    let update_result = match &spec.source {
        SourceKind::Local | SourceKind::FlakeInput(_) => return Outcome::SkippedLocal,
        SourceKind::FetchUrl { entries, .. } => {
            let (Some(version_span), Some(release)) = (cand.version_span, cand.release.as_ref())
            else {
                return Outcome::Failed("missing release metadata for fetchurl update".to_string());
            };
            update_fetchurl(
                spec,
                version_span,
                &cand.current_version,
                &cand.latest_version,
                entries,
                release,
                out,
            )
        }
        SourceKind::FetchFromGitHub { github, extra_fods } => {
            let Some(version_span) = cand.version_span else {
                return Outcome::Failed("missing version span for GitHub update".to_string());
            };
            update_fetch_from_github(
                repo_root,
                spec,
                version_span,
                &cand.latest_version,
                github,
                extra_fods,
                out,
            )
        }
    };

    if let Err(err) = update_result {
        return Outcome::Failed(err);
    }

    if args.build {
        out.step(
            "nix build",
            &[spec.stem.clone(), cand.latest_version.clone()],
        );
        if let Err(err) = build_derivation(repo_root, spec, None) {
            return Outcome::Failed(format!("updated file, but `nix build` failed: {err}"));
        }
    }

    out.ok(format!(
        "{} [{}]: {} -> {}",
        spec.stem,
        spec.section.label(),
        cand.current_version,
        cand.latest_version
    ));

    Outcome::Updated {
        from: cand.current_version.clone(),
        to: cand.latest_version.clone(),
    }
}

fn update_fetchurl(
    spec: &NixPackageSpec,
    version_span: Span,
    current_version: &str,
    latest_version: &str,
    entries: &[UrlHashEntry],
    release: &UpstreamRelease,
    out: &Printer,
) -> Result<(), String> {
    let original = std::fs::read_to_string(&spec.path)
        .map_err(|err| format!("failed to read {}: {err}", spec.path.display()))?;

    let mut edits = Vec::with_capacity(entries.len() + 1);
    edits.push((version_span, latest_version.to_string()));

    for entry in entries {
        let rendered_url = render_url(
            &entry.url_template,
            &spec.pname,
            current_version,
            latest_version,
        );
        let sri_hash = resolve_url_sri_hash(&rendered_url, release, out)?;
        let formatted_hash = format_hash_like(&sri_hash, &entry.current_hash)?;
        edits.push((entry.hash_span, formatted_hash));
    }

    let updated = apply_edits(&original, &edits)?;
    std::fs::write(&spec.path, updated)
        .map_err(|err| format!("failed to write {}: {err}", spec.path.display()))
}

fn render_url(template: &str, pname: &str, old_version: &str, new_version: &str) -> String {
    let has_version_var =
        template.contains("${finalAttrs.version}") || template.contains("${version}");
    let rendered = if has_version_var {
        template
            .replace("${finalAttrs.version}", new_version)
            .replace("${version}", new_version)
    } else {
        template.replace(old_version, new_version)
    };
    rendered
        .replace("${finalAttrs.pname}", pname)
        .replace("${pname}", pname)
}

fn resolve_url_sri_hash(
    url: &str,
    release: &UpstreamRelease,
    out: &Printer,
) -> Result<String, String> {
    let filename = url.rsplit('/').next().unwrap_or_default();
    if let Some(asset) = release
        .assets
        .iter()
        .find(|a| a.download_url == url || (!filename.is_empty() && a.name == filename))
    {
        if let Some(hex) = &asset.sha256_hex {
            return sri::from_hex(hex).map_err(|err| err.to_string());
        }
    }

    out.step(
        "nix",
        &["store".into(), "prefetch-file".into(), url.to_string()],
    );
    let res = cmd::output("nix", &["store", "prefetch-file", "--json", url])
        .map_err(|err| format!("failed to run `nix store prefetch-file`: {err}"))?;
    if !res.status.success() {
        return Err(format!(
            "`nix store prefetch-file` failed for {url}: {}",
            tail_error(&res.stderr)
        ));
    }

    let parsed: Value = serde_json::from_str(&res.stdout)
        .map_err(|err| format!("failed to parse `nix store prefetch-file` output: {err}"))?;
    parsed
        .get("hash")
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| "prefetch output missing `hash` field".to_string())
}

fn format_hash_like(sri_hash: &str, existing: &str) -> Result<String, String> {
    if existing.len() == 64 && existing.bytes().all(|b| b.is_ascii_hexdigit()) {
        sri::to_hex(sri_hash).map_err(|err| err.to_string())
    } else {
        Ok(sri_hash.to_string())
    }
}

fn update_fetch_from_github(
    repo_root: &Path,
    spec: &NixPackageSpec,
    version_span: Span,
    latest_version: &str,
    github: &GitHubSource,
    extra_fods: &[FodEntry],
    out: &Printer,
) -> Result<(), String> {
    let mut rollback = FileRollback::capture(&spec.path)?;

    let mut fod_steps: Vec<(FodAttr, Span)> = vec![(FodAttr::Src, github.hash_span)];
    let mut seen = HashSet::from([FodAttr::Src]);
    for entry in extra_fods {
        if seen.insert(entry.kind) {
            fod_steps.push((entry.kind, entry.hash_span));
        }
    }

    let mut current_text = rollback.original.clone();
    let mut initial_edits: Vec<(Span, String)> = vec![(version_span, latest_version.to_string())];
    for &(_, span) in &fod_steps {
        initial_edits.push((span, FAKE_SRI_HASH.to_string()));
    }
    current_text = apply_edits(&current_text, &initial_edits)?;
    std::fs::write(&spec.path, &current_text)
        .map_err(|err| format!("failed to write {}: {err}", spec.path.display()))?;

    for (attr, _) in fod_steps {
        out.step("nix build", &[format!("{}.{}", spec.stem, attr.nix_attr())]);

        let real_hash = match resolve_fod_hash(repo_root, spec, attr) {
            Ok(Some(hash)) => hash,
            Ok(None) => {
                return Err(format!(
                    "could not resolve `{}` hash (fake placeholder was not rejected) — rolled back {}",
                    attr.nix_attr(),
                    spec.path.display()
                ));
            }
            Err(err) => return Err(err),
        };

        let reparsed = parse_nix_package(&spec.path, &current_text, spec.section, spec.active);
        let Some(target_span) = find_fod_span(&reparsed, attr) else {
            return Err(format!(
                "lost `{}` hash location while updating {}",
                attr.nix_attr(),
                spec.path.display()
            ));
        };

        current_text = apply_edits(&current_text, &[(target_span, real_hash)])?;
        std::fs::write(&spec.path, &current_text)
            .map_err(|err| format!("failed to write {}: {err}", spec.path.display()))?;

        build_derivation(repo_root, spec, Some(attr))?;
    }

    rollback.commit();
    Ok(())
}

fn find_fod_span(spec: &NixPackageSpec, attr: FodAttr) -> Option<Span> {
    let SourceKind::FetchFromGitHub { github, extra_fods } = &spec.source else {
        return None;
    };
    if attr == FodAttr::Src {
        return Some(github.hash_span);
    }
    extra_fods
        .iter()
        .find(|entry| entry.kind == attr)
        .map(|entry| entry.hash_span)
}

fn nix_string_literal(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    let mut chars = s.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '$' if chars.peek() == Some(&'{') => {
                out.push_str("\\${");
                chars.next();
            }
            _ => out.push(ch),
        }
    }
    out.push('"');
    out
}

fn nix_drv_expr(repo_root: &Path, spec: &NixPackageSpec) -> Result<String, String> {
    let root = nix_string_literal(&repo_root.to_string_lossy());
    let file = nix_string_literal(&spec.path.to_string_lossy());
    let pname = nix_string_literal(&spec.pname);
    match spec.section {
        Section::Packages => Ok(format!(
            "let f = builtins.getFlake {root}; pkgs = f.lib.mkPkgs builtins.currentSystem; in pkgs.callPackage (builtins.toPath {file}) {{ }}"
        )),
        Section::Overlays => Ok(format!(
            "let f = builtins.getFlake {root}; pkgs = f.lib.mkPkgs builtins.currentSystem; o = import (builtins.toPath {file}) pkgs pkgs; in o.{pname} or (builtins.head (builtins.attrValues o))"
        )),
        Section::Flake => Err(format!(
            "cannot build flake input `{}` as a package derivation",
            spec.stem
        )),
    }
}

fn resolve_fod_hash(
    repo_root: &Path,
    spec: &NixPackageSpec,
    attr: FodAttr,
) -> Result<Option<String>, String> {
    let base_expr = nix_drv_expr(repo_root, spec)?;
    let expr = format!(
        "let d = ({base_expr}); in if d ? {a} then d.{a} else throw \"__COFFEE_MISSING_ATTR__\"",
        a = attr.nix_attr()
    );

    let out = cmd::output("nix", &["build", "--no-link", "--impure", "--expr", &expr])
        .map_err(|err| format!("failed to run `nix build`: {err}"))?;

    if out.status.success() || out.stderr.contains("__COFFEE_MISSING_ATTR__") {
        return Ok(None);
    }

    if let Some(hash) = extract_nix_got_hash(&out.stderr) {
        return Ok(Some(hash));
    }

    Err(format!(
        "`nix build` failed while resolving `{}`: {}",
        attr.nix_attr(),
        tail_error(&out.stderr)
    ))
}

fn build_derivation(
    repo_root: &Path,
    spec: &NixPackageSpec,
    attr: Option<FodAttr>,
) -> Result<(), String> {
    let base_expr = nix_drv_expr(repo_root, spec)?;
    let expr = match attr {
        Some(a) => format!("({base_expr}).{}", a.nix_attr()),
        None => base_expr,
    };

    let out = cmd::output("nix", &["build", "--no-link", "--impure", "--expr", &expr])
        .map_err(|err| format!("failed to run `nix build`: {err}"))?;

    if out.status.success() {
        Ok(())
    } else {
        Err(tail_error(&out.stderr))
    }
}

fn extract_nix_got_hash(stderr: &str) -> Option<String> {
    let clean = strip_ansi(stderr);
    let mut specified_matches: Option<bool> = None;
    let mut fallback: Option<String> = None;
    for line in clean.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("specified:") {
            specified_matches = Some(rest.trim() == FAKE_SRI_HASH);
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("got:") {
            let candidate = rest.trim();
            if candidate.starts_with("sha256-")
                || candidate.starts_with("sha512-")
                || candidate.starts_with("sha1-")
            {
                match specified_matches {
                    Some(true) => return Some(candidate.to_string()),
                    None => fallback = Some(candidate.to_string()),
                    Some(false) => {}
                }
            }
            specified_matches = None;
        }
    }
    fallback
}

fn is_noise_log_line(line: &str) -> bool {
    if line.is_empty() || line.starts_with("@nix ") {
        return true;
    }
    // Strip curl progress-bar headers and numeric meter lines emitted by Nix fetchers.
    let stripped = line.trim_start_matches('>').trim();
    if stripped.is_empty()
        || stripped.starts_with("% Total")
        || stripped.starts_with("Dload  Upload")
        || stripped.starts_with("--:--:--")
    {
        return true;
    }
    let fields: Vec<&str> = stripped.split_whitespace().collect();
    fields.len() >= 6
        && fields.iter().take(6).all(|f| {
            f.chars()
                .all(|c| c.is_ascii_digit() || matches!(c, '.' | ':' | 'k' | 'M' | 'G' | '-'))
        })
}

pub(crate) fn short_err(stderr: &str) -> String {
    tail_error(stderr)
}

fn tail_error(stderr: &str) -> String {
    let clean = strip_ansi(stderr);
    let lines: Vec<&str> = clean
        .lines()
        .map(str::trim)
        .filter(|l| !is_noise_log_line(l))
        .collect();
    let start = lines.len().saturating_sub(6);
    let summary = lines[start..].join(" | ");

    if let Some(drv) = lines
        .iter()
        .find_map(|line| line.strip_prefix("nix log "))
        .map(str::trim)
        .filter(|p| {
            p.starts_with("/nix/store/")
                && Path::new(p)
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("drv"))
        })
    {
        if let Some(log_lines) = cmd::tail_lines("nix", &["log", drv], 4, |l| !is_noise_log_line(l))
        {
            if !log_lines.is_empty() {
                return format!("{summary} [log: {}]", log_lines.join(" | "));
            }
        }
    }

    summary
}

fn apply_edits(source: &str, edits: &[(Span, String)]) -> Result<String, String> {
    let mut sorted = edits.to_vec();
    sorted.sort_by(|a, b| a.0.start.cmp(&b.0.start).then(a.0.end.cmp(&b.0.end)));

    let mut prev_end = 0;
    for (idx, (span, _)) in sorted.iter().enumerate() {
        if span.start > span.end || span.end > source.len() {
            return Err(format!(
                "edit span {}..{} is out of bounds for source length {}",
                span.start,
                span.end,
                source.len()
            ));
        }
        if idx > 0 && span.start < prev_end {
            return Err(format!(
                "overlapping edit spans at offset {} (< previous end {})",
                span.start, prev_end
            ));
        }
        prev_end = span.end;
    }

    let mut out = source.to_string();
    for (span, replacement) in sorted.into_iter().rev() {
        out.replace_range(span.start..span.end, &replacement);
    }
    Ok(out)
}

fn print_summary(results: &[PackageResult], out: &Printer) {
    if out.is_quiet() {
        return;
    }

    let pal = out.stdout_palette();
    out.rule();
    let rows: Vec<Vec<String>> = results
        .iter()
        .map(|r| {
            let section_col = if r.active {
                r.section.label().to_string()
            } else {
                format!("{} (inactive)", r.section.label())
            };
            let status_col = match &r.outcome {
                Outcome::UpToDate { version } => pal.dim(&format!(
                    "up to date ({})",
                    ui::text::sanitize_terminal(version)
                )),
                Outcome::Updated { from, to } => pal.bold_green(&format!(
                    "{} -> {}",
                    ui::text::sanitize_terminal(from),
                    ui::text::sanitize_terminal(to)
                )),
                Outcome::WouldUpdate { from, to } => pal.magenta(&format!(
                    "{} -> {} (dry run)",
                    ui::text::sanitize_terminal(from),
                    ui::text::sanitize_terminal(to)
                )),
                Outcome::SkippedByUser { from, to } => pal.dim(&format!(
                    "{} -> {} (skipped)",
                    ui::text::sanitize_terminal(from),
                    ui::text::sanitize_terminal(to)
                )),
                Outcome::SkippedLocal => pal.dim("local (skipped)"),
                Outcome::Failed(msg) => pal.red(&format!(
                    "failed: {}",
                    ui::text::truncate_to_width(&ui::text::sanitize_terminal(msg), 72)
                )),
            };
            vec![
                ui::text::sanitize_terminal(&r.name),
                section_col,
                status_col,
            ]
        })
        .collect();

    ui::table_styled(
        &["Package", "Section", "Status"],
        &rows,
        &[Align::Left, Align::Left, Align::Left],
        pal,
    );
}

#[cfg(test)]
mod tests {
    use super::{
        apply_edits, extract_nix_got_hash, is_entry_active, nix_string_literal, normalize_tag,
        parse_nix_package, parse_release_json, parse_selection, render_url, FodAttr, Section,
        SourceKind, Span,
    };
    use common::sri;
    use serde_json::Value;
    use std::path::Path;

    #[test]
    fn converts_known_sha256_hex_and_sri_roundtrip() {
        let hex = "b89bd9754712e658297f69b387b2d6d5a9a012612cc371fa4e364b2fdc98e23f";
        let expected_sri = "sha256-uJvZdUcS5lgpf2mzh7LW1amgEmEsw3H6TjZLL9yY4j8=";

        let sri_hash = sri::from_hex(hex).expect("hex -> sri");
        assert_eq!(sri_hash, expected_sri);
        assert_eq!(sri::to_hex(&sri_hash).expect("sri -> hex"), hex);
        assert!(sri::from_hex("abcd").is_err());
        assert!(sri::to_hex("sha512-abc=").is_err());
    }

    #[test]
    fn parses_github_release_json_with_serde() {
        let raw = r#"{
            "tag_name": "v0.27.10",
            "assets": [
                {
                    "name": "zuse-0.27.10-macos-aarch64.tar.gz",
                    "browser_download_url": "https://example.com/zuse.tar.gz",
                    "digest": "sha256:b89bd9754712e658297f69b387b2d6d5a9a012612cc371fa4e364b2fdc98e23f"
                }
            ]
        }"#;
        let val: Value = serde_json::from_str(raw).expect("valid JSON");
        let release = parse_release_json(&val).expect("parse release");
        assert_eq!(release.tag_name, "v0.27.10");
        assert_eq!(release.assets.len(), 1);
        assert_eq!(
            release.assets[0].sha256_hex.as_deref(),
            Some("b89bd9754712e658297f69b387b2d6d5a9a012612cc371fa4e364b2fdc98e23f")
        );
    }

    #[test]
    fn parses_zuse_style_multi_arch_fetchurl() {
        let nix = r#"
{ lib, stdenv, fetchurl }:
let
  pname = "zuse";
  version = "0.26.1";
  sources = {
    "aarch64-darwin" = {
      url = "https://github.com/opcodehq/zuse/releases/download/v${version}/zuse-${version}-macos-aarch64.tar.gz";
      sha256 = "sha256-aFw5KuMUshVp3sEk5nOI38AL7pkA5+xftP0p540KVQg=";
    };
    "x86_64-darwin" = {
      url = "https://github.com/opcodehq/zuse/releases/download/v${version}/zuse-${version}-macos-x86_64.tar.gz";
      sha256 = "sha256-DX7gH8B03dBWMBkWrPc1y2PDG4eGh50Ug3NNxJZPyUA=";
    };
  };
in stdenv.mkDerivation { inherit pname version; }
"#;
        let spec = parse_nix_package(Path::new("pkgs/zuse.nix"), nix, Section::Packages, true);
        assert_eq!(spec.pname, "zuse");
        assert_eq!(spec.version.as_deref(), Some("0.26.1"));
        let SourceKind::FetchUrl {
            owner,
            repo,
            tag_prefix,
            entries,
        } = &spec.source
        else {
            panic!("expected FetchUrl");
        };
        assert_eq!(owner, "opcodehq");
        assert_eq!(repo, "zuse");
        assert_eq!(tag_prefix, "v");
        assert_eq!(entries.len(), 2);

        let updated = apply_edits(
            nix,
            &[
                (spec.version_span.unwrap(), "0.27.10".to_string()),
                (entries[0].hash_span, "sha256-NEW1=".to_string()),
                (entries[1].hash_span, "sha256-NEW2=".to_string()),
            ],
        )
        .expect("non-overlapping edits");
        assert!(updated.contains("version = \"0.27.10\";"));
        assert!(updated.contains("sha256 = \"sha256-NEW1=\";"));
        assert!(updated.contains("sha256 = \"sha256-NEW2=\";"));
    }

    #[test]
    fn parses_rayburst_overlay_with_github_cargo_and_pnpm_fods() {
        let nix = r#"
final: prev:
let
  rayburst = (prev.rayburst or prev.motrix-next).overrideAttrs (oldAttrs: rec {
    pname = "rayburst";
    version = "4.0.1";

    src = prev.fetchFromGitHub {
      owner = "AnInsomniacy";
      repo = "rayburst";
      tag = "v${version}";
      hash = "sha256-ViMwZA3HsouYH7bV5BWPuNrOxT1ySfOruBRIyPrasgw=";
    };

    cargoDeps = prev.rustPlatform.fetchCargoVendor {
      inherit src;
      sourceRoot = "${pname}-${version}/${oldAttrs.cargoRoot}";
      hash = "sha256-5OkOO9jnI9/CSGN7S5MGfAPWBGYz1PPYzHWm0=";
    };

    pnpmDeps = prev.fetchPnpmDeps {
      inherit pname version src;
      pnpm = prev.pnpm_11;
      hash = "sha256-zFV87FMMtJQXcus3p0OQDUQ1yVgJ0RgN2EangBw6Y1s=";
      fetcherVersion = 4;
    };
  });
in { inherit rayburst; }
"#;
        let spec = parse_nix_package(
            Path::new("overlays/rayburst.nix"),
            nix,
            Section::Overlays,
            false,
        );
        assert_eq!(spec.pname, "rayburst");
        assert_eq!(spec.version.as_deref(), Some("4.0.1"));
        assert!(!spec.active);

        let SourceKind::FetchFromGitHub { github, extra_fods } = &spec.source else {
            panic!("expected FetchFromGitHub");
        };
        assert_eq!(github.owner, "AnInsomniacy");
        assert_eq!(github.repo, "rayburst");
        assert_eq!(github.tag_template.as_deref(), Some("v${version}"));
        assert_eq!(extra_fods.len(), 2);
        assert_eq!(extra_fods[0].kind, FodAttr::CargoDeps);
        assert_eq!(extra_fods[1].kind, FodAttr::PnpmDeps);
    }

    #[test]
    fn renders_final_attrs_version_and_pname_in_release_urls() {
        let template =
            "https://github.com/yappologistic/Maia/releases/download/v${finalAttrs.version}/${finalAttrs.pname}-${finalAttrs.version}-linux-x86_64.tar.gz";
        assert_eq!(
            crate::parse_github_release_url(template),
            Some((
                "yappologistic".to_string(),
                "Maia".to_string(),
                "v".to_string()
            ))
        );
        assert_eq!(crate::infer_tag_prefix(Some("v${finalAttrs.version}")), "v");
        assert_eq!(
            render_url(template, "maia", "0.1.0", "0.2.0"),
            "https://github.com/yappologistic/Maia/releases/download/v0.2.0/maia-0.2.0-linux-x86_64.tar.gz"
        );
    }

    #[test]
    fn detects_local_packages_without_upstream_fetchers() {
        let nix = r#"
{ pkgs, rustPlatform }:
rustPlatform.buildRustPackage {
  pname = "coffee";
  version = "0.2.0";
  src = ../.;
}
"#;
        let spec = parse_nix_package(Path::new("pkgs/coffee.nix"), nix, Section::Packages, true);
        assert!(matches!(spec.source, SourceKind::Local));
    }

    #[test]
    fn detects_active_vs_commented_entries_in_default_nix() {
        let default_nix = r"
{ pkgs, ... }:
{
  zuse = pkgs.callPackage ./zuse.nix { };
  # tinycast = pkgs.callPackage ./tinycast.nix { };
}
";
        assert!(is_entry_active(default_nix, "zuse"));
        assert!(!is_entry_active(default_nix, "tinycast"));
    }

    #[test]
    fn escapes_nix_string_literals_and_rejects_overlapping_edits() {
        assert_eq!(
            nix_string_literal("/Users/a b/c\"d\\e${f}"),
            "\"/Users/a b/c\\\"d\\\\e\\${f}\""
        );
        assert!(apply_edits(
            "abcdef",
            &[
                (Span { start: 1, end: 4 }, "x".into()),
                (Span { start: 3, end: 5 }, "y".into()),
            ],
        )
        .is_err());
    }

    #[test]
    fn extracts_got_hash_from_nix_mismatch_stderr() {
        let stderr = "\u{1b}[31;1merror:\u{1b}[0m hash mismatch in fixed-output derivation '/nix/store/abc-source.drv':\n  specified: sha256-AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=\n     got:    sha256-ViMwZA3HsouYH7bV5BWPuNrOxT1ySfOruBRIyPrasgw=\n";
        assert_eq!(
            extract_nix_got_hash(stderr).as_deref(),
            Some("sha256-ViMwZA3HsouYH7bV5BWPuNrOxT1ySfOruBRIyPrasgw=")
        );

        // Ignore unrelated FOD mismatch before our FAKE_SRI_HASH mismatch.
        let nested = "error: hash mismatch in '/nix/store/other.drv':\n  specified: sha256-OTHER======================================\n     got:    sha256-WRONG======================================\nerror: hash mismatch in '/nix/store/sesh.drv':\n  specified: sha256-AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=\n     got:    sha256-RIGHT======================================\n";
        assert_eq!(
            extract_nix_got_hash(nested).as_deref(),
            Some("sha256-RIGHT======================================")
        );
    }

    #[test]
    fn prefers_src_fetch_from_github_over_helper_let_bindings() {
        let nix = r#"
{ fetchFromGitHub, python3Packages }:
let
  fastmcpSrc = fetchFromGitHub {
    owner = "PrefectHQ";
    repo = "fastmcp";
    tag = "v4.0.3";
    hash = "sha256-HELPER=";
  };
in
python3Packages.buildPythonApplication rec {
  pname = "notebooklm-mcp-cli";
  version = "0.21.0";
  src = fetchFromGitHub {
    owner = "jacob-bd";
    repo = "gemini-notebook-mcp-cli";
    tag = "v${version}";
    hash = "sha256-MAIN=";
  };
}
"#;
        let spec = parse_nix_package(
            Path::new("pkgs/notebooklm-mcp-cli.nix"),
            nix,
            Section::Packages,
            true,
        );
        let SourceKind::FetchFromGitHub { github, .. } = &spec.source else {
            panic!("expected FetchFromGitHub");
        };
        assert_eq!(github.owner, "jacob-bd");
        assert_eq!(github.repo, "gemini-notebook-mcp-cli");
        assert_eq!(github.current_hash, "sha256-MAIN=");
    }

    #[test]
    fn strips_curl_progress_noise_from_tail_error() {
        let stderr = "> % Total    % Received % Xferd\n> 0      0   0      0   0      0      0      0                              0\n> curl: (22) The requested URL returned error: 404\nerror: cannot download source from any mirror\n";
        let summary = super::tail_error(stderr);
        assert!(summary.contains("404"));
        assert!(!summary.contains("0      0"));
        assert!(!summary.contains("% Total"));
    }

    #[test]
    fn normalizes_tags_and_renders_urls() {
        assert_eq!(normalize_tag("v0.27.10", "0.26.1", "zuse", "v"), "0.27.10");
        assert_eq!(
            normalize_tag("rayburst-v4.1.3", "4.0.1", "rayburst", ""),
            "4.1.3"
        );
        assert_eq!(
            render_url(
                "https://github.com/abue-ammar/tinycast/releases/download/v${version}/Tinycast-${version}.dmg",
                "tinycast",
                "0.10.20",
                "0.17.0",
            ),
            "https://github.com/abue-ammar/tinycast/releases/download/v0.17.0/Tinycast-0.17.0.dmg"
        );
    }

    #[test]
    fn parses_interactive_selections() {
        let choices = [
            ("tinycast", "tinycast"),
            ("rayburst", "rayburst"),
            ("zuse", "zuse"),
        ];

        assert_eq!(parse_selection("", &choices).unwrap(), Vec::<usize>::new());
        assert_eq!(
            parse_selection("none", &choices).unwrap(),
            Vec::<usize>::new()
        );
        assert_eq!(parse_selection("all", &choices).unwrap(), vec![0, 1, 2]);
        assert_eq!(parse_selection("1, 3", &choices).unwrap(), vec![0, 2]);
        assert_eq!(parse_selection("1-2", &choices).unwrap(), vec![0, 1]);
        assert_eq!(parse_selection("rayburst 1", &choices).unwrap(), vec![0, 1]);
        assert_eq!(parse_selection("3,3,1", &choices).unwrap(), vec![0, 2]);

        assert!(parse_selection("y", &choices).is_err());
        assert!(parse_selection("4", &choices).is_err());
        assert!(parse_selection("0", &choices).is_ok());
        assert!(parse_selection("2-1", &choices).is_err());
        assert!(parse_selection("unknown", &choices).is_err());

        let single = [("zuse", "zuse")];
        assert_eq!(parse_selection("y", &single).unwrap(), vec![0]);
    }

    #[test]
    fn discovers_flake_inputs_packages_and_targets() {
        use super::{discover_packages, UpArgs};

        let root = std::env::temp_dir().join(format!(
            "coffee-up-discover-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(root.join("pkgs")).unwrap();
        std::fs::create_dir_all(root.join("overlays")).unwrap();
        std::fs::write(root.join("flake.nix"), "{ }").unwrap();
        std::fs::write(
            root.join("flake.lock"),
            r#"{
                "version": 7,
                "root": "root",
                "nodes": {
                    "root": {
                        "inputs": {
                            "coffee": "coffee",
                            "nixpkgs": "nixpkgs"
                        }
                    },
                    "coffee": {
                        "locked": {
                            "type": "github",
                            "owner": "kiyors",
                            "repo": "coffee",
                            "rev": "11111112222222"
                        },
                        "original": {
                            "type": "github",
                            "owner": "kiyors",
                            "repo": "coffee"
                        }
                    },
                    "nixpkgs": {
                        "locked": {
                            "type": "github",
                            "owner": "NixOS",
                            "repo": "nixpkgs",
                            "rev": "33333334444444"
                        },
                        "original": {
                            "type": "github",
                            "owner": "NixOS",
                            "repo": "nixpkgs",
                            "ref": "nixos-unstable"
                        }
                    }
                }
            }"#,
        )
        .unwrap();
        std::fs::write(
            root.join("pkgs/zuse.nix"),
            r#"{ stdenv }: stdenv.mkDerivation { pname = "zuse"; version = "1.0.0"; }"#,
        )
        .unwrap();
        std::fs::write(
            root.join("pkgs/coffee.nix"),
            r#"{ stdenv }: stdenv.mkDerivation { pname = "coffee"; version = "0.1.0"; src = ../.; }"#,
        )
        .unwrap();
        std::fs::write(
            root.join("overlays/rayburst.nix"),
            r#"final: prev: { rayburst = prev.hello; }"#,
        )
        .unwrap();

        let base =
            |targets: Vec<&str>, pkgs_only: bool, overlays_only: bool, flake_only: bool| UpArgs {
                targets: targets.into_iter().map(str::to_string).collect(),
                repo: Some(root.clone()),
                pkgs_only,
                overlays_only,
                flake_only,
                active_only: false,
                build: false,
                yes: false,
                dry_run: true,
                quiet: false,
            };

        // Bare `co up` discovers flake inputs + pkgs + overlays.
        let all = discover_packages(&root, &base(vec![], false, false, false)).unwrap();
        assert_eq!(all.len(), 5);

        // `co up coffee` matches both flake/coffee and pkgs/coffee without hiding the flake input.
        let coffee = discover_packages(&root, &base(vec!["coffee"], false, false, false)).unwrap();
        assert_eq!(coffee.len(), 2);
        assert!(coffee
            .iter()
            .any(|(s, explicit)| s.section == Section::Flake && s.stem == "coffee" && *explicit));
        assert!(coffee
            .iter()
            .any(|(s, _)| s.section == Section::Packages && s.stem == "coffee"));

        // `co up zuse` selects only pkgs/zuse.
        let zuse = discover_packages(&root, &base(vec!["zuse"], false, false, false)).unwrap();
        assert_eq!(zuse.len(), 1);
        assert_eq!(zuse[0].0.section, Section::Packages);
        assert_eq!(zuse[0].0.stem, "zuse");

        // `co up flake` selects all flake inputs.
        let flake = discover_packages(&root, &base(vec!["flake"], false, false, false)).unwrap();
        assert_eq!(flake.len(), 2);
        assert!(flake
            .iter()
            .all(|(s, explicit)| s.section == Section::Flake && !*explicit));

        // `--flake-only` limits discovery to flake.lock inputs.
        let flake_only = discover_packages(&root, &base(vec![], false, false, true)).unwrap();
        assert_eq!(flake_only.len(), 2);
        assert!(flake_only.iter().all(|(s, _)| s.section == Section::Flake));

        // Qualified `flake/coffee` picks only the flake input.
        let qualified =
            discover_packages(&root, &base(vec!["flake/coffee"], false, false, false)).unwrap();
        assert_eq!(qualified.len(), 1);
        assert_eq!(qualified[0].0.section, Section::Flake);
        assert_eq!(qualified[0].0.stem, "coffee");

        let _ = std::fs::remove_dir_all(&root);
    }
}
