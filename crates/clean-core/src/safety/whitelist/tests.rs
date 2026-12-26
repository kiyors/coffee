use super::*;
use crate::safety::path::test_helpers::TestDir;
use std::path::PathBuf;

fn home() -> PathBuf {
    PathBuf::from("/Users/alice")
}

#[test]
fn single_star_does_not_cross_slash() {
    let wl = Whitelist::compile(&["~/Library/Caches/JetBrains*".into()], &home()).unwrap();
    assert_eq!(
        wl.check(
            Path::new("/Users/alice/Library/Caches/JetBrains2025.1"),
            Some(true)
        )
        .map(|h| h.kind),
        Some(WhitelistHitKind::Exact)
    );
    // Descendant of the matched directory is protected.
    assert_eq!(
        wl.check(
            Path::new("/Users/alice/Library/Caches/JetBrains2025.1/sub/cache"),
            Some(true)
        )
        .map(|h| h.kind),
        Some(WhitelistHitKind::DescendantOfProtected)
    );
    // Ancestor of the matched pattern is protected.
    assert_eq!(
        wl.check(Path::new("/Users/alice/Library/Caches"), Some(true))
            .map(|h| h.kind),
        Some(WhitelistHitKind::AncestorOfProtected)
    );
    // Sibling is not protected.
    assert!(wl
        .check(Path::new("/Users/alice/Library/Caches/npm"), Some(true))
        .is_none());
}

#[test]
fn double_star_spans_segments() {
    let wl = Whitelist::compile(&["~/dev/**/secrets".into()], &home()).unwrap();
    assert!(wl
        .check(Path::new("/Users/alice/dev/secrets"), Some(true))
        .is_some());
    assert!(wl
        .check(Path::new("/Users/alice/dev/a/b/secrets"), Some(true))
        .is_some());
    assert!(wl
        .check(
            Path::new("/Users/alice/dev/a/b/secrets/key.pem"),
            Some(true)
        )
        .is_some());
    assert!(wl
        .check(Path::new("/Users/alice/dev/a/b"), Some(true))
        .is_some_and(|h| h.kind == WhitelistHitKind::AncestorOfProtected));
}

#[test]
fn bare_non_path_pattern_does_not_match_absolute_paths() {
    let wl = Whitelist::compile(&["*.cache".into(), "JetBrains*".into()], &home()).unwrap();
    assert!(wl
        .check(
            Path::new("/Users/alice/Library/Caches/JetBrains2025"),
            Some(false)
        )
        .is_none());
    assert!(wl.check(Path::new("/tmp/foo.cache"), Some(false)).is_none());
    // Still matches relative paths if explicitly queried.
    assert!(wl.check(Path::new("foo.cache"), Some(true)).is_some());
}

#[test]
fn extglob_and_backslash_do_not_widen_matches() {
    let wl = Whitelist::compile(
        &[
            "~/dev/@(foo|bar)".into(),
            "~/dev/a\\*b".into(),
            "~/dev/[ab]".into(),
        ],
        &home(),
    )
    .unwrap();

    assert!(wl
        .check(Path::new("/Users/alice/dev/foo"), Some(true))
        .is_none());
    assert!(wl
        .check(Path::new("/Users/alice/dev/@(foo|bar)"), Some(true))
        .is_some());
    assert!(wl
        .check(Path::new("/Users/alice/dev/a"), Some(true))
        .is_none());
    assert!(wl
        .check(Path::new("/Users/alice/dev/[ab]"), Some(true))
        .is_some());
    // Backslash before `*` is literal; `*` still only matches within segment and
    // `a\xb` matches only when literal `\` is present.
    assert!(wl
        .check(Path::new("/Users/alice/dev/axb"), Some(true))
        .is_none());
    assert!(wl
        .check(Path::new("/Users/alice/dev/a\\xb"), Some(true))
        .is_some());
}

#[test]
fn unknown_case_sensitivity_fails_closed_to_case_insensitive() {
    let wl = Whitelist::compile(&["~/Library/Caches/KeepMe".into()], &home()).unwrap();
    let lower = Path::new("/Users/alice/library/caches/keepme");
    assert!(wl.check(lower, Some(true)).is_none());
    assert!(wl.check(lower, Some(false)).is_some());
    assert!(wl.check(lower, None).is_some());
}

#[test]
fn physical_path_is_also_checked() {
    let dir = TestDir::new("wl-phys");
    let kept = dir.path().join("kept");
    std::fs::create_dir(&kept).unwrap();
    let alias = dir.path().join("alias");
    std::os::unix::fs::symlink(&kept, &alias).unwrap();

    let wl = Whitelist::compile(&[kept.to_string_lossy().into_owned()], &home()).unwrap();
    let hit = wl
        .check(&alias, Some(true))
        .expect("symlink target protected");
    assert!(hit.via_physical_path);
}

#[test]
fn unreadable_whitelist_fails_closed() {
    let err = Whitelist::load_file(Path::new("/definitely/missing/whitelist"), &home())
        .expect_err("missing whitelist must fail closed");
    assert!(err.to_string().starts_with("coffee:"));
}

#[test]
fn wildcard_prefixes_preserve_match_priority() {
    use WhitelistHitKind::*;
    let wl = Whitelist::compile(&["/dev/**/app/**/keep".into()], &home()).unwrap();
    for (path, expected) in [
        ("/other", None),
        ("/dev", Some(AncestorOfProtected)),
        ("/dev/x/app", Some(AncestorOfProtected)),
        ("/dev/app/keep/log", Some(DescendantOfProtected)),
        ("/dev/app/keep/log/keep", Some(Exact)),
        ("/dev/x/app/y/keep", Some(Exact)),
    ] {
        assert_eq!(
            wl.check_physical(Path::new(path), None).map(|hit| hit.kind),
            expected,
            "{path}"
        );
    }
}
