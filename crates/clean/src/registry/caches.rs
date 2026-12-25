//! Compiled registry of exact cache targets (plan section 9.4).
//!
//! Deliberately excludes:
//! - Playwright browser runtimes (`ms-playwright*`)
//! - Whole Homebrew cache root (`~/Library/Caches/Homebrew`) and `brew cleanup`
//! - `nb cleanup`, `pnpm store prune`, DNS/QuickLook flushes
//! - Cargo `registry/src`, `git`, `bin`, `advisory-db`
//! - Agent databases, snapshots, history, tools, providers
//! - Browser profiles, history, cookies, and Application Support roots

use std::path::{Path, PathBuf};

/// How a cache registry entry maps to concrete candidate paths beneath an allowed root.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CacheMatchKind {
    /// One exact path: `allowed_root / relative`.
    Exact,
    /// Direct child directories/entries inside `allowed_root` (used for `~/.npm/_npx/<hash>`).
    DirectChildren,
    /// Exact `Cache`, `Code Cache`, `GPUCache` subtrees under a browser cache root
    /// (directly or beneath `Default`, `Profile *`, `System Profile`, `Guest Profile`).
    BrowserCacheSubtrees,
}

/// Platform filter for a compiled cache registry entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Platform {
    Any,
    Macos,
    Linux,
}

impl Platform {
    pub fn matches_current(self) -> bool {
        match self {
            Self::Any => true,
            Self::Macos => cfg!(target_os = "macos"),
            Self::Linux => cfg!(target_os = "linux"),
        }
    }
}

/// One compiled, evidence-backed cache target definition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CacheTargetSpec {
    pub id: &'static str,
    pub label: &'static str,
    /// Parent root relative to `$HOME` (never deleted itself).
    pub allowed_root_rel: &'static str,
    /// Relative target beneath `allowed_root_rel` (empty only for `DirectChildren`/`BrowserCacheSubtrees`).
    pub target_rel: &'static str,
    pub match_kind: CacheMatchKind,
    pub platform: Platform,
    /// Exact owner executable basenames that block this cache while running (used for browsers).
    pub blocking_exe_names: &'static [&'static str],
}

impl CacheTargetSpec {
    pub fn allowed_root(&self, home: &Path) -> PathBuf {
        home.join(self.allowed_root_rel)
    }

    pub fn exact_path(&self, home: &Path) -> Option<PathBuf> {
        match self.match_kind {
            CacheMatchKind::Exact => Some(self.allowed_root(home).join(self.target_rel)),
            CacheMatchKind::DirectChildren | CacheMatchKind::BrowserCacheSubtrees => None,
        }
    }

    /// Extra name/type filter for `DirectChildren` targets (e.g. npm `_npx` 16-hex sandboxes).
    pub fn allows_direct_child(&self, name: &std::ffi::OsStr, is_dir: bool) -> bool {
        if self.id == "npm-npx-sandbox" {
            use std::os::unix::ffi::OsStrExt;
            let bytes = name.as_bytes();
            return is_dir && bytes.len() == 16 && bytes.iter().all(u8::is_ascii_hexdigit);
        }
        true
    }
}

/// Exact allowed browser cache subtree names.
pub const BROWSER_CACHE_SUBTREES: &[&str] = &["Cache", "Code Cache", "GPUCache"];

/// Known browser profile directory names under a browser cache root.
pub fn is_browser_profile_dir(name: &str) -> bool {
    name == "Default"
        || name == "System Profile"
        || name == "Guest Profile"
        || name
            .strip_prefix("Profile ")
            .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()))
}

const CHROME_EXES: &[&str] = &[
    "Google Chrome",
    "Google Chrome Helper",
    "chrome",
    "google-chrome",
];
const CHROMIUM_EXES: &[&str] = &["Chromium", "chromium", "chromium-browser"];
const BRAVE_EXES: &[&str] = &["Brave Browser", "brave", "brave-browser"];
const EDGE_EXES: &[&str] = &["Microsoft Edge", "msedge", "microsoft-edge"];
const ARC_EXES: &[&str] = &["Arc"];

