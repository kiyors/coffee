use super::*;

pub(super) fn is_app_bundle_path(candidate: &Path, apps_root: &Path) -> bool {
    let Ok(rel) = candidate.strip_prefix(apps_root) else {
        return false;
    };
    let mut parts = rel.components();
    let Some(Component::Normal(first)) = parts.next() else {
        return false;
    };
    first
        .to_str()
        .is_some_and(|name| name.ends_with(".app") && name.len() > 4)
        && parts.next().is_none()
}

pub(super) fn is_volume_root(path: &Path) -> bool {
    if path == Path::new("/Volumes") {
        return true;
    }
    if let Ok(rel) = path.strip_prefix("/Volumes") {
        return rel.components().count() == 1;
    }
    false
}

/// Normalize `.` and `..` components without accessing the filesystem.
pub fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    let mut has_root = false;
    for comp in path.components() {
        match comp {
            Component::Prefix(p) => out.push(p.as_os_str()),
            Component::RootDir => {
                has_root = true;
                out.push(Path::new("/"));
            }
            Component::CurDir => {}
            Component::ParentDir => {
                let last_is_parent =
                    matches!(out.components().next_back(), Some(Component::ParentDir));
                if has_root {
                    out.pop();
                    if out.as_os_str().is_empty() {
                        out.push(Path::new("/"));
                    }
                } else if !last_is_parent && out.pop() {
                    // Popped a normal component.
                } else {
                    out.push("..");
                }
            }
            Component::Normal(part) => out.push(part),
        }
    }
    if out.as_os_str().is_empty() && has_root {
        out.push(Path::new("/"));
    }
    out
}

/// Best-effort physical resolution: canonicalize the deepest existing ancestor
/// and append any remaining normal components.
pub fn resolve_physical_best_effort(path: &Path) -> PathBuf {
    if let Ok(canon) = std::fs::canonicalize(path) {
        return canon;
    }
    let mut suffix = Vec::new();
    let mut cur = path;
    while let Some(parent) = cur.parent() {
        if let Some(name) = cur.file_name() {
            suffix.push(name.to_os_string());
        }
        if let Ok(mut canon) = std::fs::canonicalize(parent) {
            for part in suffix.into_iter().rev() {
                canon.push(part);
            }
            return normalize_lexical(&canon);
        }
        if parent == cur {
            break;
        }
        cur = parent;
    }
    normalize_lexical(path)
}

/// Whether `candidate` is strictly beneath `root` (never equal to `root`),
/// assuming both paths have already been passed through [`normalize_lexical`].
pub(crate) fn is_strictly_beneath_norm(candidate: &Path, root: &Path) -> bool {
    if candidate == root {
        return false;
    }
    if root.as_os_str().is_empty() {
        return !candidate.is_absolute()
            && !matches!(candidate.components().next(), Some(Component::ParentDir));
    }
    candidate.starts_with(root)
}

/// Whether `candidate` is equal to `root` or beneath it,
/// assuming both paths have already been passed through [`normalize_lexical`].
pub(crate) fn is_equal_or_beneath_norm(candidate: &Path, root: &Path) -> bool {
    candidate == root || candidate.starts_with(root)
}

/// Whether `candidate` is equal to `protected` or is an ancestor of it,
/// assuming both paths have already been passed through [`normalize_lexical`].
pub(crate) fn is_equal_or_ancestor_norm(candidate: &Path, protected: &Path) -> bool {
    candidate == protected || protected.starts_with(candidate)
}

/// Whether `candidate` is strictly beneath `root` (never equal to `root`).
pub fn is_strictly_beneath(candidate: &Path, root: &Path) -> bool {
    let c = normalize_lexical(candidate);
    let r = normalize_lexical(root);
    is_strictly_beneath_norm(&c, &r)
}

/// Whether `candidate` is equal to `root` or beneath it.
pub fn is_equal_or_beneath(candidate: &Path, root: &Path) -> bool {
    let c = normalize_lexical(candidate);
    let r = normalize_lexical(root);
    is_equal_or_beneath_norm(&c, &r)
}

/// Whether `candidate` is equal to `protected` or is an ancestor of it.
pub fn is_equal_or_ancestor(candidate: &Path, protected: &Path) -> bool {
    let c = normalize_lexical(candidate);
    let p = normalize_lexical(protected);
    is_equal_or_ancestor_norm(&c, &p)
}

/// Enforce that `candidate` is strictly beneath `allowed_root` on both lexical
/// and physical paths. Returns `Err` with an actionable `coffee:` message otherwise.
pub fn require_strictly_beneath_root(candidate: &Path, allowed_root: &Path) -> Result<(), String> {
    let c_lex = normalize_lexical(candidate);
    let r_lex = normalize_lexical(allowed_root);
    if !is_strictly_beneath(&c_lex, &r_lex) {
        return Err(format!(
            "coffee: target `{}` is not strictly beneath allowed root `{}`; targets may never equal or escape their root",
            candidate.display(),
            allowed_root.display()
        ));
    }

    let c_phys = resolve_physical_best_effort(&c_lex);
    let r_phys = resolve_physical_best_effort(&r_lex);
    if !is_strictly_beneath(&c_phys, &r_phys) {
        return Err(format!(
            "coffee: physical target `{}` is not strictly beneath physical root `{}`; symlink escape refused",
            c_phys.display(),
            r_phys.display()
        ));
    }
    Ok(())
}
