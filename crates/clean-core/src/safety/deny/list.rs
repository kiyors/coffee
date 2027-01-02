use super::paths::{
    is_app_bundle_path, is_equal_or_ancestor_norm, is_equal_or_beneath_norm,
    is_strictly_beneath_norm, is_volume_root, normalize_lexical, resolve_physical_best_effort,
};
use super::*;

impl Denylist {
    /// Build the compiled hard denylist for `home`.
    pub fn for_home(home: &Path) -> Self {
        let home_norm = normalize_lexical(home);

        let mut rules = vec![
            // System and OS root paths.
            DenyRule {
                path: PathBuf::from("/"),
                mode: MatchMode::ExactOrAncestor,
                label: "filesystem root",
            },
            DenyRule {
                path: PathBuf::from("/System"),
                mode: MatchMode::SubtreeAndAncestor,
                label: "system directory",
            },
            DenyRule {
                path: PathBuf::from("/System/Volumes/Preboot"),
                mode: MatchMode::SubtreeAndAncestor,
                label: "preboot volume",
            },
            DenyRule {
                path: PathBuf::from("/Library"),
                mode: MatchMode::ExactOrAncestor,
                label: "system library",
            },
            DenyRule {
                path: PathBuf::from("/Applications"),
                mode: MatchMode::SubtreeAndAncestor,
                label: "applications directory",
            },
            DenyRule {
                path: PathBuf::from("/usr"),
                mode: MatchMode::SubtreeAndAncestor,
                label: "system usr",
            },
            DenyRule {
                path: PathBuf::from("/bin"),
                mode: MatchMode::SubtreeAndAncestor,
                label: "system bin",
            },
            DenyRule {
                path: PathBuf::from("/sbin"),
                mode: MatchMode::SubtreeAndAncestor,
                label: "system sbin",
            },
            DenyRule {
                path: PathBuf::from("/private"),
                mode: MatchMode::ExactOrAncestor,
                label: "private root",
            },
            DenyRule {
                path: PathBuf::from("/etc"),
                mode: MatchMode::SubtreeAndAncestor,
                label: "system etc",
            },
            DenyRule {
                path: PathBuf::from("/var"),
                mode: MatchMode::ExactOrAncestor,
                label: "system var",
            },
            DenyRule {
                path: PathBuf::from("/dev"),
                mode: MatchMode::SubtreeAndAncestor,
                label: "device nodes",
            },
            DenyRule {
                path: PathBuf::from("/proc"),
                mode: MatchMode::SubtreeAndAncestor,
                label: "proc filesystem",
            },
            DenyRule {
                path: PathBuf::from("/sys"),
                mode: MatchMode::SubtreeAndAncestor,
                label: "sysfs filesystem",
            },
            DenyRule {
                path: PathBuf::from("/boot"),
                mode: MatchMode::SubtreeAndAncestor,
                label: "boot directory",
            },
            DenyRule {
                path: PathBuf::from("/run"),
                mode: MatchMode::SubtreeAndAncestor,
                label: "runtime directory",
            },
            DenyRule {
                path: PathBuf::from("/nix/store"),
                mode: MatchMode::SubtreeAndAncestor,
                label: "nix store",
            },
            DenyRule {
                path: PathBuf::from("/Volumes"),
                mode: MatchMode::ExactOrAncestor,
                label: "volumes root",
            },
            // Home directory and protected user subdirectories.
            DenyRule {
                path: home_norm.clone(),
                mode: MatchMode::ExactOrAncestor,
                label: "home directory",
            },
            DenyRule {
                path: home_norm.join("Library"),
                mode: MatchMode::ExactOrAncestor,
                label: "user Library",
            },
            DenyRule {
                path: home_norm.join("Library/Application Support"),
                mode: MatchMode::ExactOrAncestor,
                label: "user Application Support",
            },
            DenyRule {
                path: home_norm.join("Library/Caches"),
                mode: MatchMode::ExactOrAncestor,
                label: "user Caches",
            },
            DenyRule {
                path: home_norm.join("Library/Containers"),
                mode: MatchMode::ExactOrAncestor,
                label: "user Containers",
            },
            DenyRule {
                path: home_norm.join("Library/Group Containers"),
                mode: MatchMode::SubtreeAndAncestor,
                label: "user Group Containers",
            },
            DenyRule {
                path: home_norm.join("Library/Keychains"),
                mode: MatchMode::SubtreeAndAncestor,
                label: "user Keychains",
            },
            DenyRule {
                path: home_norm.join("Library/Mail"),
                mode: MatchMode::SubtreeAndAncestor,
                label: "user Mail",
            },
            DenyRule {
                path: home_norm.join("Library/Messages"),
                mode: MatchMode::SubtreeAndAncestor,
                label: "user Messages",
            },
            DenyRule {
                path: home_norm.join("Library/Safari"),
                mode: MatchMode::SubtreeAndAncestor,
                label: "user Safari",
            },
            DenyRule {
                path: home_norm.join("Documents"),
                mode: MatchMode::SubtreeAndAncestor,
                label: "user Documents",
            },
            DenyRule {
                path: home_norm.join("Desktop"),
                mode: MatchMode::SubtreeAndAncestor,
                label: "user Desktop",
            },
            DenyRule {
                path: home_norm.join("Downloads"),
                mode: MatchMode::SubtreeAndAncestor,
                label: "user Downloads",
            },
            DenyRule {
                path: home_norm.join("Pictures"),
                mode: MatchMode::SubtreeAndAncestor,
                label: "user Pictures",
            },
            DenyRule {
                path: home_norm.join("Movies"),
                mode: MatchMode::SubtreeAndAncestor,
                label: "user Movies",
            },
            DenyRule {
                path: home_norm.join("Music"),
                mode: MatchMode::SubtreeAndAncestor,
                label: "user Music",
            },
            DenyRule {
                path: home_norm.join(".ssh"),
                mode: MatchMode::SubtreeAndAncestor,
                label: "SSH keys",
            },
            DenyRule {
                path: home_norm.join(".gnupg"),
                mode: MatchMode::SubtreeAndAncestor,
                label: "GnuPG keys",
            },
            DenyRule {
                path: home_norm.join(".aws"),
                mode: MatchMode::SubtreeAndAncestor,
                label: "AWS credentials",
            },
            DenyRule {
                path: home_norm.join(".config/sops"),
                mode: MatchMode::SubtreeAndAncestor,
                label: "SOPS secrets",
            },
            DenyRule {
                path: home_norm.join(".local/share/keyrings"),
                mode: MatchMode::SubtreeAndAncestor,
                label: "user keyrings",
            },
            DenyRule {
                path: home_norm.join(".password-store"),
                mode: MatchMode::SubtreeAndAncestor,
                label: "password store",
            },
            DenyRule {
                path: home_norm.join(".Trash"),
                mode: MatchMode::SubtreeAndAncestor,
                label: "user Trash",
            },
            DenyRule {
                path: home_norm.join(".local/share/Trash"),
                mode: MatchMode::SubtreeAndAncestor,
                label: "user Trash",
            },
        ];

        // Protect a custom `$XDG_DATA_HOME/Trash` as well (matches `resolve_user_trash_dir`).
        if let Some(xdg_data) = std::env::var_os("XDG_DATA_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
        {
            let xdg_trash = normalize_lexical(&xdg_data.join("Trash"));
            if xdg_trash != home_norm.join(".local/share/Trash") {
                rules.push(DenyRule {
                    path: xdg_trash,
                    mode: MatchMode::SubtreeAndAncestor,
                    label: "user Trash",
                });
            }
        }

        let home_phys = resolve_physical_best_effort(&home_norm);

        let mut cloud_roots = Vec::with_capacity(HOME_CLOUD_SUBDIRS.len());
        let mut cloud_roots_phys = Vec::with_capacity(HOME_CLOUD_SUBDIRS.len());
        for sub in HOME_CLOUD_SUBDIRS {
            let root = home_norm.join(sub);
            let phys = resolve_physical_best_effort(&root);
            cloud_roots.push(root);
            cloud_roots_phys.push(phys);
        }

        // Canonicalize rules that exist on this host (for example `/etc` -> `/private/etc`
        // on macOS) so symlinked system roots are caught physically as well.
        let mut extra = Vec::new();
        for rule in &rules {
            if let Ok(phys) = std::fs::canonicalize(&rule.path) {
                if phys != rule.path {
                    extra.push(DenyRule {
                        path: phys,
                        mode: rule.mode,
                        label: rule.label,
                    });
                }
            }
        }
        rules.extend(extra);

        Self {
            rules,
            cloud_roots,
            cloud_roots_phys,
            home: home_norm,
            home_phys,
        }
    }

    pub fn home(&self) -> &Path {
        &self.home
    }

    /// Return the cloud roots known to this denylist.
    pub fn cloud_roots(&self) -> &[PathBuf] {
        &self.cloud_roots
    }

    /// Whether `path` (lexically or physically) lies at or beneath a known cloud root.
    pub fn is_cloud_path(&self, path: &Path) -> bool {
        let lex = normalize_lexical(path);
        let phys = resolve_physical_best_effort(&lex);
        self.cloud_roots
            .iter()
            .zip(self.cloud_roots_phys.iter())
            .any(|(root, root_phys)| {
                is_equal_or_beneath_norm(&lex, root)
                    || is_equal_or_beneath_norm(&phys, root)
                    || is_equal_or_beneath_norm(&phys, root_phys)
            })
    }

    /// Fast variant of [`Self::is_cloud_path`] when `path` is already physically resolved
    /// (for example during an `O_NOFOLLOW` traversal under a canonicalized root).
    pub fn is_cloud_path_physical(&self, phys: &Path) -> bool {
        self.cloud_roots
            .iter()
            .zip(self.cloud_roots_phys.iter())
            .any(|(root, root_phys)| {
                is_equal_or_beneath_norm(phys, root) || is_equal_or_beneath_norm(phys, root_phys)
            })
    }

    /// Only the directory entry is unlinked. Protect the physical parent,
    /// but never give permission to operate on the link destination.
    pub fn check_link_entry(&self, path: &Path) -> Option<DenyMatch> {
        self.check_link_entry_with_ctx(path, DenyContext::default())
    }

    /// Like [`Self::check_link_entry`], but honors contextual exceptions such
    /// as `allow_trash_contents`. Never resolves or checks the link destination.
    pub fn check_link_entry_with_ctx(&self, path: &Path, ctx: DenyContext) -> Option<DenyMatch> {
        let lex = normalize_lexical(path);
        self.check_one(&lex, ctx, false).or_else(|| {
            let parent = resolve_physical_best_effort(lex.parent()?);
            self.check_one(&parent.join(lex.file_name()?), ctx, true)
        })
    }

    /// Check `path` against the denylist using both its lexical and physical forms.
    pub fn check(&self, path: &Path, ctx: DenyContext) -> Option<DenyMatch> {
        let lex = normalize_lexical(path);
        let phys = resolve_physical_best_effort(&lex);

        if let Some(m) = self.check_one(&lex, ctx, false) {
            return Some(m);
        }
        if phys != lex {
            if let Some(m) = self.check_one(&phys, ctx, true) {
                return Some(m);
            }
        }
        None
    }

    /// Check an already-canonicalized physical path against the denylist without
    /// invoking `std::fs::canonicalize`.
    pub fn check_physical(&self, phys: &Path, ctx: DenyContext) -> Option<DenyMatch> {
        self.check_one(phys, ctx, true)
    }

    fn check_one(
        &self,
        candidate: &Path,
        ctx: DenyContext,
        via_physical: bool,
    ) -> Option<DenyMatch> {
        for rule in &self.rules {
            let matched = match rule.mode {
                MatchMode::ExactOrAncestor => is_equal_or_ancestor_norm(candidate, &rule.path),
                MatchMode::SubtreeAndAncestor => {
                    if is_equal_or_ancestor_norm(candidate, &rule.path) {
                        true
                    } else if is_strictly_beneath_norm(candidate, &rule.path) {
                        !(self.is_scoped_exception(candidate, rule, ctx))
                    } else {
                        false
                    }
                }
            };
            if matched {
                return Some(DenyMatch {
                    matched_rule: rule.path.clone(),
                    mode: rule.mode,
                    label: rule.label,
                    via_physical_path: via_physical,
                });
            }
        }

        if !ctx.allow_cloud {
            for (root, root_phys) in self.cloud_roots.iter().zip(self.cloud_roots_phys.iter()) {
                for r in [root, root_phys] {
                    if is_equal_or_ancestor_norm(candidate, r)
                        || is_strictly_beneath_norm(candidate, r)
                    {
                        return Some(DenyMatch {
                            matched_rule: r.clone(),
                            mode: MatchMode::SubtreeAndAncestor,
                            label: "cloud-synced root",
                            via_physical_path: via_physical,
                        });
                    }
                }
            }
        } else {
            // Even with `--allow-cloud`, never delete a cloud root itself or its ancestor.
            for (root, root_phys) in self.cloud_roots.iter().zip(self.cloud_roots_phys.iter()) {
                for r in [root, root_phys] {
                    if is_equal_or_ancestor_norm(candidate, r) {
                        return Some(DenyMatch {
                            matched_rule: r.clone(),
                            mode: MatchMode::ExactOrAncestor,
                            label: "cloud-synced root",
                            via_physical_path: via_physical,
                        });
                    }
                }
            }
        }

        None
    }

    fn is_scoped_exception(&self, candidate: &Path, rule: &DenyRule, ctx: DenyContext) -> bool {
        if ctx.allow_app_bundle && rule.label == "applications directory" {
            // Only an explicit `.app` bundle strictly under `/Applications`.
            return is_app_bundle_path(candidate, &rule.path);
        }
        if ctx.allow_trash_contents && rule.label == "user Trash" {
            return is_strictly_beneath_norm(candidate, &rule.path);
        }
        if ctx.allow_media_contents {
            let bases = [&self.home, &self.home_phys];
            if rule.label == "user Group Containers" {
                return bases.iter().any(|home| {
                    is_strictly_beneath_norm(
                        candidate,
                        &home.join(
                            "Library/Group Containers/group.net.whatsapp.WhatsApp.shared/Message/Media",
                        ),
                    )
                });
            }
            if rule.label == "user Downloads" {
                return bases.iter().any(|home| {
                    [
                        "Downloads/WhatsApp",
                        "Downloads/WhatsApp/Delete",
                        "Downloads/Delete",
                    ]
                    .iter()
                    .any(|rel| is_strictly_beneath_norm(candidate, &home.join(rel)))
                });
            }
        }
        false
    }

    /// Validate whether `root` may be registered as a project scan root (`[projects].roots`).
    ///
    /// Rejects `/`, `$HOME`, system directories, `/nix`, `/Applications`, `/Library`,
    /// `/System`, and direct volume roots (`/Volumes` or `/Volumes/<name>`).
    pub fn validate_project_scan_root(&self, root: &Path) -> Result<PathBuf, String> {
        let lex = normalize_lexical(root);
        let phys = resolve_physical_best_effort(&lex);

        for candidate in [&lex, &phys] {
            if !candidate.is_absolute() {
                return Err(format!(
                    "coffee: project root `{}` must be an absolute path; pass an existing directory path",
                    root.display()
                ));
            }
            if candidate == Path::new("/") {
                return Err("coffee: `/` cannot be added as a project scan root; choose a subdirectory such as `~/dev`".into());
            }
            if *candidate == self.home || *candidate == self.home_phys {
                return Err("coffee: your home directory cannot be added as a project scan root; choose a subdirectory such as `~/dev`".into());
            }
            if is_volume_root(candidate) {
                return Err(format!(
                    "coffee: volume root `{}` cannot be added as a project scan root; choose a subdirectory inside it",
                    root.display()
                ));
            }
            for forbidden in [
                "/nix",
                "/Applications",
                "/Library",
                "/System",
                "/usr",
                "/bin",
                "/sbin",
                "/etc",
                "/private/etc",
                "/dev",
                "/proc",
                "/sys",
                "/boot",
                "/lib",
                "/lib64",
            ] {
                let f = Path::new(forbidden);
                if is_equal_or_beneath_norm(candidate, f) {
                    return Err(format!(
                        "coffee: `{}` is inside protected system root `{forbidden}` and cannot be a project scan root",
                        root.display()
                    ));
                }
            }
        }
        Ok(phys)
    }

    /// Returns the immutable compiled rule list (useful for inspection and tests).
    pub fn rules(&self) -> &[DenyRule] {
        &self.rules
    }
}
