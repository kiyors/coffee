use super::*;
use crate::nix::runner::CommandOutput;
use crate::safety::path::test_helpers::TestDir;
use std::ffi::CString;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::symlink;
use std::sync::Mutex;

struct RecordingRunner {
    calls: Mutex<Vec<CommandSpec>>,
    exit_code: i32,
    stdout: Vec<u8>,
}

impl RecordingRunner {
    fn ok(stdout: &[u8]) -> Self {
        Self {
            calls: Mutex::new(Vec::new()),
            exit_code: 0,
            stdout: stdout.to_vec(),
        }
    }
}

impl OwnerCommandRunner for RecordingRunner {
    fn run(
        &self,
        spec: &CommandSpec,
        _cancel: Option<&AtomicBool>,
    ) -> Result<CommandOutput, String> {
        self.calls.lock().unwrap().push(spec.clone());
        Ok(CommandOutput {
            exit_code: Some(self.exit_code),
            signal: None,
            stdout: self.stdout.clone(),
            stderr: Vec::new(),
            stdout_truncated: false,
            stderr_truncated: false,
            timed_out: false,
            cancelled: false,
            elapsed: Duration::from_millis(1),
        })
    }
}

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
    unsafe {
        libc::utimensat(
            libc::AT_FDCWD,
            c_path.as_ptr(),
            times.as_ptr(),
            libc::AT_SYMLINK_NOFOLLOW,
        );
    }
}

#[test]
fn request_validation_rejects_unknown_fields_and_bad_versions() {
    // Unknown field (arbitrary paths)
    let bad_paths = br#"{
        "schema_version": 1,
        "mode": "plan",
        "policy": {
            "keep": 5, "keep_since_secs": 1209600, "gc": true, "gcroots": true,
            "direnv": false, "keep_one": false, "cross_filesystems": false,
            "optimise": false, "max_gc_bytes": null
        },
        "selectors": { "system": true, "all_users": false },
        "paths": ["/etc/passwd"]
    }"#;
    assert!(parse_helper_request(bad_paths).is_err());

    // Unknown field (profile path)
    let bad_profile = br#"{
        "schema_version": 1,
        "mode": "plan",
        "policy": {
            "keep": 5, "keep_since_secs": 1209600, "gc": true, "gcroots": true,
            "direnv": false, "keep_one": false, "cross_filesystems": false,
            "optimise": false, "max_gc_bytes": null
        },
        "selectors": { "system": true, "all_users": false },
        "profile": "/tmp/custom"
    }"#;
    assert!(parse_helper_request(bad_profile).is_err());

    // Unknown field (config/env/delete_current)
    let bad_config = br#"{
        "schema_version": 1,
        "mode": "plan",
        "policy": {
            "keep": 5, "keep_since_secs": 1209600, "gc": true, "gcroots": true,
            "direnv": false, "keep_one": false, "cross_filesystems": false,
            "optimise": false, "max_gc_bytes": null,
            "delete_current": true
        },
        "selectors": { "system": true, "all_users": false }
    }"#;
    assert!(parse_helper_request(bad_config).is_err());

    // Wrong schema version
    let mut req = HelperRequest::plan(
        NixPolicy::default(),
        HelperSelectors {
            system: true,
            all_users: false,
        },
    );
    req.schema_version = 99;
    assert!(req.validate().is_err());

    // No selectors enabled
    let req_none = HelperRequest::plan(
        NixPolicy::default(),
        HelperSelectors {
            system: false,
            all_users: false,
        },
    );
    assert!(req_none.validate().is_err());
}

#[test]
fn helper_refuses_non_root_euid() {
    let dir = TestDir::new("helper-nonroot");
    let runner = RecordingRunner::ok(b"");
    let env = HelperEnv {
        system_profiles: dir.path().join("profiles"),
        per_user_profiles_base: dir.path().join("per-user"),
        system_gcroots: dir.path().join("gcroots"),
        store_root: dir.path().join("store"),
        nix_program: PathBuf::from("nix"),
        nix_store_program: PathBuf::from("nix-store"),
        owner_timeout: Duration::from_secs(5),
        euid: 501,
        now: SystemTime::now(),
        runner: &runner,
        cancel: None,
    };
    let req = HelperRequest::plan(
        NixPolicy::default(),
        HelperSelectors {
            system: true,
            all_users: false,
        },
    );
    let resp = handle_helper_request(&req, &env);
    assert_eq!(resp.status, HelperStatus::Refused);
    assert_eq!(resp.status.exit_code(), 4);
    assert!(runner.calls.lock().unwrap().is_empty());
}

