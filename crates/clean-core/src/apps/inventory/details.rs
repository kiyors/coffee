use super::*;

/// Resolve localized app display name following documented precedence:
/// 1. `<preferred>.lproj/InfoPlist.strings` -> `CFBundleDisplayName`
/// 2. `<preferred>.lproj/InfoPlist.strings` -> `CFBundleName`
/// 3. `Base.lproj` / `en.lproj` (included at tail of `preferred_locales`)
/// 4. `Info.plist` -> `CFBundleDisplayName`
/// 5. `Info.plist` -> `CFBundleName`
/// 6. `.app` bundle stem
pub fn resolve_localized_display_name(
    app_path: &Path,
    preferred_locales: &[String],
    plist_display_name: Option<&str>,
    plist_bundle_name: Option<&str>,
    stem: &str,
) -> String {
    let resources = app_path.join("Contents").join("Resources");
    for locale in preferred_locales {
        // Reject path separators and traversal segments from locale env vars.
        if locale.is_empty()
            || locale.contains('/')
            || locale.contains('\\')
            || locale.contains('\0')
            || locale == "."
            || locale == ".."
            || locale.contains("..")
        {
            continue;
        }
        let strings_path = resources
            .join(format!("{locale}.lproj"))
            .join("InfoPlist.strings");
        if let Ok(map) = parse_strings_file(&strings_path) {
            if let Some(name) = map.get("CFBundleDisplayName").filter(|s| !s.is_empty()) {
                return name.clone();
            }
            if let Some(name) = map.get("CFBundleName").filter(|s| !s.is_empty()) {
                return name.clone();
            }
        }
    }
    if let Some(name) = plist_display_name.filter(|s| !s.is_empty()) {
        return name.to_string();
    }
    if let Some(name) = plist_bundle_name.filter(|s| !s.is_empty()) {
        return name.to_string();
    }
    stem.to_string()
}

/// Collect embedded extension / helper / login-item / XPC / framework bundle IDs
/// contained directly inside the app bundle.
pub(super) fn collect_embedded_bundle_ids(
    app_path: &Path,
    main_bundle_id: Option<&str>,
) -> (Vec<String>, Vec<String>) {
    let mut ids = BTreeSet::new();
    let mut errors = Vec::new();
    let contents = app_path.join("Contents");
    let subdirs = [
        (contents.join("PlugIns"), "appex", "Contents/Info.plist"),
        (
            contents.join("Library").join("LoginItems"),
            "app",
            "Contents/Info.plist",
        ),
        (contents.join("XPCServices"), "xpc", "Contents/Info.plist"),
        (
            contents.join("Library").join("SystemExtensions"),
            "systemextension",
            "Contents/Info.plist",
        ),
        (
            contents.join("Frameworks"),
            "framework",
            "Resources/Info.plist",
        ),
        (contents.join("Frameworks"), "app", "Contents/Info.plist"),
    ];

    for (dir, ext, plist_rel) in subdirs {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let entry_path = entry.path();
            if !entry_path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case(ext))
            {
                continue;
            }
            if fs::symlink_metadata(&entry_path)
                .map(|m| m.file_type().is_symlink())
                .unwrap_or(true)
            {
                continue;
            }
            let plist_path = entry_path.join(plist_rel);
            match parse_plist_file(&plist_path) {
                Ok(PlistValue::Dict(dict)) => {
                    if let Some(PlistValue::String(id)) = dict.get("CFBundleIdentifier") {
                        if !id.is_empty() && Some(id.as_str()) != main_bundle_id {
                            ids.insert(id.clone());
                        }
                    }
                }
                Ok(_) => {}
                Err(err) => {
                    // Missing Info.plist inside an empty framework/helper subdir is expected;
                    // only flag unreadable/corrupt plists that exist.
                    if fs::symlink_metadata(&plist_path).is_ok() {
                        errors.push(format!(
                            "coffee: failed to parse embedded plist `{}`: {err}",
                            plist_path.display()
                        ));
                    }
                }
            }
        }
    }

    (ids.into_iter().collect(), errors)
}
