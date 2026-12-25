use super::*;

/// Check whether a Chromium/Mozilla native-messaging manifest JSON's `path` field
/// resolves physically strictly inside `app_physical_path`.
pub fn native_messaging_points_into_bundle(manifest_path: &Path, app_physical_path: &Path) -> bool {
    let Ok(bytes) = clean::scopes::read_file_bounded(manifest_path, 256 * 1024) else {
        return false;
    };
    let Ok(val) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
        return false;
    };
    let Some(target_str) = val.get("path").and_then(serde_json::Value::as_str) else {
        return false;
    };
    let target = Path::new(target_str);
    if !target.is_absolute() {
        return false;
    }
    let target_phys = resolve_physical_best_effort(target);
    let app_phys = normalize_lexical(app_physical_path);
    target_phys != app_phys && target_phys.starts_with(&app_phys)
}

/// Validate a JetBrains product/version directory selector such as `IntelliJIdea2024.3`.
pub fn jetbrains_product_version_dir(
    bundle_id: &str,
    short_version: Option<&str>,
) -> Option<String> {
    let ver = short_version?;
    let mut ver_parts = ver.split('.');
    let major = ver_parts.next()?;
    let minor = ver_parts.next()?;
    if major.is_empty()
        || minor.is_empty()
        || !major.bytes().all(|b| b.is_ascii_digit())
        || !minor.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let product = match bundle_id.to_ascii_lowercase().as_str() {
        "com.jetbrains.intellij" => "IntelliJIdea",
        "com.jetbrains.intellij.ce" => "IdeaIC",
        "com.jetbrains.pycharm" => "PyCharm",
        "com.jetbrains.pycharm.ce" => "PyCharmCE",
        "com.jetbrains.webstorm" => "WebStorm",
        "com.jetbrains.goland" => "GoLand",
        "com.jetbrains.clion" => "CLion",
        "com.jetbrains.rustrover" => "RustRover",
        "com.jetbrains.datagrip" => "DataGrip",
        "com.jetbrains.rider" => "Rider",
        "com.jetbrains.rubymine" => "RubyMine",
        "com.jetbrains.phpstorm" => "PhpStorm",
        _ => return None,
    };
    Some(format!("{product}{major}.{minor}"))
}

pub(super) fn is_uuid_like(name: &str) -> bool {
    let bytes = name.as_bytes();
    if bytes.len() != 36 {
        return false;
    }
    for (i, &b) in bytes.iter().enumerate() {
        if matches!(i, 8 | 13 | 18 | 23) {
            if b != b'-' {
                return false;
            }
        } else if !b.is_ascii_hexdigit() {
            return false;
        }
    }
    true
}

pub(super) fn is_safe_exact_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() >= 3
        && !name.contains('/')
        && !name.contains('\\')
        && !name.starts_with('.')
        && !name.contains("..")
}
