//! Compiled registry of exact cache targets (plan section 9.4).
//!
//! Deliberately excludes:
//! - Playwright browser runtimes (`ms-playwright*`)
//! - Whole Homebrew cache root (`~/Library/Caches/Homebrew`) (handled only by its owner)
//! - `nb cleanup`, DNS/QuickLook flushes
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
    /// Only known siblings under a shared cache root, leaving other state alone.
    NamedChildren(&'static [&'static str]),
    /// Exact cache subtrees under a browser cache root
    /// (directly or beneath `Default`, `Profile *`, `System Profile`, `Guest Profile`).
    BrowserCacheSubtrees,
    /// Specific cache leaves inside child directories matching `prefix`
    /// (for example Electron `Partitions/t3code-preview-*/{Cache,Code Cache}`).
    PartitionCacheSubtrees {
        prefix: &'static str,
        leaves: &'static [&'static str],
    },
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
    /// Relative target beneath `allowed_root_rel` (empty for multi-target entries).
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
            _ => None,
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
pub const BROWSER_CACHE_SUBTREES: &[&str] = &[
    "Cache",
    "Code Cache",
    "GPUCache",
    "ShaderCache",
    "GrShaderCache",
    "DawnCache",
    "GraphiteDawnCache",
    "DawnGraphiteCache",
    "DawnWebGPUCache",
];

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
const T3_CODE_EXES: &[&str] = &[
    "T3 Code",
    "T3 Code Helper",
    "T3 Code (Alpha)",
    "T3 Code (Alpha) Helper",
    "T3 Code (Nightly)",
    "T3 Code (Nightly) Helper",
    "t3code",
    "t3-resource-monitor",
];
const T3_PREVIEW_LEAVES: &[&str] = &["Cache", "Code Cache"];

const fn cache(
    id: &'static str,
    label: &'static str,
    root: &'static str,
    target: &'static str,
    platform: Platform,
    owners: &'static [&'static str],
) -> CacheTargetSpec {
    CacheTargetSpec {
        id,
        label,
        allowed_root_rel: root,
        target_rel: target,
        match_kind: CacheMatchKind::Exact,
        platform,
        blocking_exe_names: owners,
    }
}

// Electron keeps user data next to caches. Only select Chromium cache leaves.
const fn electron(
    id: &'static str,
    label: &'static str,
    root: &'static str,
    owners: &'static [&'static str],
) -> CacheTargetSpec {
    CacheTargetSpec {
        id,
        label,
        allowed_root_rel: root,
        target_rel: "",
        match_kind: CacheMatchKind::BrowserCacheSubtrees,
        platform: Platform::Macos,
        blocking_exe_names: owners,
    }
}

