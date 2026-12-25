use super::*;

pub(super) fn prove_cargo_or_maven(project: &Path) -> Result<ManifestProof, ProofFailure> {
    let cargo_toml = project.join("Cargo.toml");
    let cargo_lock = project.join("Cargo.lock");
    if is_readable_regular_file(&cargo_toml) && is_readable_regular_file(&cargo_lock) {
        return Ok(ManifestProof {
            manager: "cargo".into(),
            manifest: cargo_toml,
            lockfile: cargo_lock,
            record: project.join("target"),
            install_record_mtime_ns: None,
            workspace_root: None,
            note: None,
        });
    }
    let pom = project.join("pom.xml");
    if is_readable_regular_file(&pom) {
        return Ok(ManifestProof {
            manager: "maven".into(),
            manifest: pom.clone(),
            lockfile: pom,
            record: project.join("target"),
            install_record_mtime_ns: None,
            workspace_root: None,
            note: None,
        });
    }
    Err(ProofFailure::no_manifest(
        "target requires Cargo.toml + Cargo.lock or pom.xml",
    ))
}

pub(super) fn prove_python_venv(
    candidate: &Path,
    project: &Path,
) -> Result<ManifestProof, ProofFailure> {
    let pyvenv = candidate.join("pyvenv.cfg");
    if is_readable_regular_file(&pyvenv) {
        return Ok(ManifestProof {
            manager: "python-venv".into(),
            manifest: pyvenv.clone(),
            lockfile: pyvenv.clone(),
            record: pyvenv,
            install_record_mtime_ns: None,
            workspace_root: None,
            note: None,
        });
    }
    prove_any_file(
        project,
        "python",
        &[
            "pyproject.toml",
            "requirements.txt",
            "setup.py",
            "setup.cfg",
            "Pipfile",
        ],
    )
}

pub(super) fn prove_python_cache(
    name: &str,
    project: &Path,
) -> Result<ManifestProof, ProofFailure> {
    let mut manifests = vec![
        "pyproject.toml",
        "requirements.txt",
        "setup.py",
        "setup.cfg",
        "Pipfile",
    ];
    if name == ".tox" {
        manifests.push("tox.ini");
    }
    if name == ".nox" {
        manifests.push("noxfile.py");
    }
    if name == ".pytest_cache" {
        manifests.push("pytest.ini");
        manifests.push("conftest.py");
    }
    if name == ".mypy_cache" {
        manifests.push("mypy.ini");
    }
    if name == ".ruff_cache" {
        manifests.push("ruff.toml");
        manifests.push(".ruff.toml");
    }
    if let Ok(proof) = prove_any_file(project, "python", &manifests) {
        return Ok(proof);
    }
    if name == "__pycache__" {
        if let Some(py_file) = find_sibling_with_ext(project, "py") {
            return Ok(ManifestProof {
                manager: "python".into(),
                manifest: py_file.clone(),
                lockfile: py_file,
                record: project.join(name),
                install_record_mtime_ns: None,
                workspace_root: None,
                note: Some("sibling .py source".into()),
            });
        }
    }
    Err(ProofFailure::no_manifest(format!(
        "{name} requires a Python project manifest"
    )))
}

pub(super) fn prove_gradle(project: &Path) -> Result<ManifestProof, ProofFailure> {
    prove_any_file(
        project,
        "gradle",
        &[
            "build.gradle",
            "build.gradle.kts",
            "settings.gradle",
            "settings.gradle.kts",
        ],
    )
}

pub(super) fn prove_terragrunt(project: &Path) -> Result<ManifestProof, ProofFailure> {
    prove_any_file(
        project,
        "terragrunt",
        &["terragrunt.hcl", "terragrunt.hcl.json"],
    )
}

pub(super) fn prove_js_framework(
    name: &str,
    project: &Path,
) -> Result<ManifestProof, ProofFailure> {
    let specific: &[&str] = match name {
        ".next" => &[
            "next.config.js",
            "next.config.mjs",
            "next.config.cjs",
            "next.config.ts",
            "package.json",
        ],
        ".nuxt" => &["nuxt.config.ts", "nuxt.config.js", "package.json"],
        ".output" => &[
            "nuxt.config.ts",
            "nuxt.config.js",
            "nitro.config.ts",
            "nitro.config.js",
            "package.json",
        ],
        ".turbo" => &["turbo.json", "turbo.jsonc", "package.json"],
        ".parcel-cache" => &[".parcelrc", "package.json"],
        ".angular" => &["angular.json", "package.json"],
        ".svelte-kit" => &[
            "svelte.config.js",
            "svelte.config.mjs",
            "svelte.config.ts",
            "package.json",
        ],
        ".astro" => &[
            "astro.config.mjs",
            "astro.config.ts",
            "astro.config.js",
            "package.json",
        ],
        _ => &["package.json"],
    };
    prove_js_project(project, name, specific)
}