#[test]
fn helper_plan_and_execute_stale_check_and_mutation() {
    let dir = TestDir::new("helper-exec");
    let sys_profiles = dir.path().join("profiles");
    let per_user = dir.path().join("per-user");
    let alice_profiles = per_user.join("alice");
    let sys_gcroots = dir.path().join("gcroots");
    let store = dir.path().join("store");
    std::fs::create_dir_all(&sys_profiles).unwrap();
    std::fs::create_dir_all(&alice_profiles).unwrap();
    std::fs::create_dir_all(&sys_gcroots).unwrap();
    std::fs::create_dir_all(&store).unwrap();

    let now = SystemTime::UNIX_EPOCH + Duration::from_secs(100 * 86_400);
    let old = now - Duration::from_secs(30 * 86_400);

    // Create dead GC root (owned by current test user, which we test carefully via per-user profile).
    let dummy = dir.path().join("dummy");
    std::fs::write(&dummy, b"x").unwrap();
    let g1 = alice_profiles.join("profile-1-link");
    let g2 = alice_profiles.join("profile-2-link");
    symlink(&dummy, &g1).unwrap();
    symlink(&dummy, &g2).unwrap();
    set_symlink_mtime(&g1, old);
    set_symlink_mtime(&g2, old);
    symlink("profile-2-link", alice_profiles.join("profile")).unwrap();

    let runner = RecordingRunner::ok(b"3 store paths deleted, 1024 B freed\n");
    let env = HelperEnv {
        system_profiles: sys_profiles,
        per_user_profiles_base: per_user,
        system_gcroots: sys_gcroots,
        store_root: store.clone(),
        nix_program: PathBuf::from("nix"),
        nix_store_program: PathBuf::from("nix-store"),
        owner_timeout: Duration::from_secs(5),
        euid: 0, // simulated root check inside handler core
        now,
        runner: &runner,
        cancel: None,
    };

    let policy = NixPolicy {
        keep: 1,
        keep_since_secs: 0,
        gc: true,
        gcroots: false,
        optimise: true,
        ..NixPolicy::default()
    };
    let selectors = HelperSelectors {
        system: false,
        all_users: true,
    };

    // 1. Read-only plan mode discovers `profile-1-link` and does not mutate.
    let plan_req = HelperRequest::plan(policy.clone(), selectors);
    let plan_resp = handle_helper_request(&plan_req, &env);
    let plan_resp = parse_helper_response(&serde_json::to_vec(&plan_resp).unwrap()).unwrap();
    assert_eq!(plan_resp.status, HelperStatus::Ok);
    assert_eq!(plan_resp.candidates.len(), 1);
    assert_eq!(plan_resp.proposed_actions.len(), 1);
    assert_eq!(
        plan_resp.candidates[0].relative,
        Path::new("profile-1-link")
    );
    assert!(g1.symlink_metadata().is_ok());
    assert!(runner.calls.lock().unwrap().is_empty());

    // 2. Execute with mismatched identity -> stale_plan, ZERO mutation.
    let mut bad_ids = plan_resp.candidates.clone();
    bad_ids[0].identity.ino = bad_ids[0].identity.ino.wrapping_add(1);
    let stale_req = HelperRequest::execute(policy.clone(), selectors, bad_ids);
    let stale_resp = handle_helper_request(&stale_req, &env);
    assert_eq!(stale_resp.status, HelperStatus::StalePlan);
    assert_eq!(stale_resp.status.exit_code(), 1);
    assert!(g1.symlink_metadata().is_ok());
    assert!(runner.calls.lock().unwrap().is_empty());

    // 3. Execute with matching sealed identities -> unlinks symlink, runs GC then optimise once.
    let exec_req = HelperRequest::execute(policy, selectors, plan_resp.candidates);
    let exec_req = parse_helper_request(&serde_json::to_vec(&exec_req).unwrap()).unwrap();
    let exec_resp = handle_helper_request(&exec_req, &env);
    let exec_resp = parse_helper_response(&serde_json::to_vec(&exec_resp).unwrap()).unwrap();
    assert_eq!(exec_resp.status, HelperStatus::Ok);
    assert!(g1.symlink_metadata().is_err());
    assert!(g2.symlink_metadata().is_ok());
    assert!(dummy.exists(), "target file must never be deleted");

    let calls = runner.calls.lock().unwrap();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0].program, Path::new("nix"));
    assert_eq!(calls[0].args, vec!["store", "gc"]);
    assert_eq!(calls[1].program, Path::new("nix-store"));
    assert_eq!(calls[1].args, vec!["--optimise"]);
}

