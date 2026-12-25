use super::*;
use crate::safety::path::test_helpers::TestDir;
use std::os::unix::fs::symlink;
use std::sync::Mutex;

fn set_symlink_mtime(path: &Path, mtime: SystemTime) {
    let dur = mtime
        .duration_since(SystemTime::UNIX_EPOCH)
        .expect("after epoch");
    let c_path = CString::new(path.as_os_str().as_bytes()).expect("cstr");
    let times = [
        libc::timespec {
            tv_sec: dur.as_secs() as libc::time_t,
            tv_nsec: dur.subsec_nanos() as _,
        },
        libc::timespec {
            tv_sec: dur.as_secs() as libc::time_t,
            tv_nsec: dur.subsec_nanos() as _,
        },
    ];
    // SAFETY: valid NUL-terminated path and two initialized timespecs.
    let rc = unsafe {
        libc::utimensat(
            libc::AT_FDCWD,
            c_path.as_ptr(),
            times.as_ptr(),
            libc::AT_SYMLINK_NOFOLLOW,
        )
    };
    assert_eq!(rc, 0, "utimensat failed for {}", path.display());
}

struct FakeRunner {
    calls: Mutex<Vec<CommandSpec>>,
    response: CommandOutput,
}

impl FakeRunner {
    fn ok(stdout: &[u8]) -> Self {
        Self {
            calls: Mutex::new(Vec::new()),
            response: CommandOutput {
                exit_code: Some(0),
                signal: None,
                stdout: stdout.to_vec(),
                stderr: Vec::new(),
                stdout_truncated: false,
                stderr_truncated: false,
                timed_out: false,
                cancelled: false,
                elapsed: Duration::from_millis(5),
            },
        }
    }

    fn fail(code: i32, stderr: &[u8]) -> Self {
        Self {
            calls: Mutex::new(Vec::new()),
            response: CommandOutput {
                exit_code: Some(code),
                signal: None,
                stdout: Vec::new(),
                stderr: stderr.to_vec(),
                stdout_truncated: false,
                stderr_truncated: false,
                timed_out: false,
                cancelled: false,
                elapsed: Duration::from_millis(5),
            },
        }
    }
}

impl OwnerCommandRunner for FakeRunner {
    fn run(
        &self,
        spec: &CommandSpec,
        _cancel: Option<&AtomicBool>,
    ) -> Result<CommandOutput, String> {
        self.calls.lock().unwrap().push(spec.clone());
        Ok(self.response.clone())
    }
}

fn test_roots(profiles: &Path, gcroots: Vec<PathBuf>, store: &Path) -> NixRoots {
    NixRoots {
        user_xdg_profiles: Some(profiles.to_path_buf()),
        user_per_user_profiles: None,
        user_gcroots: gcroots,
        store_root: store.to_path_buf(),
    }
}

fn make_profile(dir: &Path, name: &str, gens: &[(u64, SystemTime)], selected: u64) {
    let store_dummy = dir.join("dummy-target");
    if !store_dummy.exists() {
        std::fs::write(&store_dummy, b"ok").expect("write dummy");
    }
    for (gen, mtime) in gens {
        let link = dir.join(format!("{name}-{gen}-link"));
        let store = Path::new("/nix/store");
        symlink(if store.is_dir() { store } else { &store_dummy }, &link).expect("symlink gen");
        set_symlink_mtime(&link, *mtime);
    }
    symlink(format!("{name}-{selected}-link"), dir.join(name)).expect("symlink profile");
}
mod gc;
mod guards;
mod profiles;
mod roots;