/// Exact compiled cache registry for section 9.4.
///
/// Order is deterministic and serves as the baseline registry for both discovery
/// and tests.
pub const CACHE_REGISTRY: &[CacheTargetSpec] = &[
    // pnpm metadata caches (never the content-addressed store).
    CacheTargetSpec {
        id: "pnpm-metadata-xdg",
        label: "pnpm metadata cache",
        allowed_root_rel: ".cache",
        target_rel: "pnpm",
        match_kind: CacheMatchKind::Exact,
        platform: Platform::Any,
        blocking_exe_names: &[],
    },
    CacheTargetSpec {
        id: "pnpm-metadata-macos",
        label: "pnpm metadata cache (macOS)",
        allowed_root_rel: "Library/Caches",
        target_rel: "pnpm",
        match_kind: CacheMatchKind::Exact,
        platform: Platform::Macos,
        blocking_exe_names: &[],
    },
    // npm tarball cache.
    CacheTargetSpec {
        id: "npm-cacache",
        label: "npm cache",
        allowed_root_rel: ".npm",
        target_rel: "_cacache",
        match_kind: CacheMatchKind::Exact,
        platform: Platform::Any,
        blocking_exe_names: &[],
    },
    // npm npx sandboxes individually (never the whole `_npx` root).
    CacheTargetSpec {
        id: "npm-npx-sandbox",
        label: "npm npx sandbox",
        allowed_root_rel: ".npm/_npx",
        target_rel: "",
        match_kind: CacheMatchKind::DirectChildren,
        platform: Platform::Any,
        blocking_exe_names: &[],
    },
    // Cargo tarball cache only (never `registry/src`, `git`, `bin`, `advisory-db`).
    CacheTargetSpec {
        id: "cargo-registry-cache",
        label: "Cargo registry tarball cache",
        allowed_root_rel: ".cargo/registry",
        target_rel: "cache",
        match_kind: CacheMatchKind::Exact,
        platform: Platform::Any,
        blocking_exe_names: &[],
    },
    // Codex runtimes.
    CacheTargetSpec {
        id: "codex-runtimes",
        label: "Codex runtimes cache",
        allowed_root_rel: ".cache",
        target_rel: "codex-runtimes",
        match_kind: CacheMatchKind::Exact,
        platform: Platform::Any,
        blocking_exe_names: &[],
    },
    // Agent logs only (never databases, snapshots, history, tools, providers).
    CacheTargetSpec {
        id: "t3-logs",
        label: "T3 Code logs",
        allowed_root_rel: ".t3/userdata",
        target_rel: "logs",
        match_kind: CacheMatchKind::Exact,
        platform: Platform::Any,
        blocking_exe_names: &[],
    },
    CacheTargetSpec {
        id: "opencode-logs",
        label: "OpenCode logs",
        allowed_root_rel: ".local/share/opencode",
        target_rel: "log",
        match_kind: CacheMatchKind::Exact,
        platform: Platform::Any,
        blocking_exe_names: &[],
    },
    // Nix evaluation cache.
    CacheTargetSpec {
        id: "nix-eval-cache",
        label: "Nix eval cache",
        allowed_root_rel: ".cache",
        target_rel: "nix",
        match_kind: CacheMatchKind::Exact,
        platform: Platform::Any,
        blocking_exe_names: &[],
    },
    // Developer tool caches.
    CacheTargetSpec {
        id: "gradle-caches",
        label: "Gradle caches",
        allowed_root_rel: ".gradle",
        target_rel: "caches",
        match_kind: CacheMatchKind::Exact,
        platform: Platform::Any,
        blocking_exe_names: &[],
    },
    CacheTargetSpec {
        id: "gradle-daemon",
        label: "Gradle daemon logs/state",
        allowed_root_rel: ".gradle",
        target_rel: "daemon",
        match_kind: CacheMatchKind::Exact,
        platform: Platform::Any,
        blocking_exe_names: &[],
    },
    CacheTargetSpec {
        id: "xcode-derived-data",
        label: "Xcode DerivedData",
        allowed_root_rel: "Library/Developer/Xcode",
        target_rel: "DerivedData",
        match_kind: CacheMatchKind::Exact,
        platform: Platform::Macos,
        blocking_exe_names: &[],
    },
    CacheTargetSpec {
        id: "core-simulator-caches",
        label: "CoreSimulator caches",
        allowed_root_rel: "Library/Developer/CoreSimulator",
        target_rel: "Caches",
        match_kind: CacheMatchKind::Exact,
        platform: Platform::Macos,
        blocking_exe_names: &[],
    },
    CacheTargetSpec {
        id: "opencode-cache",
        label: "OpenCode cache",
        allowed_root_rel: ".cache",
        target_rel: "opencode",
        match_kind: CacheMatchKind::Exact,
        platform: Platform::Any,
        blocking_exe_names: &[],
    },
    CacheTargetSpec {
        id: "opencode-tool-output",
        label: "OpenCode tool output cache",
        allowed_root_rel: ".local/share/opencode",
        target_rel: "tool-output",
        match_kind: CacheMatchKind::Exact,
        platform: Platform::Any,
        blocking_exe_names: &[],
    },
    CacheTargetSpec {
        id: "codex-tmp",
        label: "Codex temp cache",
        allowed_root_rel: ".codex",
        target_rel: ".tmp",
        match_kind: CacheMatchKind::Exact,
        platform: Platform::Any,
        blocking_exe_names: &[],
    },
    CacheTargetSpec {
        id: "claude-shell-snapshots",
        label: "Claude shell snapshots",
        allowed_root_rel: ".claude",
        target_rel: "shell-snapshots",
        match_kind: CacheMatchKind::Exact,
        platform: Platform::Any,
        blocking_exe_names: &[],
    },
    CacheTargetSpec {
        id: "t3-caches",
        label: "T3 Code caches",
        allowed_root_rel: ".t3",
        target_rel: "caches",
        match_kind: CacheMatchKind::Exact,
        platform: Platform::Any,
        blocking_exe_names: &[],
    },
    CacheTargetSpec {
        id: "t3-scratch",
        label: "T3 Code scratch",
        allowed_root_rel: ".t3",
        target_rel: "scratch",
        match_kind: CacheMatchKind::Exact,
        platform: Platform::Any,
        blocking_exe_names: &[],
    },
    // App cache: Spotify.
    CacheTargetSpec {
        id: "spotify-cache",
        label: "Spotify cache",
        allowed_root_rel: "Library/Caches",
        target_rel: "com.spotify.client",
        match_kind: CacheMatchKind::Exact,
        platform: Platform::Macos,
        blocking_exe_names: &["Spotify"],
    },
    // Browser cache subtrees only (`Cache`, `Code Cache`, `GPUCache`).
    CacheTargetSpec {
        id: "chrome-cache-macos",
        label: "Google Chrome cache",
        allowed_root_rel: "Library/Caches/Google/Chrome",
        target_rel: "",
        match_kind: CacheMatchKind::BrowserCacheSubtrees,
        platform: Platform::Macos,
        blocking_exe_names: CHROME_EXES,
    },
    CacheTargetSpec {
        id: "chrome-cache-linux",
        label: "Google Chrome cache",
        allowed_root_rel: ".cache/google-chrome",
        target_rel: "",
        match_kind: CacheMatchKind::BrowserCacheSubtrees,
        platform: Platform::Linux,
        blocking_exe_names: CHROME_EXES,
    },
    CacheTargetSpec {
        id: "chromium-cache-macos",
        label: "Chromium cache",
        allowed_root_rel: "Library/Caches/Chromium",
        target_rel: "",
        match_kind: CacheMatchKind::BrowserCacheSubtrees,
        platform: Platform::Macos,
        blocking_exe_names: CHROMIUM_EXES,
    },
    CacheTargetSpec {
        id: "chromium-cache-linux",
        label: "Chromium cache",
        allowed_root_rel: ".cache/chromium",
        target_rel: "",
        match_kind: CacheMatchKind::BrowserCacheSubtrees,
        platform: Platform::Linux,
        blocking_exe_names: CHROMIUM_EXES,
    },
    CacheTargetSpec {
        id: "brave-cache-macos",
        label: "Brave cache",
        allowed_root_rel: "Library/Caches/BraveSoftware/Brave-Browser",
        target_rel: "",
        match_kind: CacheMatchKind::BrowserCacheSubtrees,
        platform: Platform::Macos,
        blocking_exe_names: BRAVE_EXES,
    },
    CacheTargetSpec {
        id: "brave-cache-linux",
        label: "Brave cache",
        allowed_root_rel: ".cache/BraveSoftware/Brave-Browser",
        target_rel: "",
        match_kind: CacheMatchKind::BrowserCacheSubtrees,
        platform: Platform::Linux,
        blocking_exe_names: BRAVE_EXES,
    },
    CacheTargetSpec {
        id: "edge-cache-macos",
        label: "Microsoft Edge cache",
        allowed_root_rel: "Library/Caches/Microsoft Edge",
        target_rel: "",
        match_kind: CacheMatchKind::BrowserCacheSubtrees,
        platform: Platform::Macos,
        blocking_exe_names: EDGE_EXES,
    },
    CacheTargetSpec {
        id: "edge-cache-linux",
        label: "Microsoft Edge cache",
        allowed_root_rel: ".cache/microsoft-edge",
        target_rel: "",
        match_kind: CacheMatchKind::BrowserCacheSubtrees,
        platform: Platform::Linux,
        blocking_exe_names: EDGE_EXES,
    },
    CacheTargetSpec {
        id: "arc-cache-macos",
        label: "Arc cache",
        allowed_root_rel: "Library/Caches/Arc",
        target_rel: "",
        match_kind: CacheMatchKind::BrowserCacheSubtrees,
        platform: Platform::Macos,
        blocking_exe_names: ARC_EXES,
    },
];

/// Return all registry entries applicable to the current OS platform.
pub fn active_registry() -> Vec<&'static CacheTargetSpec> {
    CACHE_REGISTRY
        .iter()
        .filter(|spec| spec.platform.matches_current())
        .collect()
}