/// Exact compiled cache registry for section 9.4.
///
/// Order is deterministic and serves as the baseline registry for both discovery
/// and tests.
pub const CACHE_REGISTRY: &[CacheTargetSpec] = &[
    cache(
        "zsh-completions",
        "Zsh completion cache",
        "",
        ".zcompdump",
        Platform::Any,
        &[],
    ),
    cache(
        "nvim-luac",
        "Neovim compiled Lua",
        ".cache/nvim",
        "luac",
        Platform::Any,
        &["nvim"],
    ),
    cache(
        "nvim-images",
        "Neovim image cache",
        ".cache/nvim/snacks",
        "image",
        Platform::Any,
        &["nvim"],
    ),
    cache(
        "giget",
        "Giget templates",
        ".cache",
        "giget",
        Platform::Any,
        &["giget"],
    ),
    cache(
        "bun-transpiler",
        "Bun transpiler cache",
        ".cache/bun",
        "@t@",
        Platform::Any,
        &["bun"],
    ),
    cache(
        "tombi-schemas",
        "Tombi schemas",
        ".cache/tombi",
        "https",
        Platform::Any,
        &["tombi"],
    ),
    cache(
        "treefmt-xdg",
        "Treefmt cache",
        ".cache",
        "treefmt",
        Platform::Any,
        &["treefmt"],
    ),
    cache(
        "treefmt-macos",
        "Treefmt cache",
        "Library/Caches",
        "treefmt",
        Platform::Macos,
        &["treefmt"],
    ),
    cache(
        "degit-macos",
        "Degit templates",
        "Library/Caches",
        "degit",
        Platform::Macos,
        &["degit"],
    ),
    cache(
        "gh-actions-lock",
        "GitHub Actions lock cache",
        "Library/Caches",
        "gh-actions-lock",
        Platform::Macos,
        &["gh-actions-lock"],
    ),
    cache(
        "vicinae-images",
        "Vicinae image cache",
        ".cache/vicinae",
        "images",
        Platform::Any,
        &["vicinae", "Vicinae"],
    ),
    cache(
        "antigravity-logs",
        "Antigravity logs",
        "Library/Logs",
        "Antigravity",
        Platform::Macos,
        &["Antigravity", "Antigravity Helper"],
    ),
    cache(
        "mac-retired-reports",
        "Retired diagnostic reports",
        "Library/Logs/DiagnosticReports",
        "Retired",
        Platform::Macos,
        &["ReportCrash"],
    ),
    cache(
        "mac-help-downloads",
        "Help downloads",
        "Library/Caches/com.apple.helpd",
        "fsCachedData",
        Platform::Macos,
        &["helpd"],
    ),
    CacheTargetSpec {
        match_kind: CacheMatchKind::NamedChildren(&[
            "spotlight_model_resources",
            "spotlight_phrase_dictionary.map",
            "spotlight_stopword.map",
            "correction_dict_url",
            "autofill_tld_whitelist_url",
            "dictionary_resources_url",
            "silhouette_topic_mapping",
        ]),
        ..cache(
            "mac-spotlight",
            "Spotlight resources",
            "Library/Caches/com.apple.parsecd",
            "",
            Platform::Macos,
            &[],
        )
    },
    CacheTargetSpec {
        match_kind: CacheMatchKind::NamedChildren(&[
            "DynamicUI",
            "PaymentSheetsUI",
            "Engagement",
            "Metrics",
        ]),
        ..cache(
            "mac-media",
            "Apple Media Services cache",
            "Library/Caches/com.apple.AppleMediaServices",
            "",
            Platform::Macos,
            &["App Store", "Music", "TV"],
        )
    },
    cache(
        "npm-logs",
        "npm logs",
        ".npm",
        "_logs",
        Platform::Any,
        &["npm"],
    ),
    cache(
        "npm-prebuilds",
        "npm prebuilds",
        ".npm",
        "_prebuilds",
        Platform::Any,
        &["npm"],
    ),
    cache(
        "bun-downloads",
        "Bun package cache",
        ".bun/install",
        "cache",
        Platform::Any,
        &["bun"],
    ),
    cache(
        "bun-macos",
        "Bun cache",
        "Library/Caches",
        "bun",
        Platform::Macos,
        &["bun"],
    ),
    cache(
        "pip-xdg",
        "pip downloads",
        ".cache",
        "pip",
        Platform::Any,
        &["pip", "pip3"],
    ),
    cache(
        "pip-macos",
        "pip downloads",
        "Library/Caches",
        "pip",
        Platform::Macos,
        &["pip", "pip3"],
    ),
    cache(
        "yarn-xdg",
        "Yarn cache",
        ".cache",
        "yarn",
        Platform::Any,
        &["yarn"],
    ),
    cache(
        "yarn-macos",
        "Yarn cache",
        "Library/Caches",
        "Yarn",
        Platform::Macos,
        &["yarn"],
    ),
    cache(
        "go-build-xdg",
        "Go build cache",
        ".cache",
        "go-build",
        Platform::Any,
        &["go", "gopls"],
    ),
    cache(
        "go-build-macos",
        "Go build cache",
        "Library/Caches",
        "go-build",
        Platform::Macos,
        &["go", "gopls"],
    ),
    cache(
        "gh-cache",
        "GitHub CLI cache",
        ".cache",
        "gh",
        Platform::Any,
        &["gh"],
    ),
    cache(
        "typescript-cache",
        "TypeScript cache",
        ".cache",
        "typescript",
        Platform::Any,
        &["tsserver"],
    ),
    cache(
        "zig-cache",
        "Zig cache",
        ".cache",
        "zig",
        Platform::Any,
        &["zig", "zls"],
    ),
    cache(
        "ruff-cache",
        "Ruff cache",
        ".cache",
        "ruff",
        Platform::Any,
        &["ruff"],
    ),
    cache(
        "simulator-logs",
        "CoreSimulator logs",
        "Library/Logs",
        "CoreSimulator",
        Platform::Macos,
        &["Simulator"],
    ),
    cache(
        "zed-logs",
        "Zed logs",
        "Library/Logs",
        "Zed",
        Platform::Macos,
        &["zed", "Zed"],
    ),
    cache(
        "zed-cache",
        "Zed cache",
        "Library/Caches",
        "Zed",
        Platform::Macos,
        &["zed", "Zed"],
    ),
    cache(
        "zed-npm",
        "Zed npm cache",
        "Library/Application Support/Zed/node/cache",
        "_cacache",
        Platform::Macos,
        &["zed", "Zed"],
    ),
    cache(
        "t3-update",
        "T3 updater archive",
        "Library/Caches/t3code-updater",
        "update.zip",
        Platform::Macos,
        &["ShipIt"],
    ),
    cache(
        "mac-help",
        "Generated Help cache",
        "Library/Caches/com.apple.helpd",
        "Generated",
        Platform::Macos,
        &["helpd"],
    ),
    CacheTargetSpec {
        match_kind: CacheMatchKind::NamedChildren(&[
            "Resources",
            "ActiveTileGroup.pbd",
            "ResourceManifest.pbd",
            "SearchAttribution.pbd",
        ]),
        ..cache(
            "mac-geo",
            "Map tile cache",
            "Library/Caches/GeoServices",
            "",
            Platform::Macos,
            &["Maps", "geod", "com.apple.geod"],
        )
    },
    CacheTargetSpec {
        id: "mac-geod-tmp",
        label: "Geod temp files",
        allowed_root_rel: "Library/Containers/com.apple.geod/Data/tmp",
        target_rel: "",
        match_kind: CacheMatchKind::DirectChildren,
        platform: Platform::Macos,
        blocking_exe_names: &["Maps", "geod", "com.apple.geod"],
    },
    cache(
        "mac-crash",
        "Crash reporter cache",
        "Library/Caches",
        "SentryCrash",
        Platform::Macos,
        &[],
    ),
    cache(
        "mac-gamekit",
        "GameKit cache",
        "Library/Caches",
        "GameKit",
        Platform::Macos,
        &["gamepolicyd"],
    ),
    cache(
        "google-crx",
        "Google updater extensions",
        "Library/Application Support/Google/GoogleUpdater",
        "crx_cache",
        Platform::Macos,
        &["GoogleUpdater"],
    ),
    cache(
        "zed-npm-logs",
        "Zed npm logs",
        "Library/Application Support/Zed/node/cache",
        "_logs",
        Platform::Macos,
        &["Zed", "zed"],
    ),
    cache(
        "google-old-log",
        "Google updater old log",
        "Library/Application Support/Google/GoogleUpdater",
        "updater_history.jsonl.old",
        Platform::Macos,
        &["GoogleUpdater"],
    ),
    electron(
        "vscode-cache",
        "VS Code cache",
        "Library/Application Support/Code",
        &["Code", "Code Helper", "Electron"],
    ),
    electron(
        "cursor-cache",
        "Cursor cache",
        "Library/Application Support/Cursor",
        &["Cursor", "Cursor Helper", "Electron"],
    ),
    electron(
        "antigravity-cache",
        "Antigravity cache",
        "Library/Application Support/Antigravity",
        &["Antigravity", "Antigravity Helper", "Electron"],
    ),
    electron(
        "discord-cache",
        "Discord cache",
        "Library/Application Support/discord",
        &["Discord", "Discord Helper"],
    ),
    electron(
        "slack-cache",
        "Slack cache",
        "Library/Application Support/Slack",
        &["Slack", "Slack Helper"],
    ),
    electron(
        "notion-cache",
        "Notion cache",
        "Library/Application Support/Notion",
        &["Notion", "Notion Helper"],
    ),
    electron(
        "obsidian-cache",
        "Obsidian cache",
        "Library/Application Support/obsidian",
        &["Obsidian", "Obsidian Helper"],
    ),
    electron(
        "teams-cache",
        "Teams cache",
        "Library/Application Support/Microsoft/Teams",
        &["Teams", "Microsoft Teams"],
    ),
    electron(
        "figma-cache",
        "Figma cache",
        "Library/Application Support/Figma",
        &["Figma", "Figma Helper"],
    ),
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
    // T3 Code embedded preview browser partitions (never Cookies, Local Storage, IndexedDB, or Service Worker).
    CacheTargetSpec {
        id: "t3-preview-cache-macos",
        label: "T3 Code preview cache",
        allowed_root_rel: "Library/Application Support/t3code-v2/Partitions",
        target_rel: "",
        match_kind: CacheMatchKind::PartitionCacheSubtrees {
            prefix: "t3code-preview-",
            leaves: T3_PREVIEW_LEAVES,
        },
        platform: Platform::Macos,
        blocking_exe_names: T3_CODE_EXES,
    },
    CacheTargetSpec {
        id: "t3-alpha-preview-cache-macos",
        label: "T3 Code (Alpha) preview cache",
        allowed_root_rel: "Library/Application Support/T3 Code (Alpha)/Partitions",
        target_rel: "",
        match_kind: CacheMatchKind::PartitionCacheSubtrees {
            prefix: "t3code-preview-",
            leaves: T3_PREVIEW_LEAVES,
        },
        platform: Platform::Macos,
        blocking_exe_names: T3_CODE_EXES,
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
    CacheTargetSpec {
        id: "spotify-cache-linux",
        label: "Spotify cache",
        allowed_root_rel: ".cache",
        target_rel: "spotify",
        match_kind: CacheMatchKind::Exact,
        platform: Platform::Linux,
        blocking_exe_names: &["spotify", "Spotify"],
    },
    CacheTargetSpec {
        id: "thumbnails-xdg",
        label: "Thumbnail cache",
        allowed_root_rel: ".cache",
        target_rel: "thumbnails",
        match_kind: CacheMatchKind::Exact,
        platform: Platform::Linux,
        blocking_exe_names: &[],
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
    // Brave keeps GPU/Dawn/shader caches and downloaded CRX components under Application Support.
    CacheTargetSpec {
        id: "brave-app-support-cache-macos",
        label: "Brave browser caches",
        allowed_root_rel: "Library/Application Support/BraveSoftware/Brave-Browser",
        target_rel: "",
        match_kind: CacheMatchKind::BrowserCacheSubtrees,
        platform: Platform::Macos,
        blocking_exe_names: BRAVE_EXES,
    },
    CacheTargetSpec {
        id: "brave-crx-cache-macos",
        label: "Brave component CRX cache",
        allowed_root_rel:
            "Library/Application Support/BraveSoftware/Brave-Browser/component_crx_cache",
        target_rel: "",
        match_kind: CacheMatchKind::DirectChildren,
        platform: Platform::Macos,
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
