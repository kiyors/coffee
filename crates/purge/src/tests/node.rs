use super::*;

#[test]
fn node_modules_matching_proof_and_cache_exemptions() {
    let dir = TestDir::new("nm-valid");
    let home = dir.path().join("home");
    let root = home.join("dev");
    let proj = root.join("app");
    let nm = proj.join("node_modules");
    let now = SystemTime::now();
    let old = old_time(now);
    let recent = recent_time(now);

    write_old_file(&proj.join("package.json"), b"{}", old);
    write_old_file(&proj.join("package-lock.json"), b"{}", old);
    write_old_file(&nm.join(".package-lock.json"), b"{}", old);
    write_old_file(&nm.join("lodash/index.js"), b"module.exports = {};", old);
    // Exact top-level exempt caches with RECENT mtimes must NOT block removal.
    write_old_file(&nm.join(".cache/data"), b"ok", recent);
    write_old_file(&nm.join(".vite/deps.json"), b"{}", recent);
    write_old_file(&nm.join(".vite-temp/tmp.js"), b"x", recent);
    write_old_file(&nm.join(".vitest-cache/res"), b"x", recent);
    write_old_file(&nm.join(".DS_Store"), b"x", recent);
    set_mtime(&nm, old);

    let wl = Whitelist::empty();
    let enabled = all_enabled_set();
    let git = FakeGitRunner::default();
    let launchd = LaunchAgentSnapshot::disabled(dir.path().join("la"));
    let ctx = default_ctx(&home, &wl, &enabled, now, &NoProcessProbe, &git, &launchd);

    let res = discover_purge_candidates(&[one_root(&root)], &ctx);
    assert_eq!(res.actions.len(), 1, "exclusions: {:?}", res.exclusions);
    assert!(
        matches!(res.actions[0].proof, Proof::ManifestRecord { ref manager, .. } if manager == "npm")
    );

    let plan = build_purge_plan(
        sample_policy(true),
        res.actions,
        res.exclusions,
        res.warnings,
        now,
    )
    .unwrap();
    plan.validate().unwrap();
}

