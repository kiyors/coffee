use super::paths::parse_duration;
use super::*;

impl Config {
    /// Parse TOML text strictly (rejecting unknown keys and wrong types) and validate it.
    pub fn parse_and_validate(text: &str, home: &Path) -> Result<(Self, Whitelist), ConfigError> {
        let cfg: Self = toml::from_str(text).map_err(|err| {
            ConfigError::new(format!(
                "coffee: invalid config.toml: {err}; fix the syntax or remove unknown keys before retrying"
            ))
        })?;
        let whitelist = cfg.validate(home)?;
        Ok((cfg, whitelist))
    }

    /// Validate version, purge bounds, project roots syntax, and whitelist patterns.
    pub fn validate(&self, home: &Path) -> Result<Whitelist, ConfigError> {
        if self.version != CONFIG_VERSION {
            return Err(ConfigError::new(format!(
                "coffee: unsupported config version {}; expected version = {CONFIG_VERSION}",
                self.version
            )));
        }

        let age = self
            .purge
            .min_age
            .as_deref()
            .unwrap_or(DEFAULT_PURGE_MIN_AGE);
        if parse_duration(age)?.as_secs() < MIN_PURGE_AGE_SECS {
            return Err(ConfigError::new(format!(
                "coffee: [purge].min_age `{}` is below the 1h minimum; set min_age to `1h` or longer",
                age
            )));
        }

        if !(MIN_PURGE_DEPTH..=MAX_PURGE_DEPTH).contains(&self.purge.max_depth) {
            return Err(ConfigError::new(format!(
                "coffee: [purge].max_depth {} must be between {MIN_PURGE_DEPTH} and {MAX_PURGE_DEPTH}",
                self.purge.max_depth
            )));
        }

        for root in &self.projects.roots {
            if root.trim().is_empty() {
                return Err(ConfigError::new(
                    "coffee: [projects].roots contains an empty entry; remove the blank path from config.toml",
                ));
            }
            let expanded = expand_home(root.trim(), home);
            if expanded.as_os_str() == "/" || expanded == home {
                return Err(ConfigError::new(format!(
                    "coffee: [projects].roots entry `{root}` is too broad; specify a dedicated subdirectory such as `~/dev`"
                )));
            }
        }

        let whitelist = Whitelist::compile(&self.clean.whitelist, home)
            .map_err(|err| ConfigError::new(err.message))?;

        Ok(whitelist)
    }

    /// Compute a stable SHA-256 fingerprint over every config field.
    pub fn fingerprint(&self) -> String {
        let encoded = serde_json::to_vec(self).expect("Config serialization is infallible");
        let digest = Sha256::digest(&encoded);
        let mut hex = String::with_capacity(71);
        hex.push_str("sha256:");
        for byte in digest {
            use fmt::Write;
            let _ = write!(&mut hex, "{byte:02x}");
        }
        hex
    }

    /// Return effective project roots (`[projects].roots` when non-empty, otherwise
    /// compiled defaults under `home`).
    pub fn effective_project_roots(&self, home: &Path) -> Vec<ResolvedProjectRoot> {
        let deny = Denylist::for_home(home);
        if self.projects.roots.is_empty() {
            return DEFAULT_PROJECT_ROOTS
                .iter()
                .map(|rel| {
                    let path = home.join(rel);
                    let is_cloud = deny.is_cloud_path(&path);
                    ResolvedProjectRoot { path, is_cloud }
                })
                .collect();
        }
        self.projects
            .roots
            .iter()
            .map(|raw| {
                let path = expand_home(raw, home);
                let is_cloud = deny.is_cloud_path(&path);
                ResolvedProjectRoot { path, is_cloud }
            })
            .collect()
    }

    /// Validate and add a project scan root, storing its canonical physical path.
    /// Rejects `/`, `$HOME`, system roots, `/nix`, `/Applications`, `/Library`,
    /// `/System`, and volume roots.
    pub fn add_project_root(
        &mut self,
        root: &Path,
        home: &Path,
    ) -> Result<ResolvedProjectRoot, ConfigError> {
        let expanded = if let Some(s) = root.to_str() {
            expand_home(s, home)
        } else {
            root.to_path_buf()
        };
        let canonical = std::fs::canonicalize(&expanded).map_err(|err| {
            ConfigError::new(format!(
                "coffee: project root `{}` could not be resolved: {err}; pass an existing directory",
                root.display()
            ))
        })?;
        if !canonical.is_dir() {
            return Err(ConfigError::new(format!(
                "coffee: project root `{}` is not a directory; pass an existing directory",
                canonical.display()
            )));
        }

        let deny = Denylist::for_home(home);
        let validated = deny
            .validate_project_scan_root(&canonical)
            .map_err(ConfigError::new)?;
        let is_cloud = deny.is_cloud_path(&validated);
        let entry = validated.to_string_lossy().into_owned();
        if !self.projects.roots.contains(&entry) {
            self.projects.roots.push(entry);
        }
        Ok(ResolvedProjectRoot {
            path: validated,
            is_cloud,
        })
    }

