use super::*;

/// Resolve coffee's own config path from explicit env values.
/// Never consults `~/.config/mole/*`.
pub fn config_path_from(
    xdg_config_home: Option<&Path>,
    home: Option<&Path>,
) -> Result<PathBuf, ConfigError> {
    if let Some(xdg) = xdg_config_home.filter(|p| !p.as_os_str().is_empty()) {
        return Ok(xdg.join("coffee").join("config.toml"));
    }
    if let Some(home) = home.filter(|p| !p.as_os_str().is_empty()) {
        return Ok(home.join(".config").join("coffee").join("config.toml"));
    }
    Err(ConfigError::new(
        "coffee: neither XDG_CONFIG_HOME nor HOME is set; set HOME before running coffee",
    ))
}

/// Resolve coffee's config path from the current process environment.
pub fn default_config_path() -> Result<PathBuf, ConfigError> {
    let xdg = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from);
    let home = std::env::var_os("HOME").map(PathBuf::from);
    config_path_from(xdg.as_deref(), home.as_deref())
}

/// Parse a non-negative duration string supporting `s`, `m`, `h`, `d`, `w` suffixes.
pub fn parse_duration(input: &str) -> Result<Duration, ConfigError> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err(ConfigError::new(
            "coffee: duration cannot be empty; use a value such as `1h`, `24h`, or `7d`",
        ));
    }
    let split = trimmed
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(trimmed.len());
    let (num_str, unit) = trimmed.split_at(split);
    if num_str.is_empty() {
        return Err(ConfigError::new(format!(
            "coffee: invalid duration `{input}`; start with a number followed by `s`, `m`, `h`, `d`, or `w`"
        )));
    }
    let value: u64 = num_str.parse().map_err(|_| {
        ConfigError::new(format!(
            "coffee: duration `{input}` is out of range; use a smaller value"
        ))
    })?;
    let multiplier = match unit {
        "s" => 1u64,
        "m" => 60,
        "h" => 3600,
        "d" => 86_400,
        "w" => 604_800,
        "" => {
            return Err(ConfigError::new(format!(
                "coffee: duration `{input}` is missing a unit; use `s`, `m`, `h`, `d`, or `w` (for example `7d`)"
            )));
        }
        other => {
            return Err(ConfigError::new(format!(
                "coffee: unsupported duration unit `{other}` in `{input}`; use `s`, `m`, `h`, `d`, or `w`"
            )));
        }
    };
    let secs = value.checked_mul(multiplier).ok_or_else(|| {
        ConfigError::new(format!(
            "coffee: duration `{input}` overflows supported range; use a smaller value"
        ))
    })?;
    Ok(Duration::from_secs(secs))
}
