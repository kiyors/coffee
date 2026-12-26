//! Locating and interrogating external command-line tools.

use crate::cmd;
use std::collections::HashSet;
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};

/// Find `name` on `PATH`, mirroring what a shell would resolve.
pub fn which(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    which_in(name, &path)
}

/// [`which`], against an explicit search path so tests never mutate `PATH`.
pub fn which_in(name: &str, path: &OsStr) -> Option<PathBuf> {
    std::env::split_paths(path)
        .map(|dir| dir.join(name))
        .find(|candidate| is_executable(candidate))
}

/// Every distinct executable named `name` on `path`, in PATH order.
/// Symlinks pointing to the same canonical file are collapsed.
pub fn executables_in(name: &str, path: &OsStr) -> Vec<PathBuf> {
    let mut seen = HashSet::new();
    let mut found = Vec::new();
    for dir in std::env::split_paths(path) {
        let candidate = dir.join(name);
        if !is_executable(&candidate) {
            continue;
        }
        let key = fs::canonicalize(&candidate).unwrap_or_else(|_| candidate.clone());
        if seen.insert(key) {
            found.push(candidate);
        }
    }
    found
}

#[cfg(unix)]
fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    fs::metadata(path)
        .map(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

#[cfg(not(unix))]
fn is_executable(path: &Path) -> bool {
    fs::metadata(path)
        .map(|meta| meta.is_file())
        .unwrap_or(false)
}

/// Return the first line of `<name> --version`, if the tool is installed and responds.
pub fn version_of(name: &str) -> std::io::Result<Option<String>> {
    let Some(exe) = which(name) else {
        return Ok(None);
    };
    cmd::first_line_path(&exe, &["--version"])
}

/// Whether this binary is running on macOS.
pub fn is_macos() -> bool {
    std::env::consts::OS == "macos"
}

#[cfg(test)]
mod tests {
    use super::{version_of, which, which_in};

    #[test]
    fn which_finds_a_tool_that_is_always_present() {
        assert!(which("sh").is_some(), "expected `sh` to resolve on PATH");
    }

    #[test]
    fn which_returns_none_for_a_tool_that_does_not_exist() {
        assert!(which("definitely-not-a-real-tool-xyz").is_none());
    }

    #[test]
    fn version_of_is_none_for_a_tool_that_is_not_installed() {
        assert!(version_of("definitely-not-a-real-tool-xyz")
            .unwrap()
            .is_none());
    }

    struct TempDir(std::path::PathBuf);

    impl TempDir {
        fn new(label: &str) -> Self {
            let dir = std::env::temp_dir()
                .join(format!("coffee-tool-test-{}-{label}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).expect("create temp dir");
            Self(dir)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn version_of_reads_a_single_line() {
        let dir = TempDir::new("version");
        let name = "coffee-fake-version";
        let tool = dir.0.join(name);
        std::fs::write(&tool, "#!/bin/sh\nprintf 'fake 1.2.3\\nsecond line\\n'\n")
            .expect("write fake tool");

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755))
                .expect("make fake tool executable");
        }

        let found = which_in(name, dir.0.as_os_str());
        assert_eq!(found.as_deref(), Some(tool.as_path()));

        let version = crate::cmd::first_line_path(&tool, &["--version"])
            .expect("the probe should complete")
            .expect("the fake tool should report a version");

        assert_eq!(version, "fake 1.2.3");
        assert!(!version.contains('\n'));
    }

    #[test]
    fn which_in_ignores_a_directory_that_does_not_contain_the_tool() {
        let empty = TempDir::new("empty");
        assert_eq!(which_in("nothing-here", empty.0.as_os_str()), None);
    }
}
