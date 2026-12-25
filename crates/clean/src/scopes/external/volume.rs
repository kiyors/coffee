use super::*;

/// Normalize a mount path by collapsing redundant/trailing slashes while keeping `/`.
/// Returns `None` if the path contains `.`, `..`, or NUL bytes so malformed mount
/// points are rejected rather than silently rewritten.
pub(crate) fn normalize_mount_path(path: &Path) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStrExt;
    let bytes = path.as_os_str().as_bytes();
    if bytes.contains(&0) {
        return None;
    }
    let mut out = PathBuf::new();
    if path.is_absolute() {
        out.push(Path::new("/"));
    }
    for seg in bytes.split(|&b| b == b'/') {
        if seg.is_empty() {
            continue;
        }
        if seg == b"." || seg == b".." {
            return None;
        }
        out.push(std::ffi::OsStr::from_bytes(seg));
    }
    Some(out)
}

/// Validate the syntax of a caller-supplied external volume path.
///
/// Rejects empty, relative, root (`/`), `/Volumes`, traversal (`.` / `..`),
/// prefix, and NUL-bearing paths.
pub(crate) fn validate_volume_path_syntax(volume: &Path) -> Result<PathBuf, String> {
    if volume.as_os_str().is_empty() {
        return Err(
            "coffee: external volume path cannot be empty; pass `--path /Volumes/<NAME>`".into(),
        );
    }
    if !volume.is_absolute() {
        return Err(format!(
            "coffee: external volume path `{}` must be absolute; pass `--path /Volumes/<NAME>`",
            volume.display()
        ));
    }
    let bytes = volume.as_os_str().as_bytes();
    if bytes.contains(&0) {
        return Err("coffee: external volume path contains an interior NUL byte".into());
    }
    for seg in bytes.split(|&b| b == b'/') {
        if seg == b"." || seg == b".." {
            return Err(format!(
                "coffee: external volume path `{}` must not contain `.` or `..` components",
                volume.display()
            ));
        }
    }
    for comp in volume.components() {
        if matches!(
            comp,
            Component::CurDir | Component::ParentDir | Component::Prefix(_)
        ) {
            return Err(format!(
                "coffee: external volume path `{}` contains a disallowed component",
                volume.display()
            ));
        }
    }

    let normalized = normalize_mount_path(volume).ok_or_else(|| {
        format!(
            "coffee: external volume path `{}` contains a disallowed component",
            volume.display()
        )
    })?;
    if normalized == Path::new("/") {
        return Err(
            "coffee: `/` cannot be targeted as an external volume; pass a mounted external volume under `/Volumes/<NAME>`"
                .into(),
        );
    }
    if normalized == Path::new("/Volumes") {
        return Err(
            "coffee: `/Volumes` is the mount parent directory, not an external volume; pass `/Volumes/<NAME>`"
                .into(),
        );
    }
    Ok(normalized)
}

/// Whether `name` is a pruned system or recoverable-data directory on an external volume.
///
/// Matched ASCII case-insensitively so case-insensitive volumes cannot bypass pruning.
pub fn is_pruned_dir_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    PRUNED_DIR_NAMES.iter().any(|&p| lower == p) || lower.starts_with(".trash-")
}

/// Whether `name` is an exact removable metadata regular file (`.DS_Store` or `._*`).
///
/// Exact case is required for removal (fail-closed). AppleDouble sidecars paired
/// with pruned names (for example `._.Trashes`) are excluded.
pub fn is_removable_metadata_file_name(name: &str) -> bool {
    if name == ".DS_Store" {
        return true;
    }
    if let Some(paired) = name.strip_prefix("._") {
        return !paired.is_empty()
            && paired != "."
            && paired != ".."
            && !is_pruned_dir_name(paired);
    }
    false
}

/// Whether `name` is any removable metadata entry name (`.DS_Store`, `._*`, or `.TemporaryItems`).
pub fn is_removable_metadata_name(name: &str) -> bool {
    name == ".TemporaryItems" || is_removable_metadata_file_name(name)
}

/// Whether `name` is an AppleDouble file paired with a pruned system/trash name (e.g. `._.Trashes`).
#[cfg(any(target_os = "macos", test))]
pub(super) fn is_protected_apple_double(name: &str) -> bool {
    name.strip_prefix("._")
        .is_some_and(|paired| !paired.is_empty() && is_pruned_dir_name(paired))
}

