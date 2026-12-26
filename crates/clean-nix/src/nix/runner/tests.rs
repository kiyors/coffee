use super::*;
use crate::safety::path::test_helpers::TestDir;
use std::os::unix::fs::PermissionsExt;

fn write_script(dir: &std::path::Path, name: &str, body: &str) -> PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).expect("write script");
    let mut perms = std::fs::metadata(&path).expect("meta").permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&path, perms).expect("chmod");
    path
}

#[test]
fn runner_passes_fixed_argv_without_shell_and_reduces_env() {
    let dir = TestDir::new("runner-env");
    let script = write_script(
        dir.path(),
        "fake-nix",
        "printf 'ARGV:%s\\n' \"$@\"\nprintf 'ENV_SECRET:%s\\n' \"${COFFEE_TEST_SECRET:-unset}\"\nprintf 'LC_ALL:%s\\n' \"$LC_ALL\"\nprintf 'LANG:%s\\n' \"$LANG\"",
    );

    let spec = CommandSpec {
        program: script,
        // Glob/shell metacharacters must arrive verbatim without expansion.
        args: vec!["store".into(), "gc".into(), "$HOME; echo pwned *".into()],
        env: reduced_nix_env(Some("/usr/bin:/bin")),
        timeout: Duration::from_secs(5),
        max_output_bytes: DEFAULT_MAX_OUTPUT_BYTES,
    };

    let out = SystemCommandRunner.run(&spec, None).expect("run");
    assert!(out.succeeded(), "stderr: {}", out.stderr_lossy());
    let stdout = out.stdout_lossy();
    assert!(stdout.contains("ARGV:store\n"));
    assert!(stdout.contains("ARGV:gc\n"));
    assert!(stdout.contains("ARGV:$HOME; echo pwned *\n"));
    assert!(stdout.contains("ENV_SECRET:unset\n"));
    assert!(stdout.contains("LC_ALL:C\n"));
    assert!(stdout.contains("LANG:C\n"));
}

#[test]
fn runner_enforces_timeout_and_kills_process_group() {
    let dir = TestDir::new("runner-timeout");
    let script = write_script(dir.path(), "slow-nix", "sleep 30");
    let spec = CommandSpec {
        program: script,
        args: Vec::new(),
        env: reduced_nix_env(std::env::var("PATH").ok().as_deref()),
        timeout: Duration::from_millis(120),
        max_output_bytes: DEFAULT_MAX_OUTPUT_BYTES,
    };

    let out = SystemCommandRunner.run(&spec, None).expect("run");
    assert!(
        out.timed_out,
        "expected timeout, got exit_code={:?} signal={:?} elapsed={:?} stderr={}",
        out.exit_code,
        out.signal,
        out.elapsed,
        out.stderr_lossy()
    );
    assert!(!out.cancelled);
    assert!(!out.succeeded());
    assert!(out.elapsed < Duration::from_secs(5));
}

#[test]
fn runner_honors_cancellation_flag() {
    let dir = TestDir::new("runner-cancel");
    let script = write_script(dir.path(), "cancel-nix", "sleep 30");
    let cancel = AtomicBool::new(true);
    let spec = CommandSpec {
        program: script,
        args: Vec::new(),
        env: reduced_nix_env(std::env::var("PATH").ok().as_deref()),
        timeout: Duration::from_secs(5),
        max_output_bytes: DEFAULT_MAX_OUTPUT_BYTES,
    };

    let out = SystemCommandRunner.run(&spec, Some(&cancel)).expect("run");
    assert!(out.cancelled);
    assert!(!out.succeeded());
}

#[test]
fn runner_caps_stdout_and_stderr_capture() {
    let dir = TestDir::new("runner-cap");
    let script = write_script(
        dir.path(),
        "loud-nix",
        "i=0; while [ $i -lt 50 ]; do printf '0123456789abcdef'; i=$((i+1)); done\ni=0; while [ $i -lt 50 ]; do printf 'ABCDEF0123456789' >&2; i=$((i+1)); done",
    );
    let spec = CommandSpec {
        program: script,
        args: Vec::new(),
        env: reduced_nix_env(Some("/usr/bin:/bin")),
        timeout: Duration::from_secs(5),
        max_output_bytes: 128,
    };

    let out = SystemCommandRunner.run(&spec, None).expect("run");
    assert!(out.succeeded());
    assert!(out.stdout_truncated);
    assert!(out.stderr_truncated);
    assert_eq!(out.stdout.len(), 128);
    assert_eq!(out.stderr.len(), 128);
}

#[test]
fn runner_rejects_forbidden_programs_and_flags() {
    let cases = [
        ("nh", vec!["clean".to_string()]),
        ("mo", vec!["clean".to_string()]),
        ("sudo", vec!["nix-store".to_string()]),
        ("nix-collect-garbage", vec!["-d".to_string()]),
        ("sh", vec!["-c".to_string(), "echo hi".to_string()]),
        ("nix", vec!["--delete-current".to_string()]),
    ];
    for (prog, args) in cases {
        let spec = CommandSpec::nix(PathBuf::from(prog), args, Duration::from_secs(5));
        assert!(
            SystemCommandRunner.run(&spec, None).is_err(),
            "expected `{prog}` to be refused"
        );
    }
}

#[test]
fn parse_nix_store_gc_summary_variants() {
    assert_eq!(parse_nix_store_gc_output(b"", b"").unwrap(), None);
    assert_eq!(
        parse_nix_store_gc_output(b"deleting '/nix/store/abc'\n", b"").unwrap(),
        None
    );
    assert_eq!(
        parse_nix_store_gc_output(b"", b"12 store paths deleted, 1.50 MiB freed\n").unwrap(),
        Some((1.5 * 1024.0 * 1024.0) as u64)
    );
    assert_eq!(
        parse_nix_store_gc_output(b"1 store path deleted, 2048 B freed\n", b"").unwrap(),
        Some(2048)
    );
    assert!(parse_nix_store_gc_output(b"5 store paths deleted, bogus freed\n", b"").is_err());
    assert!(parse_nix_store_gc_output(b"5 store paths deleted, 10 MiB\n", b"").is_err());
}