#[test]
fn node_modules_workspace_resolution_and_guards() {
    let dir = TestDir::new("nm-guards");
    let home = dir.path().join("home");
    let root = home.join("dev");
    let now = SystemTime::now();
    let old = old_time(now);
    let recent = recent_time(now);

    // 1. Valid pnpm workspace member.
    let ws = root.join("monorepo");
    let pkg = ws.join("packages/web");
    let pkg_nm = pkg.join("node_modules");
    write_old_file(
        &ws.join("pnpm-workspace.yaml"),
        b"packages:\n  - 'packages/*'\n",
        old,
    );
    write_old_file(&ws.join("pnpm-lock.yaml"), b"lockfileVersion: 9\n", old);
    write_old_file(&ws.join("node_modules/.modules.yaml"), b"ok\n", old);
    write_old_file(&pkg.join("package.json"), b"{}", old);
    write_old_file(&pkg_nm.join("foo/index.js"), b"x", old);
    set_mtime(&ws.join("node_modules"), recent); // skip ws root nm via age
    write_old_file(&pkg_nm.join(".pnpm/lock.yaml"), b"generated", recent);
    write_old_file(&pkg_nm.join(".pnpm-workspace-state-v1.json"), b"{}", recent);
    write_old_file(
        &pkg_nm.join(".astro/vite-sync/deps/x.js"),
        b"generated",
        recent,
    );
    set_mtime(&pkg_nm, old);

    // 2. Ancestor lockfile mismatch (no workspace metadata).
    let ancestor = root.join("ancestor-mismatch");
    let child = ancestor.join("sub");
    write_old_file(&ancestor.join("pnpm-lock.yaml"), b"lock", old);
    write_old_file(&child.join("package.json"), b"{}", old);
    write_old_file(&child.join("package-lock.json"), b"{}", old);
    write_old_file(&child.join("node_modules/.package-lock.json"), b"{}", old);
    write_old_file(&child.join("node_modules/a.js"), b"x", old);
    set_mtime(&child.join("node_modules"), old);

    // 3. Missing install record.
    let norec = root.join("no-rec");
    write_old_file(&norec.join("package.json"), b"{}", old);
    write_old_file(&norec.join("package-lock.json"), b"{}", old);
    write_old_file(&norec.join("node_modules/a.js"), b"x", old);
    set_mtime(&norec.join("node_modules"), old);

    // 4. Newer .env inside node_modules (KeyMaterial).
    let env_proj = root.join("has-env");
    write_old_file(&env_proj.join("package.json"), b"{}", old);
    write_old_file(&env_proj.join("package-lock.json"), b"{}", old);
    write_old_file(
        &env_proj.join("node_modules/.package-lock.json"),
        b"{}",
        old,
    );
    write_old_file(&env_proj.join("node_modules/.env"), b"SECRET=1", recent);
    set_mtime(&env_proj.join("node_modules"), old);

    // 5. Key material hidden inside exempt .vite cache must STILL be caught!
    let vite_key = root.join("vite-key");
    write_old_file(&vite_key.join("package.json"), b"{}", old);
    write_old_file(&vite_key.join("package-lock.json"), b"{}", old);
    write_old_file(
        &vite_key.join("node_modules/.package-lock.json"),
        b"{}",
        old,
    );
    write_old_file(
        &vite_key.join("node_modules/.vite/server.key"),
        b"key",
        recent,
    );
    set_mtime(&vite_key.join("node_modules"), old);

    // 6. Missing package.json.
    let nopkg = root.join("no-pkg");
    write_old_file(&nopkg.join("node_modules/a.js"), b"x", old);
    set_mtime(&nopkg.join("node_modules"), old);

    // 7. Nested .git inside node_modules.
    let nested_git = root.join("nested-git");
    write_old_file(&nested_git.join("package.json"), b"{}", old);
    write_old_file(&nested_git.join("package-lock.json"), b"{}", old);
    write_old_file(
        &nested_git.join("node_modules/.package-lock.json"),
        b"{}",
        old,
    );
    write_old_file(&nested_git.join("node_modules/sub/.git/HEAD"), b"ref", old);
    set_mtime(&nested_git.join("node_modules"), old);

    // 8. Active process holding project.
    let busy = root.join("busy-app");
    write_old_file(&busy.join("package.json"), b"{}", old);
    write_old_file(&busy.join("package-lock.json"), b"{}", old);
    write_old_file(&busy.join("node_modules/.package-lock.json"), b"{}", old);
    write_old_file(&busy.join("node_modules/a.js"), b"x", old);
    set_mtime(&busy.join("node_modules"), old);

    let wl = Whitelist::empty();
    let enabled = all_enabled_set();
    let git = FakeGitRunner::default();
    let proc_probe = HoldingProcessProbe {
        held_substring: "busy-app".into(),
    };
    let launchd = LaunchAgentSnapshot::disabled(dir.path().join("la"));
    let ctx = default_ctx(&home, &wl, &enabled, now, &proc_probe, &git, &launchd);

    let res = discover_purge_candidates(&[one_root(&root)], &ctx);
    assert_eq!(
        res.actions.len(),
        1,
        "expected only monorepo/packages/web/node_modules, got actions={:?}",
        res.actions.iter().map(|a| &a.display).collect::<Vec<_>>()
    );
    assert!(res.actions[0]
        .display
        .ends_with("monorepo/packages/web/node_modules"));

    let reason_for = |suffix: &str| {
        res.exclusions
            .iter()
            .find(|e| e.path.to_string_lossy().ends_with(suffix))
            .map(|e| e.reason.clone())
    };
    assert_eq!(
        reason_for("ancestor-mismatch/sub/node_modules"),
        Some(ExclusionReason::NoLockfile)
    );
    assert_eq!(
        reason_for("no-rec/node_modules"),
        Some(ExclusionReason::NoInstallRecord)
    );
    assert_eq!(
        reason_for("has-env/node_modules"),
        Some(ExclusionReason::KeyMaterial)
    );
    assert_eq!(
        reason_for("vite-key/node_modules"),
        Some(ExclusionReason::KeyMaterial)
    );
    assert_eq!(
        reason_for("no-pkg/node_modules"),
        Some(ExclusionReason::NoManifest)
    );
    assert_eq!(
        reason_for("nested-git/node_modules"),
        Some(ExclusionReason::NestedRepo)
    );
    assert_eq!(
        reason_for("busy-app/node_modules"),
        Some(ExclusionReason::ActiveProcess)
    );
}