/// Whether `protocol` is missing or belongs to a refused network/virtual bus protocol.
pub fn is_refused_bus_protocol(protocol: &str) -> bool {
    let trimmed = protocol.trim();
    if trimmed.is_empty() {
        return true;
    }
    let lower = trimmed.to_ascii_lowercase();
    REFUSED_BUS_PROTOCOLS.iter().any(|bad| lower.contains(bad))
}

/// Whether `fs_type` is a refused network or pseudo filesystem type.
pub fn is_refused_fs_type(fs_type: &str) -> bool {
    let lower = fs_type.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return true;
    }
    REFUSED_FS_TYPES
        .iter()
        .any(|bad| lower == *bad || lower.starts_with(bad))
}

/// Parse and strictly validate JSON converted from `diskutil info -plist` via `plutil`.
///
/// Requires a complete dictionary with:
/// - `MountPoint` (exact match to `requested_mount`, absolute, not `/`)
/// - `DeviceNode` (starts with `/dev/`, no traversal/whitespace/control chars)
/// - `DeviceIdentifier` (matches `DeviceNode` basename)
/// - `Internal` (`false`)
/// - `BusProtocol` (non-empty, outside refused network/virtual protocols)
/// - `Writable` (`true`)
/// - Optional `Network` (`false`), `ReadOnly` (`false`), `WritableVolume` (`true`),
///   `WritableMedia` (`true`), `Mounted` (`true`), `FilesystemType` (non-network)
///
/// Human-readable labels (`VolumeName`) are ignored.
pub fn parse_and_validate_volume_json(
    value: &serde_json::Value,
    requested_mount: &Path,
) -> Result<VolumeInfo, String> {
    let map = value.as_object().ok_or_else(|| {
        "coffee: diskutil plist root is not a dictionary; refusing external volume".to_string()
    })?;

    let req_norm = validate_volume_path_syntax(requested_mount)?;

    let mount_str = require_string(map, "MountPoint")?;
    if mount_str.chars().any(char::is_control) {
        return Err(
            "coffee: diskutil `MountPoint` contains control characters; refusing external volume"
                .into(),
        );
    }
    let mount_raw = Path::new(mount_str);
    if !mount_raw.is_absolute() {
        return Err(format!(
            "coffee: diskutil `MountPoint` `{mount_str}` is not absolute; refusing external volume"
        ));
    }
    let mount_point = normalize_mount_path(mount_raw).ok_or_else(|| {
        format!(
            "coffee: diskutil `MountPoint` `{mount_str}` contains a disallowed component; refusing external volume"
        )
    })?;
    if mount_point == Path::new("/") {
        return Err(
            "coffee: diskutil reported root filesystem `/`; refusing external volume cleanup"
                .into(),
        );
    }
    if mount_point != req_norm {
        return Err(format!(
            "coffee: diskutil `MountPoint` `{}` does not match requested path `{}`; pass the exact volume mount point",
            mount_point.display(),
            req_norm.display()
        ));
    }

    let device_node = require_string(map, "DeviceNode")?;
    if !device_node.starts_with("/dev/")
        || device_node.len() <= "/dev/".len()
        || device_node.contains("..")
        || device_node
            .chars()
            .any(|c| c.is_whitespace() || c.is_control())
    {
        return Err(format!(
            "coffee: diskutil `DeviceNode` `{device_node}` is invalid; refusing external volume"
        ));
    }

    let device_identifier = require_string(map, "DeviceIdentifier")?;
    if device_identifier.is_empty()
        || !device_identifier
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return Err(format!(
            "coffee: diskutil `DeviceIdentifier` `{device_identifier}` is invalid; refusing external volume"
        ));
    }
    if device_node.strip_prefix("/dev/") != Some(device_identifier) {
        return Err(format!(
            "coffee: diskutil `DeviceNode` `{device_node}` does not match `DeviceIdentifier` `{device_identifier}`; refusing external volume"
        ));
    }

    let internal = require_bool(map, "Internal")?;
    if internal {
        return Err(format!(
            "coffee: volume `{}` is internal (`Internal=true`); external cleanup refuses internal disks",
            mount_point.display()
        ));
    }

    let bus_protocol = require_string(map, "BusProtocol")?.trim();
    if is_refused_bus_protocol(bus_protocol) {
        return Err(format!(
            "coffee: volume `{}` uses unsupported or network bus protocol `{bus_protocol}`; refusing external volume cleanup",
            mount_point.display()
        ));
    }

    check_optional_bool(map, "Network", false, "network volume refused")?;
    check_optional_bool(map, "ReadOnly", false, "read-only volume refused")?;
    check_optional_bool(map, "Mounted", true, "volume is not mounted")?;

    let writable = require_bool(map, "Writable")?;
    if !writable {
        return Err(format!(
            "coffee: volume `{}` is not writable (`Writable=false`); refusing external volume cleanup",
            mount_point.display()
        ));
    }
    check_optional_bool(map, "WritableVolume", true, "volume is not writable")?;
    check_optional_bool(map, "WritableMedia", true, "media is not writable")?;

    let filesystem_type = match map.get("FilesystemType") {
        None => None,
        Some(v) => {
            let s = v.as_str().ok_or_else(|| {
                "coffee: diskutil `FilesystemType` is not a string; refusing external volume"
                    .to_string()
            })?;
            if is_refused_fs_type(s) {
                return Err(format!(
                    "coffee: volume `{}` uses unsupported or network filesystem `{s}`; refusing external volume cleanup",
                    mount_point.display()
                ));
            }
            Some(s.to_string())
        }
    };

    let volume_uuid = match map.get("VolumeUUID") {
        None => None,
        Some(v) => {
            let s = v.as_str().ok_or_else(|| {
                "coffee: diskutil `VolumeUUID` is not a string; refusing external volume"
                    .to_string()
            })?;
            if s.chars().any(|c| c.is_whitespace() || c.is_control()) {
                return Err(
                    "coffee: diskutil `VolumeUUID` contains invalid characters; refusing external volume"
                        .into(),
                );
            }
            (!s.is_empty()).then(|| s.to_string())
        }
    };

    Ok(VolumeInfo {
        mount_point,
        device_node: device_node.to_string(),
        device_identifier: device_identifier.to_string(),
        internal,
        bus_protocol: bus_protocol.to_string(),
        writable,
        volume_uuid,
        filesystem_type,
    })
}

