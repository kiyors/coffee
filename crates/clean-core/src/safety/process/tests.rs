use super::*;
use crate::safety::path::test_helpers::TestDir;
use std::process::{Command, Stdio};

#[test]
fn literal_matching_checks_exe_cwd_fd_mapping_and_resolved_args() {
    let dir = TestDir::new("proc-holders");
    let target = dir.path().join("cache-target");
    let sibling = dir.path().join("cache-src");
    std::fs::create_dir_all(&target).unwrap();
    std::fs::create_dir_all(&sibling).unwrap();

    let snap = ProcessSnapshot::from_records(vec![
        // rustc reading sibling `cache-src` must NOT block `cache-target`.
        ProcessRecord {
            pid: 100,
            exe: Some(PathBuf::from("/usr/bin/rustc")),
            cwd: Some(dir.path().to_path_buf()),
            open_fds: vec![sibling.join("lib.rs")],
            mappings: vec![],
            args: vec!["rustc".into(), "cache-src/lib.rs".into()],
        },
        // Process with cwd inside target blocks it.
        ProcessRecord {
            pid: 101,
            exe: Some(PathBuf::from("/bin/sh")),
            cwd: Some(target.join("sub")),
            open_fds: vec![],
            mappings: vec![],
            args: vec!["sh".into()],
        },
        // Process with relative arg resolving inside target blocks it.
        ProcessRecord {
            pid: 102,
            exe: Some(PathBuf::from("/bin/cat")),
            cwd: Some(dir.path().to_path_buf()),
            open_fds: vec![],
            mappings: vec![],
            args: vec!["cat".into(), "cache-target/item.bin".into()],
        },
        // Process with --out=path arg resolving inside target blocks it.
        ProcessRecord {
            pid: 103,
            exe: Some(PathBuf::from("/usr/bin/tool")),
            cwd: Some(dir.path().to_path_buf()),
            open_fds: vec![],
            mappings: vec![],
            args: vec![
                "tool".into(),
                format!("--out={}", target.join("out.dat").display()),
            ],
        },
        // Substring mention in unrelated flag must NOT match.
        ProcessRecord {
            pid: 104,
            exe: Some(PathBuf::from("/usr/bin/echo")),
            cwd: Some(PathBuf::from("/")),
            open_fds: vec![],
            mappings: vec![],
            args: vec!["echo".into(), "cache-target".into()],
        },
    ]);

    let holders = snap.holders_for_path(&target);
    let pids: BTreeSet<u32> = holders.iter().map(|h| h.pid).collect();
    assert_eq!(pids, BTreeSet::from([101, 102, 103]));
}

#[test]
fn owner_exe_name_blocks_running_browser_only() {
    let target = Path::new("/Users/alice/Library/Caches/Google/Chrome/Default/Cache");
    let snap = ProcessSnapshot::from_records(vec![ProcessRecord {
        pid: 200,
        exe: Some(PathBuf::from(
            "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
        )),
        cwd: Some(PathBuf::from("/")),
        open_fds: vec![],
        mappings: vec![],
        args: vec!["Google Chrome".into()],
    }]);

    assert!(snap.holders_for_path(target).is_empty());
    let holders = snap.holders_for_target(target, &["Google Chrome"]);
    assert_eq!(holders.len(), 1);
    assert_eq!(holders[0].kind, HolderKind::OwnerProcess);
    assert_eq!(holders[0].pid, 200);
}

