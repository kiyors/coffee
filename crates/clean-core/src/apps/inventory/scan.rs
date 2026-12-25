use super::details::{collect_embedded_bundle_ids, resolve_localized_display_name};
use super::measure::measure_dir_fda_safe;
use super::*;

/// Detect preferred UI locales from standard locale environment variables.
pub fn detect_preferred_locales() -> Vec<String> {
    let mut locales = Vec::new();
    for key in ["LC_ALL", "LC_MESSAGES", "LANG"] {
        if let Some(raw) = std::env::var(key).ok().filter(|v| !v.is_empty()) {
            let clean = raw.split('.').next().unwrap_or(&raw);
            let clean = clean.split('@').next().unwrap_or(clean);
            if clean == "C" || clean == "POSIX" {
                continue;
            }
            push_unique(&mut locales, clean.to_string());
            push_unique(&mut locales, clean.replace('_', "-"));
            if let Some((lang, _)) = clean.split_once(['_', '-']) {
                push_unique(&mut locales, lang.to_string());
            }
        }
    }
    for fallback in ["Base", "en"] {
        push_unique(&mut locales, fallback.to_string());
    }
    locales
}

fn push_unique(vec: &mut Vec<String>, item: String) {
    if !item.is_empty() && !vec.iter().any(|existing| existing == &item) {
        vec.push(item);
    }
}

/// Scan `roots` read-only and return an [`AppInventory`].
pub fn scan_roots(
    roots: &[AppScanRoot],
    preferred_locales: &[String],
    measure_sizes: bool,
) -> AppInventory {
    let mut apps = Vec::new();
    let mut scanned = Vec::new();
    let mut errors = Vec::new();
    let mut incomplete = false;

    for root in roots {
        scanned.push(root.path.clone());
        if is_rejected_root_path(&root.path) {
            incomplete = true;
            errors.push(format!(
                "coffee: refused disallowed app scan root `{}`",
                root.path.display()
            ));
            continue;
        }

        // Check root symlink status before opening.
        match fs::symlink_metadata(&root.path) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    incomplete = true;
                    errors.push(format!(
                        "coffee: refused symlinked app scan root `{}`",
                        root.path.display()
                    ));
                    continue;
                }
                if !meta.file_type().is_dir() {
                    incomplete = true;
                    errors.push(format!(
                        "coffee: app scan root `{}` is not a directory",
                        root.path.display()
                    ));
                    continue;
                }
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                // Missing optional roots like ~/Applications are normal and not incomplete.
                continue;
            }
            Err(err) => {
                incomplete = true;
                errors.push(format!(
                    "coffee: failed to inspect app scan root `{}`: {err}",
                    root.path.display()
                ));
                continue;
            }
        }

        // Reject symlinked ancestor components in non-macOS test roots? On macOS
        // `/var` -> `/private/var`, so canonicalize the root directory itself
        // only when it is not itself a symlink (checked above).
        let canonical_root =
            fs::canonicalize(&root.path).unwrap_or_else(|_| normalize_lexical(&root.path));

        scan_single_root(
            root,
            &canonical_root,
            &PathBuf::new(),
            0,
            preferred_locales,
            measure_sizes,
            &mut apps,
            &mut errors,
            &mut incomplete,
        );
    }

    AppInventory::from_apps(apps, scanned, incomplete, errors)
}

