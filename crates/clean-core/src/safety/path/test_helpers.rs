use super::*;
use std::sync::atomic::{AtomicU64, Ordering};

static COUNTER: AtomicU64 = AtomicU64::new(0);

/// RAII temporary directory whose drop cleans up via fd-relative `unlinkat`
/// rather than `std::fs::remove_dir_all`.
pub struct TestDir {
    path: PathBuf,
}

impl TestDir {
    pub fn new(label: &str) -> Self {
        let base = std::env::temp_dir()
            .canonicalize()
            .expect("canonicalize temp_dir");
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = base.join(format!(
            "coffee-clean-test-{}-{}-{label}-{id}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir(&path).expect("create test dir");
        Self { path }
    }

    pub fn path(&self) -> &Path {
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
