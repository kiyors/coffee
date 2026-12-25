use super::*;

#[test]
fn manifest_proofs_for_target_build_dist_bin_obj_vendor_and_swiftpm() {
    let dir = TestDir::new("manifests");
    let home = dir.path().join("home");
    let root = home.join("dev");
    let now = SystemTime::now();
    let old = old_time(now);

    // Valid Cargo target.
    write_old_file(
        &root.join("rust-app/Cargo.toml"),
        b"[package]\nname='a'\n",
        old,
    );
    write_old_file(&root.join("rust-app/Cargo.lock"), b"version = 3\n", old);
    write_old_file(&root.join("rust-app/target/debug/app"), b"bin", old);
    set_mtime(&root.join("rust-app/target"), old);

    // Unproven target (missing Cargo.lock and pom.xml).
    write_old_file(&root.join("rust-nolock/Cargo.toml"), b"[package]\n", old);
    write_old_file(&root.join("rust-nolock/target/a"), b"x", old);
    set_mtime(&root.join("rust-nolock/target"), old);

    // Valid Go vendor.
    write_old_file(&root.join("go-app/go.mod"), b"module x\n", old);
    write_old_file(&root.join("go-app/vendor/pkg.go"), b"package pkg\n", old);
    set_mtime(&root.join("go-app/vendor"), old);

    // Unproven vendor.
    write_old_file(&root.join("bare-vendor/vendor/file"), b"x", old);
    set_mtime(&root.join("bare-vendor/vendor"), old);

    // Valid .NET bin and obj.
    write_old_file(&root.join("dotnet-app/App.csproj"), b"<Project/>", old);
    write_old_file(&root.join("dotnet-app/bin/app.dll"), b"dll", old);
    write_old_file(&root.join("dotnet-app/obj/tmp.o"), b"obj", old);
    set_mtime(&root.join("dotnet-app/bin"), old);
    set_mtime(&root.join("dotnet-app/obj"), old);

    // Unproven bin (must be kept).
    write_old_file(&root.join("scripts/bin/tool.sh"), b"#!/bin/sh\n", old);
    set_mtime(&root.join("scripts/bin"), old);

    // Valid build and dist.
    write_old_file(&root.join("cmake-app/CMakeLists.txt"), b"project(a)\n", old);
    write_old_file(&root.join("cmake-app/build/a.o"), b"o", old);
    set_mtime(&root.join("cmake-app/build"), old);
    write_old_file(
        &root.join("js-app/package.json"),
        br#"{"scripts":{"build":"vite build"},"dependencies":{"next":"15"}}"#,
        old,
    );
    write_old_file(&root.join("js-app/.next/main"), b"x", old);
    set_mtime(&root.join("js-app/.next"), old);
    write_old_file(&root.join("plain/package.json"), b"{}", old);
    for name in [
        ".next", ".nuxt", ".output", ".angular", ".expo", "dist", "build", ".cxx",
    ] {
        let dest = root.join("plain").join(name);
        write_old_file(&dest.join("source"), b"keep", old);
        set_mtime(&dest, old);
    }
    write_old_file(&root.join("js-app/dist/bundle.js"), b"js", old);
    set_mtime(&root.join("js-app/dist"), old);

    // Only outputs are eligible, even when checkouts are present.
    write_old_file(
        &root.join("swift-ok/Package.swift"),
        b"// swift-tools-version:5.9\n",
        old,
    );
    write_old_file(&root.join("swift-ok/.build/debug/bin"), b"b", old);
    set_mtime(&root.join("swift-ok/.build/debug"), old);
    write_old_file(
        &root.join("swift-co/Package.swift"),
        b"// swift-tools-version:5.9\n",
        old,
    );
    write_old_file(
        &root.join("swift-co/.build/checkouts/dep/README.md"),
        b"r",
        old,
    );
    write_old_file(
        &root.join("swift-co/.build/arm64-apple-macosx/build.o"),
        b"artifact",
        old,
    );
    set_mtime(&root.join("swift-co/.build/arm64-apple-macosx"), old);

    // Target containing authored Cargo.toml must be protected.
    write_old_file(
        &root.join("authored-target/Cargo.toml"),
        b"[package]\n",
        old,
    );
    write_old_file(&root.join("authored-target/Cargo.lock"), b"v=3\n", old);
    write_old_file(
        &root.join("authored-target/target/Cargo.toml"),
        b"[package]\n",
        old,
    );
    set_mtime(&root.join("authored-target/target"), old);

    let wl = Whitelist::empty();
    let enabled = all_enabled_set();
    let git = FakeGitRunner::default();
    let launchd = LaunchAgentSnapshot::disabled(dir.path().join("la"));
    let ctx = default_ctx(&home, &wl, &enabled, now, &NoProcessProbe, &git, &launchd);

    let res = discover_purge_candidates(&[one_root(&root)], &ctx);
    let found: BTreeSet<String> = res
        .actions
        .iter()
        .map(|a| a.target.relative.to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        found,
        BTreeSet::from([
            "cmake-app/build".into(),
            "dotnet-app/bin".into(),
            "dotnet-app/obj".into(),
            "go-app/vendor".into(),
            "js-app/dist".into(),
            "rust-app/target".into(),
            "swift-ok/.build/debug".into(),
            "swift-co/.build/arm64-apple-macosx".into(),
            "js-app/.next".into(),
        ])
    );
}

#[test]
fn deferred_names_are_never_discovered() {
    let dir = TestDir::new("deferred");
    let home = dir.path().join("home");
    let root = home.join("dev");
    let proj = root.join("proj");
    let now = SystemTime::now();
    let old = old_time(now);

    write_old_file(&proj.join("package.json"), b"{}", old);
    write_old_file(&proj.join("CMakeLists.txt"), b"project(x)", old);
    write_old_file(&proj.join("mix.exs"), b"defmodule X do end", old);
    write_old_file(&proj.join("build.sbt"), b"", old);

    for name in [
        "out",
        ".vite",
        ".cache",
        "cmake-build-debug",
        "cmake-build-release",
        "_build",
        ".bloop",
        ".metals",
    ] {
        write_old_file(&proj.join(name).join("artifact"), b"data", old);
        set_mtime(&proj.join(name), old);
    }

    let wl = Whitelist::empty();
    let enabled = all_enabled_set();
    let git = FakeGitRunner::default();
    let launchd = LaunchAgentSnapshot::disabled(dir.path().join("la"));
    let ctx = default_ctx(&home, &wl, &enabled, now, &NoProcessProbe, &git, &launchd);

    let res = discover_purge_candidates(&[one_root(&root)], &ctx);
    assert!(
        res.actions.is_empty(),
        "deferred targets must never be discovered"
    );
}

#[test]
fn key_material_names_cover_expected_patterns() {
    use std::ffi::OsStr;
    for name in [
        ".git",
        ".env",
        ".env.local",
        "id_rsa",
        "id_ed25519",
        "server.pem",
        "priv.key",
        "cert.p12",
        "cert.pfx",
        "app.mobileprovision",
        "release.keystore",
        "trust.jks",
        ".npmrc",
        ".yarnrc",
        ".pnpmfile.cjs",
        "wallet-keypair.json",
        "credentials.json",
        "service-account-prod.json",
    ] {
        assert!(
            is_key_material_name(OsStr::new(name)),
            "expected key material: {name}"
        );
    }
    for ok in [
        "index.js",
        "package.json",
        "README.md",
        "monkey.txt",
        "env.ts",
    ] {
        assert!(
            !is_key_material_name(OsStr::new(ok)),
            "unexpected match: {ok}"
        );
    }
}