#[allow(clippy::too_many_arguments)]
fn scan_single_root(
    root: &AppScanRoot,
    canonical_root: &Path,
    rel_dir: &Path,
    depth: usize,
    preferred_locales: &[String],
    measure_sizes: bool,
    apps: &mut Vec<InstalledApp>,
    errors: &mut Vec<String>,
    incomplete: &mut bool,
) {
    // Allow descending one level into normal subdirectories like `/Applications/Utilities`
    // or `/System/Applications/Utilities`, never arbitrary deep trees.
    const MAX_APP_SCAN_DEPTH: usize = 2;
    let dir_path = if rel_dir.as_os_str().is_empty() {
        root.path.clone()
    } else {
        root.path.join(rel_dir)
    };

    let read = match fs::read_dir(&dir_path) {
        Ok(rd) => rd,
        Err(err) => {
            *incomplete = true;
            errors.push(format!(
                "coffee: failed to read app directory `{}`: {err}",
                dir_path.display()
            ));
            return;
        }
    };

    let mut entries = Vec::new();
    for item in read {
        match item {
            Ok(entry) => entries.push(entry.file_name()),
            Err(err) => {
                *incomplete = true;
                errors.push(format!(
                    "coffee: failed to enumerate app directory `{}`: {err}",
                    dir_path.display()
                ));
            }
        }
    }
    entries.sort();

    for name in entries {
        let name_lossy = name.to_string_lossy();
        if is_item_replacement_or_temp_name(&name_lossy) {
            continue;
        }
        let child_rel = if rel_dir.as_os_str().is_empty() {
            PathBuf::from(&name)
        } else {
            rel_dir.join(&name)
        };
        let child_path = root.path.join(&child_rel);
        let stat = match capture_identity(&child_path) {
            Ok(s) => s,
            Err(err) => {
                *incomplete = true;
                errors.push(err.message);
                continue;
            }
        };

        // Never list symlinked app bundles or follow symlinks inside /Applications.
        if stat.is_symlink() || !stat.is_dir() {
            continue;
        }

        if name_lossy.ends_with(".app") && name_lossy.len() > 4 {
            match inspect_app_bundle(
                root,
                canonical_root,
                &child_rel,
                stat,
                preferred_locales,
                measure_sizes,
            ) {
                Ok((app, ext_errors)) => {
                    if !ext_errors.is_empty() {
                        *incomplete = true;
                        errors.extend(ext_errors);
                    }
                    if app.bundle_id.is_none() {
                        *incomplete = true;
                        errors.push(format!(
                            "coffee: cannot identify `{}`; keeping related data",
                            app.path.display()
                        ));
                    }
                    apps.push(app);
                }
                Err(err) => {
                    *incomplete = true;
                    errors.push(err);
                }
            }
        } else if depth + 1 < MAX_APP_SCAN_DEPTH && !name_lossy.starts_with('.') {
            scan_single_root(
                root,
                canonical_root,
                &child_rel,
                depth + 1,
                preferred_locales,
                measure_sizes,
                apps,
                errors,
                incomplete,
            );
        }
    }
}

/// Inspect a single `.app` bundle directory without following symlinks.
fn inspect_app_bundle(
    root: &AppScanRoot,
    canonical_root: &Path,
    relative: &Path,
    stat: crate::safety::path::EntryStat,
    preferred_locales: &[String],
    measure_sizes: bool,
) -> Result<(InstalledApp, Vec<String>), String> {
    let path = root.path.join(relative);
    if stat.is_symlink() || !stat.is_dir() {
        return Err(format!(
            "coffee: app bundle `{}` is not a real directory",
            path.display()
        ));
    }

    let physical_path = resolve_physical_best_effort(&canonical_root.join(relative));
    let file_name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let stem = file_name
        .strip_suffix(".app")
        .unwrap_or(&file_name)
        .to_string();

    let info_plist_path = path.join("Contents").join("Info.plist");
    let plist = parse_plist_file(&info_plist_path).ok();

    let bundle_id = plist
        .as_ref()
        .and_then(|p| p.get_str("CFBundleIdentifier"))
        .map(str::to_string)
        .filter(|s| !s.is_empty());
    let executable = plist
        .as_ref()
        .and_then(|p| p.get_str("CFBundleExecutable"))
        .map(str::to_string)
        .filter(|s| !s.is_empty());
    let plist_display_name = plist
        .as_ref()
        .and_then(|p| p.get_str("CFBundleDisplayName"))
        .map(str::to_string)
        .filter(|s| !s.is_empty());
    let bundle_name = plist
        .as_ref()
        .and_then(|p| p.get_str("CFBundleName"))
        .map(str::to_string)
        .filter(|s| !s.is_empty());
    let short_version = plist
        .as_ref()
        .and_then(|p| p.get_str("CFBundleShortVersionString"))
        .map(str::to_string)
        .filter(|s| !s.is_empty());
    let build_version = plist
        .as_ref()
        .and_then(|p| p.get_str("CFBundleVersion"))
        .map(str::to_string)
        .filter(|s| !s.is_empty());

    let display_name = resolve_localized_display_name(
        &path,
        preferred_locales,
        plist_display_name.as_deref(),
        bundle_name.as_deref(),
        &stem,
    );

    let (embedded_bundle_ids, ext_errors) =
        collect_embedded_bundle_ids(&path, bundle_id.as_deref());
    let family_id = crate::apps::family::derive_family_id(bundle_id.as_deref(), &stem);

    let estimate = if measure_sizes {
        measure_dir_fda_safe(&path)
    } else {
        let mut est = SizeEstimate::default();
        est.mark_unknown();
        est
    };

    Ok((
        InstalledApp {
            root: root.path.clone(),
            relative: relative.to_path_buf(),
            path,
            physical_path,
            identity: stat.identity,
            owner_uid: stat.uid,
            protected: root.protected,
            read_only: root.read_only,
            bundle_id,
            executable,
            display_name,
            bundle_name,
            stem,
            short_version,
            build_version,
            embedded_bundle_ids,
            family_id,
            estimate,
        },
        ext_errors,
    ))
}
