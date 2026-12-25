//! App leftover data discovery, data-mode selection, holdbacks, UUID container
//! metadata checks, and native-messaging manifest physical containment checks.
//!
//! Data modes (plan section 9.3):
//! - `own` (default): exact bundle-ID leaves directly under named Library
//!   containers, exact preferences/state/cache paths, and embedded extension IDs
//!   owned by the app. Name-matched data is listed but NOT preselected.
//! - `--with-data`: preselects owned personal rows EXCEPT holdbacks.
//! - `--keep-data`: no data rows selected.
//!
//! Holdbacks are NEVER auto-selected, even with `--with-data` or `--yes`:
//! - browser profile roots and their WebKit/HTTPStorage/Cookie stores
//! - Group Containers (`~/Library/Group Containers/**`)
//! - game/ROM libraries (CrossOver, Whisky, OpenEmu, RetroArch, etc.)
//! - VM libraries (UTM, VirtualBuddy, Parallels, VMware Fusion, OrbStack, etc.)
//! - legacy model stores (LM Studio, Ollama, etc.)
//! - Steam Application Support root (`~/Library/Application Support/Steam`) and everything beneath
//! - shared `~/Library/Unity` and `~/Library/Application Support/Epic` roots

use super::inventory::{measure_container_fda_safe, InstalledApp};
use super::plist::parse_plist_file;
use clean::accounting::SizeEstimate;
use clean::plan::FileIdentity;
use clean::safety::deny::{is_equal_or_beneath, normalize_lexical, resolve_physical_best_effort};
use clean::safety::path::capture_identity;
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

/// User-selected data removal mode for `coffee uninstall`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum DataMode {
    /// Exact bundle-ID leaves and embedded extension IDs owned by the app.
    #[default]
    Own,
    /// Include owned personal data rows, still excluding all holdbacks.
    WithData,
    /// Remove only the app bundle; keep all data rows.
    KeepData,
}

/// Classification of one discovered leftover data row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DataClass {
    /// Exact bundle-ID or embedded extension-ID leaf directly under a Library container.
    Own,
    /// Owned personal data row (preselected only with `--with-data`).
    Personal,
    /// Name-matched / framework / release-channel / JetBrains selector leaf (listed, not preselected in `own`).
    NameMatched,
    /// Protected holdback row (NEVER auto-selected, even with `--with-data` or `--yes`).
    Holdback,
}

/// One discovered leftover data candidate for an app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataRow {
    pub root: PathBuf,
    pub relative: PathBuf,
    pub path: PathBuf,
    pub identity: FileIdentity,
    pub owner_uid: u32,
    pub class: DataClass,
    pub selected: bool,
    pub reason: String,
    pub estimate: SizeEstimate,
}

/// Result of discovering leftover data for an app.
#[derive(Debug, Default, Clone)]
pub struct DataDiscovery {
    pub rows: Vec<DataRow>,
    pub incomplete: bool,
    pub warnings: Vec<String>,
}

/// Named Library subdirs inspected for exact boring bundle-ID leaves.
const OWNED_LIBRARY_DIRS: &[&str] = &[
    "Library/Application Support",
    "Library/Caches",
    "Library/Logs",
    "Library/HTTPStorages",
    "Library/WebKit",
    "Library/Containers",
    "Library/Saved Application State",
    "Library/Application Scripts",
];

/// Browser bundle-ID/name markers whose profile roots and WebKit/HTTPStorage/Cookie
/// stores are holdbacks.
const BROWSER_MARKERS: &[&str] = &[
    "com.google.chrome",
    "org.chromium.chromium",
    "com.brave.browser",
    "com.microsoft.edgemac",
    "company.thebrowser.browser",
    "company.thebrowser.dia",
    "org.mozilla.firefox",
    "org.mozilla.nightly",
    "com.apple.safari",
    "app.zen-browser.zen",
    "com.kagi.kagimacOS",
    "com.vivaldi.vivaldi",
    "com.operasoftware.opera",
    "chrome",
    "chromium",
    "brave",
    "firefox",
    "safari",
    "edge",
    "arc",
    "vivaldi",
    "opera",
];

/// Game / ROM library holdback markers (never auto-selected).
const GAME_ROM_MARKERS: &[&str] = &[
    "crossover",
    "whisky",
    "openemu",
    "retroarch",
    "dolphin",
    "pcsx2",
    "rpcs3",
    "ryujinx",
    "yuzu",
    "citra",
    "cemu",
    "ppsspp",
    "heroic",
    "lutris",
    "gog galaxy",
    "battle.net",
    "blizzard",
    "riot games",
    "steam",
    "com.valvesoftware.steam",
];

/// VM library holdback markers (never auto-selected).
const VM_MARKERS: &[&str] = &[
    "utm",
    "com.utmapp.utm",
    "virtualbuddy",
    "codes.rambo.virtualbuddy",
    "parallels",
    "vmware fusion",
    "orbstack",
    "tart",
    "lima",
    "colima",
];

/// Legacy local AI model store holdback markers (never auto-selected).
const MODEL_STORE_MARKERS: &[&str] = &[
    "lm studio",
    "lmstudio",
    "ai.elementlabs.lmstudio",
    "ollama",
    "gpt4all",
    "jan",
    "huggingface",
];

/// Native-messaging host directories checked with physical containment.
const NATIVE_MESSAGING_DIRS: &[&str] = &[
    "Library/Application Support/Google/Chrome/NativeMessagingHosts",
    "Library/Application Support/Chromium/NativeMessagingHosts",
    "Library/Application Support/BraveSoftware/Brave-Browser/NativeMessagingHosts",
    "Library/Application Support/Microsoft Edge/NativeMessagingHosts",
    "Library/Application Support/Arc/User Data/NativeMessagingHosts",
    "Library/Application Support/Mozilla/NativeMessagingHosts",
];

mod discover;
mod holdbacks;
mod util;

pub use discover::discover_app_data;
pub use holdbacks::holdback_reason;
pub use util::{jetbrains_product_version_dir, native_messaging_points_into_bundle};
