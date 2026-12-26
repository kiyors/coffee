use super::*;

/// Captured metadata identity used to detect TOCTOU drift between plan and execution.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct FileIdentity {
    pub dev: u64,
    pub ino: u64,
    pub mode: u32,
    pub size: u64,
    pub mtime_ns: i128,
    pub ctime_ns: i128,
}

impl FileIdentity {
    /// Whether device, inode, and mode still match (used when pinning root directories
    /// whose mtime/size may change only as bounded children are checked).
    pub const fn matches_node(&self, other: &Self) -> bool {
        self.dev == other.dev && self.ino == other.ino && self.mode == other.mode
    }

    /// Whether every captured metadata field matches identically.
    pub const fn matches_exact(&self, other: &Self) -> bool {
        self.dev == other.dev
            && self.ino == other.ino
            && self.mode == other.mode
            && self.size == other.size
            && self.mtime_ns == other.mtime_ns
            && self.ctime_ns == other.ctime_ns
    }

    /// Whether this entry is a symlink according to its POSIX mode bits.
    #[cfg(unix)]
    // `mode_t` is `u16` on Darwin and `u32` on Linux.
    #[allow(clippy::unnecessary_cast)]
    pub const fn is_symlink(&self) -> bool {
        (self.mode & libc::S_IFMT as u32) == libc::S_IFLNK as u32
    }

    /// Whether this entry is a directory according to its POSIX mode bits.
    #[cfg(unix)]
    // `mode_t` is `u16` on Darwin and `u32` on Linux.
    #[allow(clippy::unnecessary_cast)]
    pub const fn is_dir(&self) -> bool {
        (self.mode & libc::S_IFMT as u32) == libc::S_IFDIR as u32
    }

    /// Whether this entry is a regular file according to its POSIX mode bits.
    #[cfg(unix)]
    // `mode_t` is `u16` on Darwin and `u32` on Linux.
    #[allow(clippy::unnecessary_cast)]
    pub const fn is_file(&self) -> bool {
        (self.mode & libc::S_IFMT as u32) == libc::S_IFREG as u32
    }
}

/// Evidence-bearing classification of a planned target.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum TargetKind {
    Directory,
    RegularFile,
    Symlink {
        link_target: PathBuf,
    },
    NixGeneration {
        profile_identity: FileIdentity,
        link_target: PathBuf,
        generation: u64,
        selected_generation: u64,
    },
    NixGcRoot {
        link_target: PathBuf,
        dangling: bool,
    },
    AppBundle {
        bundle_id: String,
        inventory_snapshot_id: String,
        family_id: String,
    },
    TrashEntry,
    ExternalMetadata,
}

/// A target anchored strictly beneath an allowed root with its planned identity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TargetRef {
    pub root: PathBuf,
    pub relative: PathBuf,
    pub identity: FileIdentity,
    pub kind: TargetKind,
}

impl TargetRef {
    /// Join `root` and `relative` for display or diagnostics.
    pub fn full_path(&self) -> PathBuf {
        if self.relative.as_os_str().is_empty() {
            self.root.clone()
        } else {
            self.root.join(&self.relative)
        }
    }

    /// Whether `relative` names a non-empty descendant path with only normal components.
    ///
    /// Rejects empty paths (equal to root), absolute paths, `.`, `..`, empty
    /// segments, and prefixes. Checks raw segments as well because
    /// `Path::components()` silently drops interior `.`.
    pub fn is_strictly_beneath_root(&self) -> bool {
        if self.relative.as_os_str().is_empty() || self.relative.is_absolute() {
            return false;
        }
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt;
            let bytes = self.relative.as_os_str().as_bytes();
            if bytes.starts_with(b"/") || bytes.ends_with(b"/") {
                return false;
            }
            let mut count = 0usize;
            for seg in bytes.split(|&b| b == b'/') {
                if seg.is_empty() || seg == b"." || seg == b".." {
                    return false;
                }
                count += 1;
            }
            if count == 0 {
                return false;
            }
        }
        let mut count = 0usize;
        for component in self.relative.components() {
            match component {
                Component::Normal(_) => count += 1,
                Component::CurDir
                | Component::ParentDir
                | Component::RootDir
                | Component::Prefix(_) => return false,
            }
        }
        count > 0
    }
}
