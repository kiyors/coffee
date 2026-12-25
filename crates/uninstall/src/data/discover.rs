use super::holdbacks::holdback_reason;
use super::util::{
    is_safe_exact_name, is_uuid_like, jetbrains_product_version_dir,
    native_messaging_points_into_bundle,
};
use super::*;

/// Discover leftover data rows for `app` under `home` according to `mode`.
///
/// For `--keep-data`, no data rows are returned and no filesystem probing occurs.
pub fn discover_app_data(home: &Path, app: &InstalledApp, mode: DataMode) -> DataDiscovery {
    let mut out = DataDiscovery::default();
    if mode == DataMode::KeepData {
        return out;
    }

    let mut seen: BTreeSet<PathBuf> = BTreeSet::new();
    // Plist identifiers are untrusted. Never treat a path, generic leaf or
    // unrelated embedded framework as an ownership claim over Library data.
    let valid_id = |id: &str| {
        id.contains('.')
            && id.split('.').all(|part| {
                !part.is_empty()
                    && part
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
            })
    };
    let Some(main) = app.bundle_id.as_deref().filter(|id| valid_id(id)) else {
        out.incomplete = true;
        out.warnings
            .push("Missing or invalid bundle identifier. Kept all Library data.".into());
        return out;
    };
    let owned_ids: Vec<_> = app
        .owned_bundle_ids()
        .into_iter()
        .filter(|id| {
            valid_id(id)
                && (*id == main || id.strip_prefix(main).is_some_and(|s| s.starts_with('.')))
        })
        .collect();

    // 1. Exact bundle-ID and embedded extension-ID leaves under named Library dirs.
    for rel_container in OWNED_LIBRARY_DIRS {
        let root = home.join(rel_container);
        if !root.is_dir() {
            continue;
        }
        for id in &owned_ids {
            // Standard exact leaf name (plus `.savedState` / `.binarycookies` variants).
            let mut candidates = vec![id.to_string()];
            if *rel_container == "Library/Saved Application State" {
                candidates.clear();
                candidates.push(format!("{id}.savedState"));
            } else if *rel_container == "Library/HTTPStorages" {
                candidates.push(format!("{id}.binarycookies"));
            }
            for leaf in candidates {
                push_candidate(
                    &mut out,
                    &mut seen,
                    home,
                    app,
                    &root,
                    Path::new(&leaf),
                    mode,
                    classify_owned_leaf(rel_container),
                    format!("exact bundle/extension ID `{id}`"),
                );
            }
        }
    }

    // 2. Exact preferences plist and ByHost preference plists.
    let prefs_root = home.join("Library/Preferences");
    if prefs_root.is_dir() {
        for id in &owned_ids {
            let plist_leaf = format!("{id}.plist");
            push_candidate(
                &mut out,
                &mut seen,
                home,
                app,
                &prefs_root,
                Path::new(&plist_leaf),
                mode,
                DataClass::Own,
                format!("exact preferences plist for `{id}`"),
            );
            let plist_dir = prefs_root.join(id);
            if plist_dir.exists() {
                push_candidate(
                    &mut out,
                    &mut seen,
                    home,
                    app,
                    &prefs_root,
                    Path::new(id),
                    mode,
                    DataClass::Own,
                    format!("exact preferences dir for `{id}`"),
                );
            }
        }
        let byhost = prefs_root.join("ByHost");
        if let Ok(rd) = fs::read_dir(&byhost) {
            for entry in rd.flatten() {
                let name = entry.file_name();
                let name_str = name.to_string_lossy();
                for id in &owned_ids {
                    let prefix = format!("{id}.");
                    if name_str.starts_with(&prefix) && name_str.ends_with(".plist") {
                        let rel = PathBuf::from("ByHost").join(&name);
                        push_candidate(
                            &mut out,
                            &mut seen,
                            home,
                            app,
                            &prefs_root,
                            &rel,
                            mode,
                            DataClass::Own,
                            format!("exact ByHost preference for `{id}`"),
                        );
                    }
                }
            }
        }
    }

    // 3. UUID containers (`~/Library/Containers/<UUID>`) with exact metadata recheck.
    let containers_root = home.join("Library/Containers");
    if let Ok(rd) = fs::read_dir(&containers_root) {
        for entry in rd {
            let Ok(entry) = entry else {
                out.incomplete = true;
                continue;
            };
            let name = entry.file_name();
            let name_str = name.to_string_lossy();
            if !is_uuid_like(&name_str) {
                continue;
            }
            let c_path = entry.path();
            if fs::symlink_metadata(&c_path)
                .map(|m| m.file_type().is_symlink() || !m.file_type().is_dir())
                .unwrap_or(true)
            {
                continue;
            }
            let meta_plist = c_path.join(".com.apple.containermanagerd.metadata.plist");
            match parse_plist_file(&meta_plist) {
                Ok(plist) => {
                    if let Some(meta_id) = plist.get_str("MCMMetadataIdentifier") {
                        if owned_ids.iter().any(|id| id.eq_ignore_ascii_case(meta_id)) {
                            push_candidate(
                                &mut out,
                                &mut seen,
                                home,
                                app,
                                &containers_root,
                                Path::new(&name),
                                mode,
                                DataClass::Own,
                                format!(
                                    "UUID container verified by MCMMetadataIdentifier `{meta_id}`"
                                ),
                            );
                        }
                    }
                }
                Err(_) => {
                    // Fail closed: unreadable metadata plist never authorizes container deletion.
                }
            }
        }
    }

    // 4. Native messaging manifests with physical containment check inside the app bundle.
    let app_phys = normalize_lexical(&app.physical_path);
    for rel_nm in NATIVE_MESSAGING_DIRS {
        let nm_root = home.join(rel_nm);
        let Ok(rd) = fs::read_dir(&nm_root) else {
            continue;
        };
        for entry in rd.flatten() {
            let name = entry.file_name();
            if Path::new(&name).extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            let manifest_path = entry.path();
            if fs::symlink_metadata(&manifest_path)
                .map(|m| m.file_type().is_symlink() || !m.file_type().is_file())
                .unwrap_or(true)
            {
                continue;
            }
            if native_messaging_points_into_bundle(&manifest_path, &app_phys) {
                push_candidate(
                    &mut out,
                    &mut seen,
                    home,
                    app,
                    &nm_root,
                    Path::new(&name),
                    mode,
                    DataClass::Own,
                    "native-messaging manifest targeting executable inside app bundle".to_string(),
                );
            }
        }
    }

    // 5. Name-matched exact boring leaves (listed, NOT preselected in default `own` mode).
    let mut name_variants = BTreeSet::new();
    if is_safe_exact_name(&app.stem) {
        name_variants.insert(app.stem.clone());
    }
    if is_safe_exact_name(&app.display_name) {
        name_variants.insert(app.display_name.clone());
    }
    for rel_container in [
        "Library/Application Support",
        "Library/Caches",
        "Library/Logs",
    ] {
        let root = home.join(rel_container);
        if !root.is_dir() {
            continue;
        }
        for name in &name_variants {
            let leaf = Path::new(name);
            let candidate = root.join(leaf);
            if candidate.exists() && !seen.contains(&candidate) {
                push_candidate(
                    &mut out,
                    &mut seen,
                    home,
                    app,
                    &root,
                    leaf,
                    mode,
                    DataClass::NameMatched,
                    format!("exact name match `{name}` (not preselected in default `own` mode)"),
                );
            }
        }
    }

    // 6. Exact framework leaf under ~/Library/Frameworks/<stem>.framework (listed, not preselected).
    let fw_root = home.join("Library/Frameworks");
    if fw_root.is_dir() && is_safe_exact_name(&app.stem) {
        let leaf = format!("{}.framework", app.stem);
        let candidate = fw_root.join(&leaf);
        if candidate.exists() {
            push_candidate(
                &mut out,
                &mut seen,
                home,
                app,
                &fw_root,
                Path::new(&leaf),
                mode,
                DataClass::NameMatched,
                format!("exact framework leaf `{leaf}` (not preselected)"),
            );
        }
    }

    // 7. Group Containers: NEVER auto-select; list matching exact bundle-ID ones as Holdback.
    let group_root = home.join("Library/Group Containers");
    if let Ok(rd) = fs::read_dir(&group_root) {
        for entry in rd.flatten() {
            let name = entry.file_name();
            let name_str = name.to_string_lossy();
            if owned_ids.iter().any(|id| {
                name_str.eq_ignore_ascii_case(id)
                    || name_str
                        .to_ascii_lowercase()
                        .ends_with(&format!(".{}", id.to_ascii_lowercase()))
            }) {
                push_candidate(
                    &mut out,
                    &mut seen,
                    home,
                    app,
                    &group_root,
                    Path::new(&name),
                    mode,
                    DataClass::Holdback,
                    "Group Container (holdback — never auto-selected)".to_string(),
                );
            }
        }
    }

    // 8. JetBrains exact product/version selector (only when bundle ID is com.jetbrains.*).
    if let Some(ref bid) = app.bundle_id {
        if let Some(jb_dir) = jetbrains_product_version_dir(bid, app.short_version.as_deref()) {
            let jb_root = home.join("Library/Application Support/JetBrains");
            if jb_root.join(&jb_dir).exists() {
                push_candidate(
                    &mut out,
                    &mut seen,
                    home,
                    app,
                    &jb_root,
                    Path::new(&jb_dir),
                    mode,
                    DataClass::NameMatched,
                    format!("validated JetBrains product/version selector `{jb_dir}`"),
                );
            }
        }
    }

    out.rows.sort_by(|a, b| a.path.cmp(&b.path));
    out
}

