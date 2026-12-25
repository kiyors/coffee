//! Comprehensive M1 tests for native `coffee clean` core:
//! CLI grammar, legacy migrations, cache registry, tmp/clutter/caches scopes,
//! safety guards, process holders, confirmation, config drift, JSON/human agreement,
//! and static assertions forbidding legacy external commands.

use clap::Parser;
use clean::args::{CleanArgs, CleanScope, LegacyClutterArgs, LegacyTmpArgs, WhitelistCommand};
use clean::config::{self, Config, ConfigSnapshot, ResolvedProjectRoot};
use clean::engine::{
    self, CleanExitCode, ConfirmDecision, ExecuteOptions, PlanBuildInput, ProgressSink,
};
use clean::plan::{ActionKind, ExclusionReason, Outcome, Scope, TargetKind};
use clean::registry::caches::{CacheMatchKind, CACHE_REGISTRY};
use clean::report::{self, RunStatusKind, CLEAN_JSON_SCHEMA_VERSION};
use clean::safety::deny::Denylist;
use clean::safety::path::current_uid;
use clean::safety::process::{
    ProcessProbeError, ProcessRecord, ProcessSnapshot, StaticProcessProbe,
};
use clean::scopes::tmp::{TmpRoot, TmpRootKind};
use std::collections::BTreeMap;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

struct TempSandbox {
    dir: clean_core::safety::path::test_helpers::TestDir,
}

impl TempSandbox {
    fn new(label: &str) -> Self {
        Self {
            dir: clean_core::safety::path::test_helpers::TestDir::new(label),
        }
    }

    fn path(&self) -> &Path {
        self.dir.path()
    }

    fn write(&self, rel: &str, data: &[u8]) -> PathBuf {
        let p = self.dir.path().join(rel);
        if let Some(parent) = p.parent() {
            std::fs::create_dir_all(parent).expect("create parent dirs");
        }
        std::fs::write(&p, data).expect("write test file");
        p
    }

    fn mkdir(&self, rel: &str) -> PathBuf {
        let p = self.dir.path().join(rel);
        std::fs::create_dir_all(&p).expect("create test dir");
        p
    }
}

#[derive(Parser)]
struct HarnessCli {
    #[command(subcommand)]
    cmd: HarnessCmd,
}

#[derive(clap::Subcommand)]
enum HarnessCmd {
    Clean(CleanArgs),
}

fn parse_clean(args: &[&str]) -> CleanArgs {
    let mut full = vec!["coffee", "clean"];
    full.extend_from_slice(args);
    match HarnessCli::try_parse_from(&full)
        .unwrap_or_else(|e| panic!("failed to parse {full:?}: {e}"))
        .cmd
    {
        HarnessCmd::Clean(c) => c,
    }
}

fn default_config_snap(home: &Path) -> ConfigSnapshot {
    let cfg = Config::default();
    let wl = cfg.validate(home).expect("validate default config");
    ConfigSnapshot {
        fingerprint: cfg.fingerprint(),
        config: cfg,
        whitelist: wl,
        source_path: None,
        loaded_from_disk: false,
    }
}

fn backdate(path: &Path, age: Duration) {
    let when = SystemTime::now() - age;
    std::fs::File::open(path)
        .expect("open for backdating")
        .set_modified(when)
        .expect("set mtime");
}
mod caches;
mod cli;
mod files;
mod guards;
mod plans;
