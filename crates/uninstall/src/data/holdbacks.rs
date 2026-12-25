use super::*;

/// Return `Some(reason)` if `path` is a holdback that must NEVER be auto-selected
/// (even with `--with-data` or `--yes`).
pub fn holdback_reason(home: &Path, path: &Path, app: &InstalledApp) -> Option<String> {
    let lex = normalize_lexical(path);
    let phys = resolve_physical_best_effort(&lex);

    // Hard shared/protected roots and everything beneath them.
    let always_holdback_roots = [
        (
            home.join("Library/Group Containers"),
            "Group Container (shared/holdback — never auto-selected)",
        ),
        (
            home.join("Library/Application Support/Steam"),
            "Steam Application Support root and descendants (holdback)",
        ),
        (
            home.join("Library/Unity"),
            "shared Unity library root (holdback)",
        ),
        (
            home.join("Library/Application Support/Epic"),
            "shared Epic Games root (holdback)",
        ),
        (
            home.join("Library/Safari"),
            "Safari browser data (holdback)",
        ),
        (home.join("Library/Cookies"), "Cookie store (holdback)"),
        (
            home.join("Library/Keychains"),
            "Keychain store (protected holdback)",
        ),
        (home.join("Library/Mail"), "Mail store (protected holdback)"),
        (
            home.join("Library/Messages"),
            "Messages store (protected holdback)",
        ),
    ];

    for (root, reason) in always_holdback_roots {
        let root_lex = normalize_lexical(&root);
        let root_phys = resolve_physical_best_effort(&root_lex);
        if is_equal_or_beneath(&lex, &root_lex)
            || is_equal_or_beneath(&phys, &root_lex)
            || is_equal_or_beneath(&phys, &root_phys)
        {
            return Some(reason.to_string());
        }
    }

    let path_lower = lex.to_string_lossy().to_ascii_lowercase();
    let file_lower = lex
        .file_name()
        .map(|n| n.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    let bid_lower = app.bundle_id.as_deref().unwrap_or("").to_ascii_lowercase();
    let stem_lower = app.stem.to_ascii_lowercase();

    // Browser profile roots and WebKit/HTTPStorage/Cookie stores.
    let is_browser_app = BROWSER_MARKERS.iter().any(|m| {
        let ml = m.to_ascii_lowercase();
        bid_lower == ml || bid_lower.starts_with(&format!("{ml}.")) || stem_lower == ml
    });
    if is_browser_app
        && (path_lower.contains("/application support/")
            || path_lower.contains("/webkit/")
            || path_lower.contains("/httpstorages/")
            || path_lower.contains("/cookies")
            || file_lower.ends_with(".binarycookies"))
    {
        return Some(
            "browser profile / WebKit / HTTPStorage / Cookie store (holdback)".to_string(),
        );
    }

    // Direct WebKit/HTTPStorage/Cookie stores for known browsers even if app name differs.
    if (path_lower.contains("/webkit/")
        || path_lower.contains("/httpstorages/")
        || file_lower.ends_with(".binarycookies"))
        && BROWSER_MARKERS.iter().any(|m| {
            let ml = m.to_ascii_lowercase();
            file_lower.contains(&ml)
        })
    {
        return Some("browser WebKit / HTTPStorage / Cookie store (holdback)".to_string());
    }

    // Game / ROM libraries.
    if path_lower.contains("/application support/") || path_lower.contains("/containers/") {
        if GAME_ROM_MARKERS.iter().any(|m| {
            file_lower == *m || file_lower.starts_with(&format!("{m}.")) || stem_lower == *m
        }) && !is_cache_only_path(&path_lower)
        {
            return Some("game/ROM library (holdback)".to_string());
        }
        if VM_MARKERS.iter().any(|m| {
            file_lower == *m || file_lower.starts_with(&format!("{m}.")) || bid_lower == *m
        }) && !is_cache_only_path(&path_lower)
        {
            return Some("VM library (holdback)".to_string());
        }
        if MODEL_STORE_MARKERS
            .iter()
            .any(|m| matches_marker_boundary(&file_lower, m) || bid_lower == *m)
            && !is_cache_only_path(&path_lower)
        {
            return Some("legacy local model store (holdback)".to_string());
        }
    }

    // Legacy model store home directory roots (e.g. ~/.lmstudio, ~/.ollama).
    if let Ok(rel) = lex.strip_prefix(normalize_lexical(home)) {
        if let Some(first) = rel.components().next() {
            let first_l = first.as_os_str().to_string_lossy().to_ascii_lowercase();
            if matches!(first_l.as_str(), ".lmstudio" | ".ollama" | ".cache") && first_l != ".cache"
            {
                return Some("legacy local model store root (holdback)".to_string());
            }
        }
    }

    None
}

fn is_cache_only_path(path_lower: &str) -> bool {
    path_lower.contains("/library/caches/")
}

fn matches_marker_boundary(name_lower: &str, marker: &str) -> bool {
    name_lower == marker
        || name_lower.starts_with(&format!("{marker}."))
        || name_lower.starts_with(&format!("{marker} "))
        || name_lower.starts_with(&format!("{marker}-"))
        || name_lower.ends_with(&format!(".{marker}"))
        || name_lower.ends_with(&format!(" {marker}"))
}
