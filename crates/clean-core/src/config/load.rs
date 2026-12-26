use super::*;

const MAX_CONFIG_BYTES: u64 = 1024 * 1024;

/// Load and validate a config file that must exist and be readable.
pub fn load_from_path(path: &Path, home: &Path) -> Result<ConfigSnapshot, ConfigError> {
    let text = crate::fs_util::read_string_bounded(path, MAX_CONFIG_BYTES).map_err(|err| {
        ConfigError::new(format!(
            "coffee: failed to read config `{}`: {err}; fix permissions or path before running cleanup",
            path.display()
        ))
    })?;
    let (config, whitelist) = Config::parse_and_validate(&text, home)?;
    let fingerprint = config.fingerprint();
    Ok(ConfigSnapshot {
        config,
        whitelist,
        fingerprint,
        source_path: Some(path.to_path_buf()),
        loaded_from_disk: true,
    })
}

/// Load config if present; return validated defaults only when the file does not exist.
/// Permission errors, invalid TOML, unknown keys, and bad whitelist patterns fail closed.
pub fn load_optional(path: &Path, home: &Path) -> Result<ConfigSnapshot, ConfigError> {
    match crate::fs_util::read_string_bounded(path, MAX_CONFIG_BYTES) {
        Ok(text) => {
            let (config, whitelist) = Config::parse_and_validate(&text, home)?;
            let fingerprint = config.fingerprint();
            Ok(ConfigSnapshot {
                config,
                whitelist,
                fingerprint,
                source_path: Some(path.to_path_buf()),
                loaded_from_disk: true,
            })
        }
        // A dangling config symlink must never silently disable the whitelist.
        Err(err) if err.kind() == std::io::ErrorKind::NotFound
            && std::fs::symlink_metadata(path).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound) => {
            let config = Config::default();
            let whitelist = config.validate(home)?;
            let fingerprint = config.fingerprint();
            Ok(ConfigSnapshot {
                config,
                whitelist,
                fingerprint,
                source_path: Some(path.to_path_buf()),
                loaded_from_disk: false,
            })
        }
        Err(err) => Err(ConfigError::new(format!(
            "coffee: failed to read config `{}`: {err}; fix file permissions before running cleanup",
            path.display()
        ))),
    }
}