// A package.json alone says nothing about which framework produced a directory.
pub(super) fn prove_js_project(
    project: &Path,
    name: &str,
    files: &[&str],
) -> Result<ManifestProof, ProofFailure> {
    let other: Vec<_> = files
        .iter()
        .copied()
        .filter(|f| *f != "package.json" && *f != "app.json")
        .collect();
    if let Ok(proof) = prove_any_file(project, name, &other) {
        return Ok(proof);
    }
    let manifest = project.join("package.json");
    let read_json = |p: &Path| -> Option<serde_json::Value> {
        if !is_readable_regular_file(p) {
            return None;
        }
        serde_json::from_slice(&clean::scopes::read_file_bounded(p, 1024 * 1024).ok()?).ok()
    };
    if name == ".expo"
        && read_json(&project.join("app.json"))
            .is_some_and(|v| v.get("expo").is_some_and(serde_json::Value::is_object))
    {
        return prove_any_file(project, name, &["app.json"]);
    }
    let packages: &[&str] = match name {
        ".next" => &["next"],
        ".nuxt" => &["nuxt", "nuxt-edge"],
        ".output" => &["nuxt", "nitropack", "nitro"],
        ".turbo" => &["turbo"],
        ".parcel-cache" => &["parcel", "parcel-bundler", "@parcel/core"],
        ".angular" => &["@angular/cli", "@angular/core"],
        ".svelte-kit" => &["@sveltejs/kit"],
        ".astro" => &["astro"],
        ".expo" => &["expo"],
        ".cxx" => &["react-native"],
        "dist" | "build" => &[
            "vite",
            "webpack",
            "rollup",
            "parcel",
            "react-scripts",
            "tsup",
            "esbuild",
        ],
        _ => &[],
    };
    if let Some(v) = read_json(&manifest) {
        let declared = ["dependencies", "devDependencies", "optionalDependencies"]
            .iter()
            .any(|k| {
                packages
                    .iter()
                    .any(|pkg| v[*k][*pkg].as_str().is_some_and(|x| !x.trim().is_empty()))
            });
        let build = matches!(name, "dist" | "build")
            && v["scripts"]["build"]
                .as_str()
                .is_some_and(|s| !s.trim().is_empty());
        if declared || build {
            return prove_any_file(project, name, &["package.json"]);
        }
    }
    Err(ProofFailure::no_manifest(format!(
        "no matching framework or build configuration for {name}"
    )))
}

pub(super) fn prove_coverage(project: &Path) -> Result<ManifestProof, ProofFailure> {
    prove_any_file(
        project,
        "coverage",
        &[
            "package.json",
            "pyproject.toml",
            "Cargo.toml",
            "go.mod",
            "pom.xml",
            "build.gradle",
            "build.gradle.kts",
            "pubspec.yaml",
            "composer.json",
        ],
    )
}

pub(super) fn prove_xcode_derived_data(project: &Path) -> Result<ManifestProof, ProofFailure> {
    if let Some(xcode_dir) = find_child_dir_with_ext(project, &["xcodeproj", "xcworkspace"]) {
        return Ok(ManifestProof {
            manager: "xcode".into(),
            manifest: xcode_dir.clone(),
            lockfile: xcode_dir,
            record: project.join("DerivedData"),
            install_record_mtime_ns: None,
            workspace_root: None,
            note: None,
        });
    }
    prove_any_file(project, "xcode", &["Package.swift"])
}

pub(super) fn prove_rn_or_expo(name: &str, project: &Path) -> Result<ManifestProof, ProofFailure> {
    let files: &[&str] = match name {
        ".cxx" => &[
            "build.gradle",
            "build.gradle.kts",
            "CMakeLists.txt",
            "package.json",
            "app.json",
        ],
        ".expo" => &[
            "app.json",
            "app.config.js",
            "app.config.ts",
            "app.config.json",
            "package.json",
        ],
        _ => &["package.json"],
    };
    prove_js_project(project, name, files)
}

pub(crate) const SWIFT_OUTPUTS: &[&str] = &[
    "out",
    "index-build",
    "debug",
    "release",
    "arm64-apple-macosx",
    "x86_64-apple-macosx",
    "aarch64-unknown-linux-gnu",
    "x86_64-unknown-linux-gnu",
];