#[test]
fn live_probe_detects_child_cwd_and_open_fd() {
    let dir = TestDir::new("proc-live");
    let held_cwd = dir.path().join("held-cwd");
    let held_file = dir.path().join("held.dat");
    std::fs::create_dir_all(&held_cwd).unwrap();
    std::fs::write(&held_file, b"hello").unwrap();

    let file = std::fs::File::open(&held_file).unwrap();
    let mut child = Command::new("/bin/sleep")
        .arg("5")
        .current_dir(&held_cwd)
        .stdin(Stdio::from(file))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn sleep");
    let child_pid = child.id();

    let snap = probe_live(DEFAULT_PROBE_TIMEOUT).expect("live process probe succeeds");
    let cwd_holders = snap.holders_for_path(&held_cwd);
    let fd_holders = snap.holders_for_path(&held_file);

    let _ = child.kill();
    let _ = child.wait();

    assert!(
        cwd_holders
            .iter()
            .any(|h| h.pid == child_pid && h.kind == HolderKind::Cwd),
        "expected pid {child_pid} holding cwd {}, got {cwd_holders:?}",
        held_cwd.display()
    );
    assert!(
        fd_holders
            .iter()
            .any(|h| h.pid == child_pid && h.kind == HolderKind::OpenFd),
        "expected pid {child_pid} holding fd {}, got {fd_holders:?}",
        held_file.display()
    );
}

#[cfg(target_os = "macos")]
#[test]
fn apple_system_agent_path_check_is_strict() {
    assert!(macos::is_apple_system_agent(Some(Path::new(
        "/usr/libexec/nsurlsessiond"
    ))));
    assert!(macos::is_apple_system_agent(Some(Path::new(
        "/System/Library/Frameworks/QuickLookThumbnailing.framework/Support/com.apple.quicklook.ThumbnailsAgent"
    ))));
    for rejected in [
        "/Applications/Safari.app/Contents/MacOS/Safari",
        "/Users/alice/bin/lsd",
        "/opt/homebrew/bin/node",
        "/usr/libexec/../local/bin/tool",
        "/usr/libexec2/tool",
        "/System/Library/../Users/alice/app",
        "usr/libexec/lsd",
    ] {
        assert!(
            !macos::is_apple_system_agent(Some(Path::new(rejected))),
            "must reject {rejected}"
        );
    }
    assert!(!macos::is_apple_system_agent(None));
}

#[cfg(target_os = "macos")]
#[test]
fn kern_procargs2_parser_extracts_argv() {
    let mut buf = Vec::new();
    buf.extend_from_slice(&2i32.to_ne_bytes());
    buf.extend_from_slice(b"/bin/cat\0\0\0");
    buf.extend_from_slice(b"cat\0foo/bar\0ENV=1\0");
    let args = macos::parse_kern_procargs2(&buf);
    assert_eq!(args, vec!["cat", "foo/bar"]);
}

#[test]
fn holders_for_paths_deduplicates_and_matches_prefixes_strictly() {
    let dir = TestDir::new("proc-multi");
    let target = dir.path().join("tmp-a");
    let sibling = dir.path().join("tmp-a-sibling");
    let link = dir.path().join("tmp-a-link");
    std::fs::create_dir_all(&target).unwrap();
    std::fs::create_dir_all(&sibling).unwrap();
    std::os::unix::fs::symlink(&target, &link).unwrap();

    let snap = ProcessSnapshot::from_records(vec![
        ProcessRecord {
            pid: 301,
            exe: None,
            cwd: Some(target.join("nested")),
            open_fds: vec![target.join("f1"), link.join("f2")],
            mappings: vec![],
            args: vec!["tool".into(), format!("--dir={}", link.display())],
        },
        ProcessRecord {
            pid: 302,
            exe: None,
            cwd: Some(sibling),
            open_fds: vec![],
            mappings: vec![],
            args: vec![],
        },
    ]);

    let holders = snap.holders_for_paths(&[target.as_path(), link.as_path()]);
    assert_eq!(holders.len(), 3);
    assert_eq!(holders[0].pid, 301);
    assert_eq!(holders[0].kind, HolderKind::Cwd);
    assert_eq!(holders[1].pid, 301);
    assert_eq!(holders[1].kind, HolderKind::OpenFd);
    assert_eq!(holders[1].detail, target.join("f1").display().to_string());
    assert_eq!(holders[2].pid, 301);
    assert_eq!(holders[2].kind, HolderKind::Argument);
    // Sibling prefix must never match `tmp-a`.
    assert!(snap.holders_for_path(&dir.path().join("tmp")).is_empty());
}