pub(super) fn require_string<'a>(
    map: &'a serde_json::Map<String, serde_json::Value>,
    key: &str,
) -> Result<&'a str, String> {
    let val = map.get(key).ok_or_else(|| {
        format!("coffee: diskutil plist is missing required key `{key}`; refusing external volume")
    })?;
    let s = val.as_str().ok_or_else(|| {
        format!("coffee: diskutil plist key `{key}` is not a string; refusing external volume")
    })?;
    if s.trim().is_empty() {
        return Err(format!(
            "coffee: diskutil plist key `{key}` is empty; refusing external volume"
        ));
    }
    Ok(s)
}

pub(super) fn require_bool(
    map: &serde_json::Map<String, serde_json::Value>,
    key: &str,
) -> Result<bool, String> {
    let val = map.get(key).ok_or_else(|| {
        format!("coffee: diskutil plist is missing required key `{key}`; refusing external volume")
    })?;
    val.as_bool().ok_or_else(|| {
        format!("coffee: diskutil plist key `{key}` is not a boolean; refusing external volume")
    })
}

pub(super) fn check_optional_bool(
    map: &serde_json::Map<String, serde_json::Value>,
    key: &str,
    required_value: bool,
    reason: &str,
) -> Result<(), String> {
    let Some(val) = map.get(key) else {
        return Ok(());
    };
    let actual = val.as_bool().ok_or_else(|| {
        format!("coffee: diskutil plist key `{key}` is not a boolean; refusing external volume")
    })?;
    if actual != required_value {
        return Err(format!(
            "coffee: diskutil reported `{key}={actual}` ({reason}); refusing external volume cleanup"
        ));
    }
    Ok(())
}