pub(super) fn prove_swiftpm_build(
    candidate: &Path,
    project: &Path,
) -> Result<ManifestProof, ProofFailure> {
    let project = project
        .parent()
        .filter(|_| {
            project.file_name() == Some(std::ffi::OsStr::new(".build"))
                && candidate
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| SWIFT_OUTPUTS.contains(&n))
        })
        .ok_or_else(|| {
            ProofFailure::no_manifest("only named SwiftPM outputs under .build may be purged")
        })?;
    let pkg = project.join("Package.swift");
    if !is_readable_regular_file(&pkg) {
        return Err(ProofFailure::no_manifest(
            ".build requires a readable Package.swift manifest",
        ));
    }
    Ok(ManifestProof {
        manager: "swiftpm".into(),
        manifest: pkg.clone(),
        lockfile: project.join("Package.resolved"),
        record: candidate.to_path_buf(),
        install_record_mtime_ns: None,
        workspace_root: None,
        note: Some("SwiftPM output only, preserving checkouts and workspace state".into()),
    })
}

pub(super) fn prove_vendor(project: &Path) -> Result<ManifestProof, ProofFailure> {
    prove_any_file(project, "vendor", &["go.mod", "composer.json"])
}

pub(super) fn prove_dotnet_or_unity(project: &Path) -> Result<ManifestProof, ProofFailure> {
    if let Some(proj) = find_sibling_with_exts(project, &["csproj", "fsproj", "vbproj", "sln"]) {
        return Ok(ManifestProof {
            manager: "dotnet".into(),
            manifest: proj.clone(),
            lockfile: proj,
            record: project.to_path_buf(),
            install_record_mtime_ns: None,
            workspace_root: None,
            note: None,
        });
    }
    let unity_ver = project.join("ProjectSettings").join("ProjectVersion.txt");
    if is_readable_regular_file(&unity_ver) {
        return Ok(ManifestProof {
            manager: "unity".into(),
            manifest: unity_ver.clone(),
            lockfile: unity_ver,
            record: project.to_path_buf(),
            install_record_mtime_ns: None,
            workspace_root: None,
            note: Some("Unity ProjectSettings/ProjectVersion.txt".into()),
        });
    }
    Err(ProofFailure::no_manifest(
        "requires *.csproj, *.fsproj, *.vbproj, *.sln, or Unity ProjectSettings/ProjectVersion.txt",
    ))
}

pub(super) fn prove_build_or_dist(
    name: &str,
    project: &Path,
) -> Result<ManifestProof, ProofFailure> {
    prove_js_project(
        project,
        name,
        &[
            "package.json",
            "CMakeLists.txt",
            "build.gradle",
            "build.gradle.kts",
            "settings.gradle",
            "settings.gradle.kts",
            "Cargo.toml",
            "pom.xml",
            "pyproject.toml",
            "setup.py",
            "Package.swift",
            "pubspec.yaml",
            "build.zig",
            "angular.json",
            "tsconfig.json",
            "Makefile",
        ],
    )
}

pub(super) fn prove_any_file(
    project: &Path,
    manager: &str,
    candidates: &[&str],
) -> Result<ManifestProof, ProofFailure> {
    for rel in candidates {
        let p = project.join(rel);
        if is_readable_regular_file(&p) {
            return Ok(ManifestProof {
                manager: manager.to_string(),
                manifest: p.clone(),
                lockfile: p.clone(),
                record: p,
                install_record_mtime_ns: None,
                workspace_root: None,
                note: None,
            });
        }
    }
    Err(ProofFailure::no_manifest(format!(
        "no matching manifest found in `{}` (expected one of: {})",
        project.display(),
        candidates.join(", ")
    )))
}

pub(super) fn is_readable_regular_file(path: &Path) -> bool {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return false;
    };
    if !meta.file_type().is_file() {
        return false;
    }
    fs::File::open(path).is_ok()
}

pub(super) fn find_sibling_with_ext(dir: &Path, ext: &str) -> Option<PathBuf> {
    find_sibling_with_exts(dir, &[ext])
}

pub(super) fn find_sibling_with_exts(dir: &Path, exts: &[&str]) -> Option<PathBuf> {
    let mut entries: Vec<PathBuf> = fs::read_dir(dir)
        .ok()?
        .filter_map(Result::ok)
        .map(|e| e.path())
        .collect();
    entries.sort();
    for path in entries {
        let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
            continue;
        };
        if exts.contains(&ext) && is_readable_regular_file(&path) {
            return Some(path);
        }
    }
    None
}

pub(super) fn find_child_dir_with_ext(dir: &Path, exts: &[&str]) -> Option<PathBuf> {
    let mut entries: Vec<PathBuf> = fs::read_dir(dir)
        .ok()?
        .filter_map(Result::ok)
        .map(|e| e.path())
        .collect();
    entries.sort();
    for path in entries {
        let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
            continue;
        };
        if exts.contains(&ext) {
            if let Ok(meta) = fs::symlink_metadata(&path) {
                if meta.file_type().is_dir() {
                    return Some(path);
                }
            }
        }
    }
    None
}
