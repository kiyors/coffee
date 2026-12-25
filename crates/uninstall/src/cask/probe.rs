use super::*;

/// Probe installed Homebrew casks read-only using `brew list --cask --versions`
/// and (when available) `brew info --cask --json=v2 --installed` for exact `.app` mapping.
pub fn probe_installed_casks(
    runner: &dyn CaskRunner,
    timeout: Duration,
    cancel: Option<&AtomicBool>,
) -> CaskInventory {
    let list_args = vec![
        "list".to_string(),
        "--cask".to_string(),
        "--versions".to_string(),
    ];
    let list_out = match runner.run(&list_args, timeout, cancel) {
        Ok(out) => out,
        Err(reason) => return CaskInventory::ProbeFailed { reason },
    };
    if list_out.not_found {
        return CaskInventory::Unavailable;
    }
    if list_out.timed_out {
        return CaskInventory::ProbeFailed {
            reason: "coffee: `brew list --cask --versions` timed out".to_string(),
        };
    }
    if list_out.cancelled {
        return CaskInventory::ProbeFailed {
            reason: "coffee: `brew list --cask --versions` was cancelled".to_string(),
        };
    }
    if !list_out.succeeded() {
        let stderr = list_out.stderr_lossy();
        return CaskInventory::ProbeFailed {
            reason: format!(
                "coffee: `brew list --cask --versions` failed (exit {:?}): {}",
                list_out.exit_code,
                stderr.trim()
            ),
        };
    }

    let mut casks = match parse_brew_list_cask_versions(&list_out.stdout_lossy()) {
        Ok(list) => list,
        Err(reason) => return CaskInventory::ProbeFailed { reason },
    };
    if casks.is_empty() {
        return CaskInventory::Available(casks);
    }

    // Require complete artifact metadata from via `brew info --cask --json=v2 --installed`.
    let info_args = vec![
        "info".to_string(),
        "--cask".to_string(),
        "--json=v2".to_string(),
        "--installed".to_string(),
    ];
    let map = match runner.run(&info_args, timeout, cancel).and_then(|output| {
        if !output.succeeded() {
            return Err("coffee: cannot verify Homebrew cask artifacts; inspect brew info --cask --json=v2 --installed".into());
        }
        parse_brew_cask_info_json(&output.stdout_lossy())
    }) {
        Ok(map) => map,
        Err(reason) => return CaskInventory::ProbeFailed { reason },
    };
    if map.len() != casks.len() {
        return CaskInventory::ProbeFailed {
            reason: "coffee: Homebrew inventory changed between probes. Rerun discovery.".into(),
        };
    }
    for cask in &mut casks {
        let Some(apps) = map.get(&cask.token) else {
            return CaskInventory::ProbeFailed {
                reason: format!(
                    "coffee: incomplete cask metadata for {}; retry after checking Homebrew",
                    cask.token
                ),
            };
        };
        cask.app_bundles.clone_from(apps);
    }
    CaskInventory::Available(casks)
}

/// Parse `brew list --cask --versions` output (`<token> <version>...`).
pub fn parse_brew_list_cask_versions(output: &str) -> Result<Vec<InstalledCask>, String> {
    let mut casks = Vec::new();
    for raw_line in output.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        let mut parts = line.split_whitespace();
        let Some(token) = parts.next() else {
            continue;
        };
        if !is_valid_cask_token(token) {
            return Err(format!(
                "coffee: unexpected Homebrew cask token `{token}` in `brew list --cask --versions`"
            ));
        }
        let version = parts.next().map(str::to_string);
        if version.is_none() || casks.iter().any(|c: &InstalledCask| c.token == token) {
            return Err(
                "coffee: missing version or duplicate cask. Inspect brew list --cask --versions."
                    .into(),
            );
        }
        casks.push(InstalledCask {
            token: token.to_string(),
            version,
            app_bundles: Vec::new(),
        });
    }
    Ok(casks)
}

/// Parse `brew info --cask --json=v2 --installed` output into `token -> [.app basenames]`.
pub fn parse_brew_cask_info_json(json_text: &str) -> Result<BTreeMap<String, Vec<String>>, String> {
    let value: serde_json::Value = serde_json::from_str(json_text)
        .map_err(|err| format!("coffee: failed to parse brew cask JSON: {err}"))?;
    let mut map = BTreeMap::new();
    let Some(casks) = value.get("casks").and_then(serde_json::Value::as_array) else {
        return Err("coffee: brew cask JSON missing `casks` array".to_string());
    };
    let invalid = || {
        "coffee: incomplete or ambiguous Homebrew app metadata. Inspect brew info --cask --json=v2 --installed.".to_string()
    };
    for cask in casks {
        let token = cask
            .get("token")
            .and_then(serde_json::Value::as_str)
            .filter(|tok| is_valid_cask_token(tok))
            .ok_or_else(invalid)?;
        let artifacts = cask
            .get("artifacts")
            .and_then(serde_json::Value::as_array)
            .ok_or_else(invalid)?;
        let mut apps = Vec::new();
        for artifact in artifacts {
            let artifact = artifact
                .as_object()
                .filter(|a| !a.is_empty())
                .ok_or_else(invalid)?;
            let Some(raw) = artifact.get("app") else {
                continue;
            };
            let fields = raw.as_array().ok_or_else(invalid)?;
            let source = fields
                .first()
                .and_then(serde_json::Value::as_str)
                .ok_or_else(invalid)?;
            let name = match &fields[1..] {
                [] => Path::new(source)
                    .file_name()
                    .and_then(|s| s.to_str())
                    .ok_or_else(invalid)?,
                [options] => {
                    let options = options.as_object().ok_or_else(invalid)?;
                    match options.get("target") {
                        Some(target) => target.as_str().ok_or_else(invalid)?,
                        None => Path::new(source)
                            .file_name()
                            .and_then(|s| s.to_str())
                            .ok_or_else(invalid)?,
                    }
                }
                _ => return Err(invalid()),
            };
            if name.contains('/')
                || !name.ends_with(".app")
                || name.len() <= 4
                || name.chars().any(char::is_control)
            {
                return Err(invalid());
            }
            apps.push(name.to_owned());
        }
        if map.insert(token.to_owned(), apps).is_some() {
            return Err(invalid());
        }
    }
    Ok(map)
}
