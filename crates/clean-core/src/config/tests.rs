use super::*;
use crate::safety::path::test_helpers::TestDir;

fn home() -> PathBuf {
    PathBuf::from("/Users/alice")
}

#[test]
fn config_path_prefers_xdg_and_never_uses_mole() {
    let xdg = config_path_from(Some(Path::new("/custom/xdg")), Some(&home())).unwrap();
    assert_eq!(xdg, PathBuf::from("/custom/xdg/coffee/config.toml"));
    assert!(!xdg.to_string_lossy().contains("mole"));

    let fallback = config_path_from(None, Some(&home())).unwrap();
    assert_eq!(
        fallback,
        PathBuf::from("/Users/alice/.config/coffee/config.toml")
    );

    let err = config_path_from(None, None).expect_err("missing env must fail");
    assert!(err.to_string().starts_with("coffee:"));
}

#[test]
fn valid_config_parses_and_validates() {
    let text = r#"
version = 1

[projects]
roots = ["~/dev", "~/Projects", "~/.t3/worktrees"]

[clean]
whitelist = ["~/Library/Caches/JetBrains*", "~/Documents/**"]

[purge]
min_age = "7d"
max_depth = 6

[ui]
color = "auto"
progress = "auto"
"#;
    let (cfg, wl) = Config::parse_and_validate(text, &home()).expect("valid config");
    assert_eq!(cfg.version, 1);
    assert_eq!(cfg.projects.roots.len(), 3);
    assert_eq!(wl.rules().len(), 2);
    assert_eq!(cfg.ui.color, DisplayMode::Auto);
    assert_eq!(cfg.purge.max_depth, 6);
}

#[test]
fn unknown_keys_wrong_types_and_bad_version_fail_closed() {
    let cases = [
        // Missing version
        r#"[clean]
whitelist = []"#,
        // Unsupported version
        "version = 2\n",
        // Unknown top-level key
        "version = 1\nextra = true\n",
        // Unknown nested key (typo in whitelist must not silently disable protection)
        "version = 1\n[clean]\nwhitleist = [\"~/Documents/**\"]\n",
        // Wrong type
        "version = 1\n[purge]\nmax_depth = \"6\"\n",
        // Age below 1h minimum
        "version = 1\n[purge]\nmin_age = \"0h\"\n",
        // Depth out of range
        "version = 1\n[purge]\nmax_depth = 20\n",
        // Bad whitelist pattern
        "version = 1\n[clean]\nwhitelist = [\"~/../escape\"]\n",
    ];

    for text in cases {
        let err = Config::parse_and_validate(text, &home())
            .expect_err(&format!("expected failure for:\n{text}"));
        assert!(
            err.to_string().starts_with("coffee:"),
            "error missing coffee: prefix: {err}"
        );
    }
}

#[test]
fn fingerprint_changes_on_any_mutation_and_detects_drift() {
    let dir = TestDir::new("config-snapshot");
    let path = dir.path().join("config.toml");

    let mut cfg = Config::default();
    let fp1 = cfg.write_atomic(&path, &home()).expect("write atomic");

    let snap = load_from_path(&path, &home()).expect("load snapshot");
    assert_eq!(snap.fingerprint, fp1);
    snap.verify_unchanged(&home()).expect("unchanged");

    cfg.add_whitelist_pattern("~/Library/Caches/JetBrains*", &home())
        .expect("add whitelist");
    let fp2 = cfg.write_atomic(&path, &home()).expect("rewrite atomic");
    assert_ne!(fp1, fp2);

    let err = snap
        .verify_unchanged(&home())
        .expect_err("fingerprint drift must refuse execution");
    assert!(err.to_string().starts_with("coffee:"));
}

#[test]
fn load_optional_returns_defaults_for_missing_but_fails_on_invalid() {
    let dir = TestDir::new("config-optional");
    let missing = dir.path().join("nonexistent.toml");
    let snap = load_optional(&missing, &home()).expect("missing yields defaults");
    assert!(!snap.loaded_from_disk);
    assert_eq!(snap.config, Config::default());

    let link = dir.path().join("config.toml");
    std::os::unix::fs::symlink(&missing, &link).unwrap();
    assert!(load_optional(&link, &home()).is_err());
    std::fs::write(&missing, "version = 1").unwrap();
    assert!(load_optional(&link, &home()).unwrap().loaded_from_disk);

    let bad = dir.path().join("bad.toml");
    std::fs::write(&bad, "version = 99\n").unwrap();
    assert!(load_optional(&bad, &home()).is_err());
}

#[test]
fn project_root_add_validates_canonicalizes_and_flags_cloud() {
    let dir = TestDir::new("config-roots");
    // The macOS Nix build sandbox places TMPDIR under `/nix`, which
    // `validate_project_scan_root` intentionally rejects.
    if dir.path().starts_with("/nix") {
        return;
    }
    let fake_home = dir.path().join("home");
    let dev = fake_home.join("dev");
    let cloud = fake_home.join("Dropbox/project");
    std::fs::create_dir_all(&dev).unwrap();
    std::fs::create_dir_all(&cloud).unwrap();

    let mut cfg = Config::default();
    assert!(cfg.add_project_root(&fake_home, &fake_home).is_err());
    assert!(cfg.add_project_root(Path::new("/"), &fake_home).is_err());

    let added_dev = cfg.add_project_root(&dev, &fake_home).expect("add dev");
    assert!(!added_dev.is_cloud);
    let added_cloud = cfg.add_project_root(&cloud, &fake_home).expect("add cloud");
    assert!(added_cloud.is_cloud);

    assert!(cfg.remove_project_root(&dev, &fake_home));
    assert!(!cfg.remove_project_root(&dev, &fake_home));
}

#[test]
fn duration_parser_checks_units_and_bounds() {
    assert_eq!(parse_duration("1h").unwrap(), Duration::from_secs(3600));
    assert_eq!(
        parse_duration("7d").unwrap(),
        Duration::from_secs(7 * 86_400)
    );
    assert_eq!(parse_duration("30m").unwrap(), Duration::from_secs(1800));
    assert!(parse_duration("").is_err());
    assert!(parse_duration("7").is_err());
    assert!(parse_duration("7y").is_err());
}
