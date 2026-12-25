//! Comprehensive hermetic tests for M5 native uninstall (plan section 12.5).

pub(super) use super::args::{prompt_app_selection, UninstallArgs};
pub(super) use super::cask::{
    parse_brew_cask_info_json, parse_brew_list_cask_versions, validate_brew_args,
    BrewCommandOutput, CaskRunner,
};
pub(super) use super::data::{
    discover_app_data, holdback_reason, jetbrains_product_version_dir,
    native_messaging_points_into_bundle, DataClass, DataMode,
};
pub(super) use super::engine::{
    build_uninstall_plan, execute_uninstall_plan, running_holders_for_app, UninstallExecuteInput,
    UninstallPlanInput,
};
pub(super) use super::family::{evaluate_family_guard, FamilyGuardVerdict, FamilyHoldCause};
pub(super) use super::inventory::{
    scan_roots, AppInventory, AppInventoryProvider, AppScanRoot, InstalledApp,
};
pub(super) use super::launchd::inspect_app_launchd;
pub(super) use super::matching::{match_app_query, match_app_query_os, MatchOutcome};
pub(super) use clean::accounting;
pub(super) use clean::config::{Config, ConfigSnapshot};
pub(super) use clean::engine::{confirm_plan, ConfirmDecision};
pub(super) use clean::plan::{ActionKind, Outcome, Sink};
pub(super) use clean::report::{self, RunStatusKind};
pub(super) use clean::safety::deny::Denylist;
pub(super) use clean::safety::path::{
    capture_identity, current_uid, delete_verified_beneath, DeleteOptions,
};
pub(super) use clean::safety::process::{ProcessRecord, ProcessSnapshot, StaticProcessProbe};
pub(super) use clean::safety::whitelist::Whitelist;
pub(super) use std::collections::VecDeque;
pub(super) use std::fs;
pub(super) use std::io::Cursor;
pub(super) use std::path::{Path, PathBuf};
pub(super) use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
pub(super) use std::sync::Mutex;
pub(super) use std::time::{Duration, UNIX_EPOCH};

static COUNTER: AtomicU64 = AtomicU64::new(0);

/// RAII temporary directory whose drop cleans up via fd-relative `unlinkat`
/// rather than `std::fs::remove_dir_all`.
pub(super) struct TestDir {
    path: PathBuf,
}

impl TestDir {
    pub(super) fn new(label: &str) -> Self {
        let base = std::env::temp_dir()
            .canonicalize()
            .expect("canonicalize temp_dir");
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = base.join(format!(
            "coffee-uninstall-test-{}-{}-{label}-{id}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        fs::create_dir(&path).expect("create test dir");
        Self { path }
    }

    pub(super) fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        if !self.path.exists() {
            return;
        }
        let Some(parent) = self.path.parent() else {
            return;
        };
        let Some(name) = self.path.file_name() else {
            return;
        };
        let Ok(stat) = capture_identity(&self.path) else {
            return;
        };
        let _ = delete_verified_beneath(
            parent,
            Path::new(name),
            &DeleteOptions {
                expected_root: None,
                expected_target: stat.identity,
                expected_uid: current_uid(),
                guard: None,
            },
        );
    }
}

pub(super) fn write_plist(path: &Path, body: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    let xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0">
<dict>
{body}
</dict>
</plist>"#
    );
    fs::write(path, xml).unwrap();
}

pub(super) fn create_fake_app(
    root: &Path,
    bundle_name: &str,
    bundle_id: &str,
    display_name: Option<&str>,
    executable: Option<&str>,
    version: Option<&str>,
) -> PathBuf {
    let app_path = root.join(bundle_name);
    fs::create_dir_all(app_path.join("Contents/MacOS")).unwrap();
    fs::create_dir_all(app_path.join("Contents/Resources")).unwrap();
    let mut body = format!("<key>CFBundleIdentifier</key><string>{bundle_id}</string>\n");
    if let Some(name) = display_name {
        body.push_str(&format!(
            "<key>CFBundleDisplayName</key><string>{name}</string>\n"
        ));
    }
    if let Some(exe) = executable {
        body.push_str(&format!(
            "<key>CFBundleExecutable</key><string>{exe}</string>\n"
        ));
        fs::write(app_path.join("Contents/MacOS").join(exe), b"binary-payload").unwrap();
    } else {
        fs::write(app_path.join("Contents/MacOS/main"), b"binary-payload").unwrap();
    }
    if let Some(ver) = version {
        body.push_str(&format!(
            "<key>CFBundleShortVersionString</key><string>{ver}</string>\n"
        ));
    }
    write_plist(&app_path.join("Contents/Info.plist"), &body);
    app_path
}

pub(super) fn empty_config_snapshot() -> ConfigSnapshot {
    ConfigSnapshot {
        source_path: None,
        config: Config::default(),
        whitelist: Whitelist::empty(),
        fingerprint: "sha256:test".to_string(),
        loaded_from_disk: false,
    }
}

pub(super) struct FakeCaskRunner {
    program: PathBuf,
    responses: Mutex<VecDeque<Result<BrewCommandOutput, String>>>,
    calls: Mutex<Vec<Vec<String>>>,
}

impl FakeCaskRunner {
    pub(super) fn unavailable() -> Self {
        Self::with_responses(vec![Ok(BrewCommandOutput {
            exit_code: None,
            stdout: Vec::new(),
            stderr: Vec::new(),
            timed_out: false,
            cancelled: false,
            not_found: true,
        })])
    }

    pub(super) fn with_responses(items: Vec<Result<BrewCommandOutput, String>>) -> Self {
        Self {
            program: PathBuf::from("/opt/homebrew/bin/brew"),
            responses: Mutex::new(items.into()),
            calls: Mutex::new(Vec::new()),
        }
    }

    pub(super) fn recorded_calls(&self) -> Vec<Vec<String>> {
        self.calls.lock().unwrap().clone()
    }
}

impl CaskRunner for FakeCaskRunner {
    fn program(&self) -> &Path {
        &self.program
    }

    fn run(
        &self,
        args: &[String],
        _timeout: Duration,
        _cancel: Option<&AtomicBool>,
    ) -> Result<BrewCommandOutput, String> {
        validate_brew_args(args)?;
        self.calls.lock().unwrap().push(args.to_vec());
        self.responses
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| {
                Ok(BrewCommandOutput {
                    exit_code: Some(0),
                    stdout: Vec::new(),
                    stderr: Vec::new(),
                    timed_out: false,
                    cancelled: false,
                    not_found: false,
                })
            })
    }
}

pub(super) struct StaticInventoryProvider(pub(super) AppInventory);

impl AppInventoryProvider for StaticInventoryProvider {
    fn scan(&self) -> AppInventory {
        self.0.clone()
    }
}

pub(super) fn scan_test_root(apps_dir: &Path, protected: bool) -> AppInventory {
    scan_roots(
        &[AppScanRoot {
            path: apps_dir.to_path_buf(),
            protected,
            read_only: protected,
        }],
        &["en".to_string(), "Base".to_string()],
        true,
    )
}

pub(super) fn find_app<'a>(inv: &'a AppInventory, bundle_id: &str) -> &'a InstalledApp {
    inv.apps
        .iter()
        .find(|a| a.bundle_id.as_deref() == Some(bundle_id))
        .unwrap_or_else(|| panic!("app `{bundle_id}` not found in inventory"))
}

mod cask;
mod data;
mod guards;
mod inventory_matching;
mod sinks_cli;