fn classify_owned_leaf(rel_container: &str) -> DataClass {
    match rel_container {
        "Library/Application Support" => DataClass::Personal,
        _ => DataClass::Own,
    }
}

#[allow(clippy::too_many_arguments)]
fn push_candidate(
    out: &mut DataDiscovery,
    seen: &mut BTreeSet<PathBuf>,
    home: &Path,
    app: &InstalledApp,
    root: &Path,
    relative: &Path,
    mode: DataMode,
    base_class: DataClass,
    base_reason: String,
) {
    let full = root.join(relative);
    if !seen.insert(full.clone()) {
        return;
    }
    let Ok(stat) = capture_identity(&full) else {
        return;
    };
    // Never follow symlinked Library leaves.
    if stat.is_symlink() {
        return;
    }

    let (class, reason) = if let Some(hb) = holdback_reason(home, &full, app) {
        (DataClass::Holdback, hb)
    } else {
        (base_class, base_reason)
    };

    // Selection rules:
    // - Holdbacks are NEVER auto-selected (even with --with-data or --yes).
    // - Own mode selects only DataClass::Own.
    // - WithData mode selects DataClass::Own and DataClass::Personal (and still NOT NameMatched or Holdback).
    // - KeepData selects nothing (handled before calling push_candidate).
    let selected = match (mode, class) {
        (_, DataClass::Holdback) => false,
        (DataMode::KeepData, _) => false,
        (DataMode::Own, DataClass::Own) => true,
        (DataMode::Own, DataClass::Personal | DataClass::NameMatched) => false,
        (DataMode::WithData, DataClass::Own | DataClass::Personal) => true,
        (DataMode::WithData, DataClass::NameMatched) => false,
    };

    let estimate = if stat.is_dir() {
        measure_container_fda_safe(&full)
    } else {
        SizeEstimate {
            logical: stat.identity.size,
            allocated: stat.allocated_bytes(),
            files: 1,
            shared_links: u64::from(stat.nlink > 1),
            unknown: false,
        }
    };

    out.rows.push(DataRow {
        root: root.to_path_buf(),
        relative: relative.to_path_buf(),
        path: full,
        identity: stat.identity,
        owner_uid: stat.uid,
        class,
        selected,
        reason,
        estimate,
    });
}