#[test]
fn helper_keep_identities_are_revalidated_but_never_mutated() {
    let dir = TestDir::new("helper-keep");
    let sys_profiles = dir.path().join("profiles");
    let per_user = dir.path().join("per-user");
    let alice_profiles = per_user.join("alice");
    let sys_gcroots = dir.path().join("gcroots");
    let store = dir.path().join("store");
    std::fs::create_dir_all(&sys_profiles).unwrap();
    std::fs::create_dir_all(&alice_profiles).unwrap();
    std::fs::create_dir_all(&sys_gcroots).unwrap();
    std::fs::create_dir_all(&store).unwrap();

    let now = SystemTime::UNIX_EPOCH + Duration::from_secs(100 * 86_400);
    let old = now - Duration::from_secs(30 * 86_400);
    let dummy = dir.path().join("dummy");
    std::fs::write(&dummy, b"x").unwrap();
    for n in 1..=4 {
        let g = alice_profiles.join(format!("profile-{n}-link"));
        symlink(&dummy, &g).unwrap();
        set_symlink_mtime(&g, old);
    }
    symlink("profile-4-link", alice_profiles.join("profile")).unwrap();

    let runner = RecordingRunner::ok(b"");
    let env = HelperEnv {
        system_profiles: sys_profiles,
        per_user_profiles_base: per_user,
        system_gcroots: sys_gcroots,
        store_root: store,
        nix_program: PathBuf::from("nix"),
        nix_store_program: PathBuf::from("nix-store"),
        owner_timeout: Duration::from_secs(5),
        euid: 0,
        now,
        runner: &runner,
        cancel: None,
    };
    let policy = NixPolicy {
        keep: 1,
        keep_since_secs: 0,
        gc: false,
        gcroots: false,
        optimise: false,
        ..NixPolicy::default()
    };
    let selectors = HelperSelectors {
        system: false,
        all_users: true,
    };
    let plan_resp = handle_helper_request(&HelperRequest::plan(policy.clone(), selectors), &env);
    assert_eq!(plan_resp.status, HelperStatus::Ok);
    assert_eq!(plan_resp.candidates.len(), 3);

    // Protect the first candidate (gen 1) and delete the other two.
    let keep = vec![plan_resp.candidates[0].clone()];
    let expected = plan_resp.candidates[1..].to_vec();
    let req =
        HelperRequest::execute(policy.clone(), selectors, expected).with_keep_identities(keep);
    let resp = handle_helper_request(&req, &env);
    assert_eq!(resp.status, HelperStatus::Ok, "{:?}", resp.error);
    assert_eq!(resp.outcomes.len(), 2);
    assert!(alice_profiles
        .join("profile-1-link")
        .symlink_metadata()
        .is_ok());
    assert!(alice_profiles
        .join("profile-2-link")
        .symlink_metadata()
        .is_err());
    assert!(alice_profiles
        .join("profile-3-link")
        .symlink_metadata()
        .is_err());
    assert!(alice_profiles
        .join("profile-4-link")
        .symlink_metadata()
        .is_ok());

    // Plan mode must reject keep_identities; execute rejects overlap.
    let bad_plan = HelperRequest::plan(policy.clone(), selectors)
        .with_keep_identities(vec![plan_resp.candidates[0].clone()]);
    assert!(bad_plan.validate().is_err());
    let overlap = HelperRequest::execute(policy, selectors, vec![plan_resp.candidates[0].clone()])
        .with_keep_identities(vec![plan_resp.candidates[0].clone()]);
    assert!(overlap.validate().is_err());
}

#[test]
fn executable_verification_and_sudo_client_spec() {
    let exe = Path::new("/nix/store/abc-coffee/bin/coffee");

    // Valid root-owned non-writable regular file
    assert!(verify_executable_meta(
        exe,
        &ExecutableMeta {
            uid: 0,
            mode: 0o100555,
            is_regular_file: true,
        }
    )
    .is_ok());

    // User-owned dev build refused with actionable message
    let err_uid = verify_executable_meta(
        Path::new("/Users/alice/target/debug/coffee"),
        &ExecutableMeta {
            uid: 501,
            mode: 0o100755,
            is_regular_file: true,
        },
    )
    .unwrap_err();
    assert!(err_uid.starts_with("coffee:"));
    assert!(err_uid.contains("user-owned"));

    // Group-writable or world-writable refused
    assert!(verify_executable_meta(
        exe,
        &ExecutableMeta {
            uid: 0,
            mode: 0o100775,
            is_regular_file: true,
        }
    )
    .is_err());
    assert!(verify_executable_meta(
        exe,
        &ExecutableMeta {
            uid: 0,
            mode: 0o100757,
            is_regular_file: true,
        }
    )
    .is_err());

    // Symlink / non-regular refused
    assert!(verify_executable_meta(
        exe,
        &ExecutableMeta {
            uid: 0,
            mode: 0o120777,
            is_regular_file: false,
        }
    )
    .is_err());

    // Relative path refused
    assert!(verify_executable_meta(
        Path::new("./coffee"),
        &ExecutableMeta {
            uid: 0,
            mode: 0o100555,
            is_regular_file: true,
        }
    )
    .is_err());

    // Only the foreground validation step can prompt for credentials.
    let nontty = build_sudo_helper_spec(exe, Duration::from_secs(10)).unwrap();
    assert_eq!(nontty.program, resolve_sudo_program());
    assert_eq!(
        nontty.args,
        vec![
            "-n",
            "--",
            "/nix/store/abc-coffee/bin/coffee",
            "__nix-helper"
        ]
    );

    // Non-TTY password failure wording
    let msg = classify_sudo_failure(Some(1), "sudo: a password is required", false);
    assert!(msg.contains("no TTY"));
    assert!(msg.contains("--yes never bypasses sudo"));
}