    /// Remove a project scan root entry (returns whether an entry was removed).
    pub fn remove_project_root(&mut self, root: &Path, home: &Path) -> bool {
        let target = root
            .to_str()
            .map(|s| expand_home(s, home))
            .unwrap_or_else(|| root.to_path_buf());
        let canon = std::fs::canonicalize(&target).ok();
        let before = self.projects.roots.len();
        self.projects.roots.retain(|entry| {
            let entry_path = expand_home(entry, home);
            let entry_canon = std::fs::canonicalize(&entry_path).ok();
            entry_path != target
                && canon.as_deref() != Some(entry_path.as_path())
                && !(canon.is_some() && canon == entry_canon)
        });
        self.projects.roots.len() < before
    }

    /// Validate and add an additive whitelist protection pattern.
    pub fn add_whitelist_pattern(&mut self, pattern: &str, home: &Path) -> Result<(), ConfigError> {
        let _ = crate::safety::whitelist::WhitelistRule::compile(pattern, home)
            .map_err(|err| ConfigError::new(err.message))?;
        if !self
            .clean
            .whitelist
            .iter()
            .any(|existing| existing == pattern)
        {
            self.clean.whitelist.push(pattern.to_string());
        }
        Ok(())
    }

    /// Remove an exact whitelist pattern (returns whether an entry was removed).
    pub fn remove_whitelist_pattern(&mut self, pattern: &str) -> bool {
        let before = self.clean.whitelist.len();
        self.clean.whitelist.retain(|existing| existing != pattern);
        self.clean.whitelist.len() < before
    }

    /// Serialize this config and write it atomically via temp file + sync + rename.
    pub fn write_atomic(&self, path: &Path, home: &Path) -> Result<String, ConfigError> {
        let _ = self.validate(home)?;
        let encoded = toml::to_string_pretty(self).map_err(|err| {
            ConfigError::new(format!("coffee: failed to serialize config.toml: {err}"))
        })?;

        let parent = match path.parent() {
            Some(p) if !p.as_os_str().is_empty() => p,
            Some(_) => Path::new("."),
            None => {
                return Err(ConfigError::new(format!(
                    "coffee: config path `{}` has no parent directory",
                    path.display()
                )));
            }
        };
        std::fs::create_dir_all(parent).map_err(|err| {
            ConfigError::new(format!(
                "coffee: failed to create config directory `{}`: {err}",
                parent.display()
            ))
        })?;

        let existing_mode = std::fs::symlink_metadata(path).ok().map(|m| {
            use std::os::unix::fs::PermissionsExt;
            m.permissions().mode() & 0o777
        });
        let pid = std::process::id();
        let mut attempt = 0u32;
        let (tmp_path, mut file) = loop {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let candidate = parent.join(format!(".config.toml.tmp.{pid}.{nanos}.{attempt}"));
            let mut opts = std::fs::OpenOptions::new();
            opts.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                opts.mode(existing_mode.unwrap_or(0o600));
            }
            match opts.open(&candidate) {
                Ok(f) => break (candidate, f),
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists && attempt < 16 => {
                    attempt += 1;
                }
                Err(err) => {
                    return Err(ConfigError::new(format!(
                        "coffee: failed to create temporary config `{}`: {err}",
                        candidate.display()
                    )));
                }
            }
        };

        if let Err(err) = file
            .write_all(encoded.as_bytes())
            .and_then(|()| file.sync_all())
        {
            let _ = std::fs::remove_file(&tmp_path);
            return Err(ConfigError::new(format!(
                "coffee: failed to write temporary config `{}`: {err}",
                tmp_path.display()
            )));
        }
        drop(file);

        std::fs::rename(&tmp_path, path).map_err(|err| {
            let _ = std::fs::remove_file(&tmp_path);
            ConfigError::new(format!(
                "coffee: failed to replace `{}` atomically: {err}",
                path.display()
            ))
        })?;
        // Best-effort directory fsync so the rename is durable across crashes.
        if let Ok(dir) = std::fs::File::open(parent) {
            let _ = dir.sync_all();
        }

        Ok(self.fingerprint())
    }
}

pub fn expand_home(raw: &str, home: &Path) -> PathBuf {
    if raw == "~" {
        return home.to_path_buf();
    }
    if let Some(rest) = raw.strip_prefix("~/") {
        return home.join(rest);
    }
    PathBuf::from(raw)
}
