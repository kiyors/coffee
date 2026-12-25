use super::*;

/// Read-only listing helper retained for `coffee doctor --system` compatibility.
pub fn scan_readonly(dir: &Path, min_age_secs: u64) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let cutoff = SystemTime::now().checked_sub(Duration::from_secs(min_age_secs));
    let mut junk: Vec<PathBuf> = entries
        .flatten()
        .filter(|entry| is_junk(&entry.file_name().to_string_lossy()))
        .filter(|entry| {
            let Some(cutoff) = cutoff else {
                return false;
            };
            std::fs::symlink_metadata(entry.path())
                .ok()
                .filter(|meta| !meta.file_type().is_symlink())
                .and_then(|meta| meta.modified().ok())
                .is_some_and(|modified| modified <= cutoff)
        })
        .map(|entry| entry.path())
        .collect();
    junk.sort();
    junk
}
