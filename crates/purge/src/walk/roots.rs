use super::*;

/// Source of an effective scan root.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RootSource {
    Cli,
    Config,
    Default,
}

/// Resolved effective scan root ready for validation and walking.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectiveRoot {
    pub lexical: PathBuf,
    pub physical: PathBuf,
    pub is_cloud: bool,
    pub source: RootSource,
}

/// Result of resolving effective purge scan roots.
#[derive(Debug, Clone, Default)]
pub struct ResolvedRoots {
    pub roots: Vec<EffectiveRoot>,
    pub warnings: Vec<Warning>,
}

/// Resolve effective scan roots using section 7.3 precedence:
/// CLI positional roots > config `[projects].roots` (if non-empty) > compiled default 15 roots.
///
/// Validates every effective root with [`Denylist::validate_project_scan_root`].
/// Cloud roots fail closed unless `allow_cloud` is true. Compiled defaults skip missing dirs.
pub fn resolve_effective_roots(
    cli_roots: &[PathBuf],
    config: &Config,
    home: &Path,
    allow_cloud: bool,
) -> Result<ResolvedRoots, String> {
    let deny = Denylist::for_home(home);
    let mut warnings = Vec::new();
    let mut out = Vec::new();
    let mut seen_phys = BTreeSet::new();

    let (candidates, source): (Vec<PathBuf>, RootSource) = if !cli_roots.is_empty() {
        let list = cli_roots
            .iter()
            .map(|p| {
                p.to_str()
                    .map(|s| expand_home(s, home))
                    .unwrap_or_else(|| p.clone())
            })
            .collect();
        (list, RootSource::Cli)
    } else if !config.projects.roots.is_empty() {
        let list = config
            .projects
            .roots
            .iter()
            .map(|raw| expand_home(raw, home))
            .collect();
        (list, RootSource::Config)
    } else {
        let list = DEFAULT_PROJECT_ROOTS
            .iter()
            .map(|rel| home.join(rel))
            .collect();
        (list, RootSource::Default)
    };

    for lexical in candidates {
        let exists = lexical.exists();
        if !exists {
            if source == RootSource::Default {
                continue;
            }
            return Err(format!(
                "coffee: project root `{}` does not exist; create it or pass an existing directory",
                lexical.display()
            ));
        }

        let physical = std::fs::canonicalize(&lexical).map_err(|err| {
            format!(
                "coffee: project root `{}` could not be resolved: {err}; check permissions and path",
                lexical.display()
            )
        })?;
        if !physical.is_dir() {
            return Err(format!(
                "coffee: project root `{}` is not a directory; pass an existing directory",
                lexical.display()
            ));
        }

        let validated = deny.validate_project_scan_root(&physical)?;
        let is_cloud = deny.is_cloud_path(&lexical) || deny.is_cloud_path(&validated);

        if is_cloud {
            if source == RootSource::Default {
                // Compiled defaults never auto-discover cloud-synced roots.
                continue;
            }
            if !allow_cloud {
                return Err(format!(
                    "coffee: project root `{}` is under a cloud-synced directory; pass --allow-cloud to scan it (cloud/dataless guards remain active)",
                    lexical.display()
                ));
            }
            warnings.push(Warning {
                scope: Some(Scope::Purge),
                code: "cloud-root-allowed".to_string(),
                message: format!(
                    "scanning cloud-synced root `{}` due to --allow-cloud; dataless files are still kept",
                    validated.display()
                ),
            });
        }

        if seen_phys.insert(validated.clone()) {
            out.push(EffectiveRoot {
                lexical,
                physical: validated,
                is_cloud,
                source,
            });
        }
    }

    Ok(ResolvedRoots {
        roots: out,
        warnings,
    })
}