/// Verify that `relative` names an allowed metadata target with no pruned ancestors.
#[cfg(any(target_os = "macos", test))]
pub(super) fn validate_metadata_relative_path(relative: &Path) -> Result<(), String> {
    let mut parts = Vec::new();
    for comp in relative.components() {
        match comp {
            Component::Normal(p) => parts.push(p.to_string_lossy()),
            other => {
                return Err(format!(
                    "coffee: external target `{}` contains disallowed path component `{other:?}`; refusing deletion",
                    relative.display()
                ));
            }
        }
    }
    if parts.is_empty() {
        return Err("coffee: external target relative path is empty; refusing deletion".into());
    }

    for parent in &parts[..parts.len() - 1] {
        if is_pruned_dir_name(parent) {
            return Err(format!(
                "coffee: external target `{}` lies inside protected directory `{parent}`; refusing deletion",
                relative.display()
            ));
        }
        if parent.as_ref() == ".TemporaryItems" {
            return Err(format!(
                "coffee: external target `{}` descends into `.TemporaryItems` instead of targeting it directly; refusing deletion",
                relative.display()
            ));
        }
    }

    let leaf = parts[parts.len() - 1].as_ref();
    if is_pruned_dir_name(leaf) {
        return Err(format!(
            "coffee: external target `{}` is a protected system/trash entry; refusing deletion",
            relative.display()
        ));
    }
    if !is_removable_metadata_name(leaf) {
        return Err(format!(
            "coffee: external target `{}` is not allowed metadata (`.DS_Store`, `._*`, `.TemporaryItems`); refusing deletion",
            relative.display()
        ));
    }
    Ok(())
}

/// Validate a planned `Scope::External` action's shape, path allowlist, and volume evidence.
#[cfg(any(target_os = "macos", test))]
pub(super) fn validate_action_contract(action: &Action) -> Result<VolumeIdentityEvidence, String> {
    if action.scope != Scope::External {
        return Err(format!(
            "coffee: expected `external` scope action, got `{}`; refusing deletion",
            action.scope.as_str()
        ));
    }
    if action.kind != ActionKind::Remove {
        return Err(format!(
            "coffee: external action `{}` has unexpected kind; refusing deletion",
            action.id
        ));
    }
    if !matches!(action.sink, crate::plan::Sink::DirectDelete) {
        return Err(format!(
            "coffee: external action `{}` has unexpected sink; refusing deletion",
            action.id
        ));
    }
    if !matches!(
        action.target.kind,
        crate::plan::TargetKind::ExternalMetadata
    ) {
        return Err(format!(
            "coffee: external action `{}` has unexpected target kind; refusing deletion",
            action.id
        ));
    }
    if !action.target.is_strictly_beneath_root() {
        return Err(format!(
            "coffee: external action `{}` target `{}` is not strictly beneath its volume root; refusing deletion",
            action.id,
            action.target.relative.display()
        ));
    }

    let root_norm = validate_volume_path_syntax(&action.target.root)?;
    validate_metadata_relative_path(&action.target.relative)?;

    let raw_evidence = action
        .guards
        .iter()
        .find_map(|g| match g {
            Guard::TargetSpecific { name, evidence } if name == VOLUME_GUARD_NAME => {
                Some(evidence.as_str())
            }
            _ => None,
        })
        .ok_or_else(|| {
            format!(
                "coffee: external action `{}` is missing `{VOLUME_GUARD_NAME}` guard evidence; refusing deletion",
                action.id
            )
        })?;

    let evidence: VolumeIdentityEvidence = serde_json::from_str(raw_evidence).map_err(|err| {
        format!(
            "coffee: external action `{}` has malformed `{VOLUME_GUARD_NAME}` evidence: {err}; refusing deletion",
            action.id
        )
    })?;

    if normalize_mount_path(&evidence.mount_point).as_deref() != Some(root_norm.as_path()) {
        return Err(format!(
            "coffee: external action `{}` mount evidence `{}` does not match target root `{}`; refusing deletion",
            action.id,
            evidence.mount_point.display(),
            root_norm.display()
        ));
    }
    if evidence.device_node.is_empty()
        || !evidence.device_node.starts_with("/dev/")
        || evidence.device_identifier.is_empty()
        || Path::new(&evidence.device_node)
            .file_name()
            .and_then(|n| n.to_str())
            != Some(evidence.device_identifier.as_str())
        || is_refused_bus_protocol(&evidence.bus_protocol)
    {
        return Err(format!(
            "coffee: external action `{}` has invalid volume guard evidence; refusing deletion",
            action.id
        ));
    }
    if evidence.root_dev != action.target.identity.dev {
        return Err(format!(
            "coffee: external action `{}` target device ({}) does not match recorded volume device ({}); refusing deletion",
            action.id, action.target.identity.dev, evidence.root_dev
        ));
    }

    Ok(evidence)
}
