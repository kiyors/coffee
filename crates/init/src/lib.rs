//! `coffee init`: write a starter flake.nix whose dev shell takes its
//! toolchains from the files a project already has, the way the README and
//! templates/ use coffee.
//!
//! It never touches the network, so it is part of the user build that a
//! bare `nix run github:kiyors/coffee` runs: starting a flake is a first-run
//! command too, and a cold cache should not have to compile rustls for it.

use std::env;
use std::fmt::Write as _;
use std::fs;
use std::io::{ErrorKind, Write as _};
use std::path::Path;

use anyhow::{Context, Result};

pub mod channel;
pub mod templates;

/// The systems the flake builds for, in order. Must match
/// lib/common/systems.nix; the `init-flakes` check compares them.
pub const SYSTEMS: [&str; 3] = ["x86_64-linux", "aarch64-linux", "aarch64-darwin"];

/// What `init` found in a directory, and so what the flake will use.
#[derive(Debug, PartialEq, Eq)]
pub struct Project {
    pub rust: Option<Rust>,
    pub node: Option<Node>,
    pub deno: Option<Deno>,
    pub python: Option<Python>,
    pub go: Option<Go>,
    pub zig: Option<Zig>,
    pub elm: Option<Elm>,
    /// Things worth saying that do not stop init, such as a .nvmrc without a
    /// package.json.
    pub notes: Vec<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Rust {
    /// `rust-toolchain.toml` or `rust-toolchain`.
    pub file: &'static str,
    pub channel: String,
    /// The `rust-manifest` input's URL, for a channel coffee does not pin.
    pub manifest_url: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Node {
    /// Where fromPackageJson will take the Node.js version from.
    pub version_from: String,
    /// .node-version or .nvmrc, when there is one: it belongs in git too.
    pub version_file: Option<&'static str>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Deno {
    /// `deno.json` or `deno.jsonc`. Neither has a field for the Deno version
    /// (`deno.json` pins dependencies, not the runtime), so the flake takes
    /// the newest pinned release and never reads the file.
    pub file: &'static str,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Python {
    /// `pyproject.toml` (fromPyprojectToml) or `.python-version`
    /// (fromPythonVersion): the file the flake hands to coffee.
    pub file: &'static str,
    /// Where the Python version comes from, as fromPyprojectToml reads it.
    pub version_from: String,
    /// A .python-version next to pyproject.toml: fromPyprojectToml reads it,
    /// so it belongs in git too.
    pub version_file: Option<&'static str>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Go {
    /// The go.mod directive fromGoMod will take the release from, such as
    /// `go 1.27` or `toolchain go1.27.4`.
    pub directive: String,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Zig {
    /// `.minimum_zig_version` from build.zig.zon. Without one,
    /// fromBuildZigZon has nothing to resolve, so the flake takes the newest
    /// pinned release instead.
    pub minimum: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Elm {
    /// `elm.json`, which fromElmJson reads the compiler version from.
    pub file: &'static str,
    /// The `elm-version` field: an exact release, not a range.
    pub version: String,
}

/// Looks only in `dir` itself: the flake refers to the files as `./name`, and
/// a flake cannot read a path outside its own directory tree.
pub fn detect(dir: &Path) -> Result<Project> {
    let mut notes = Vec::new();

    let rust = match channel::TOOLCHAIN_FILES
        .into_iter()
        .find(|name| dir.join(name).is_file())
    {
        None => None,
        Some(file) => {
            let path = dir.join(file);
            let text = fs::read_to_string(&path)
                .with_context(|| format!("cannot read {}", path.display()))?;
            let channel = channel::toolchain_channel(Path::new(file), &text)?;
            let manifest_url = if channel::is_pinned(&channel) {
                None
            } else {
                Some(
                    channel::manifest_url(&channel)
                        .with_context(|| format!("{file} names a channel coffee cannot pin"))?,
                )
            };
            Some(Rust {
                file,
                channel,
                manifest_url,
            })
        }
    };

    let version_file = [".node-version", ".nvmrc"]
        .into_iter()
        .find(|name| dir.join(name).is_file());
    let package_json = dir.join("package.json");
    let node = if package_json.is_file() {
        let text = fs::read_to_string(&package_json)
            .with_context(|| format!("cannot read {}", package_json.display()))?;
        let json: serde_json::Value = serde_json::from_str(&text)
            .with_context(|| format!("cannot parse {}", package_json.display()))?;
        Some(Node {
            version_from: node_version_from(&json, version_file),
            version_file,
        })
    } else {
        if let Some(name) = version_file {
            notes.push(format!(
                "{name} found without a package.json; fromPackageJson needs one, so Node.js is left out (add a package.json and run init again)"
            ));
        }
        None
    };

    let deno = ["deno.json", "deno.jsonc"]
        .into_iter()
        .find(|name| dir.join(name).is_file())
        .map(|file| Deno { file });

    let python_version = dir.join(".python-version").is_file();
    let pyproject = dir.join("pyproject.toml");
    let python = if pyproject.is_file() {
        let text = fs::read_to_string(&pyproject)
            .with_context(|| format!("cannot read {}", pyproject.display()))?;
        let toml: toml::Value = toml::from_str(&text)
            .with_context(|| format!("cannot parse {}", pyproject.display()))?;
        // The same order as fromPyprojectToml in lib/python/toolchain.nix.
        let version_from = if python_version {
            ".python-version"
        } else if toml
            .get("project")
            .and_then(|project| project.get("requires-python"))
            .is_some()
        {
            "requires-python"
        } else {
            "the newest pinned line"
        };
        Some(Python {
            file: "pyproject.toml",
            version_from: version_from.to_string(),
            version_file: python_version.then_some(".python-version"),
        })
    } else if python_version {
        Some(Python {
            file: ".python-version",
            version_from: ".python-version".to_string(),
            version_file: None,
        })
    } else {
        None
    };

    let go_mod = dir.join("go.mod");
    let go = if go_mod.is_file() {
        let text = fs::read_to_string(&go_mod)
            .with_context(|| format!("cannot read {}", go_mod.display()))?;
        Some(Go {
            directive: go_directive(&text).with_context(|| {
                format!(
                    "{} has no `go` directive, which fromGoMod needs; add one with `go mod edit -go=1.27` and run init again",
                    go_mod.display()
                )
            })?,
        })
    } else {
        None
    };

    let zon = dir.join("build.zig.zon");
    let zig = if zon.is_file() {
        let text =
            fs::read_to_string(&zon).with_context(|| format!("cannot read {}", zon.display()))?;
        let minimum = minimum_zig_version(&text);
        if minimum.is_none() {
            notes.push(
                "build.zig.zon has no .minimum_zig_version, so Zig is the newest pinned release (add one and run init again to pin it)".to_string(),
            );
        }
        Some(Zig { minimum })
    } else {
        None
    };

    let elm_json = dir.join("elm.json");
    let elm = if elm_json.is_file() {
        let text = fs::read_to_string(&elm_json)
            .with_context(|| format!("cannot read {}", elm_json.display()))?;
        let json: serde_json::Value = serde_json::from_str(&text)
            .with_context(|| format!("cannot parse {}", elm_json.display()))?;
        Some(Elm {
            file: "elm.json",
            version: json
                .get("elm-version")
                .and_then(serde_json::Value::as_str)
                .with_context(|| {
                    format!(
                        "{} has no elm-version, which fromElmJson needs; add one and run init again",
                        elm_json.display()
                    )
                })?
                .to_string(),
        })
    } else {
        None
    };

    Ok(Project {
        rust,
        node,
        deno,
        python,
        go,
        zig,
        elm,
        notes,
    })
}

/// The directive fromGoMod in lib/go/toolchain.nix picks: `toolchain`, unless
/// it is `default`, then `go`. `//` comments do not count.
fn go_directive(text: &str) -> Option<String> {
    let lines: Vec<&str> = text
        .lines()
        .map(|line| line.split("//").next().unwrap_or_default().trim())
        .collect();
    let directive = |name: &str| {
        lines.iter().find_map(|line| {
            let (key, value) = line.split_once([' ', '\t'])?;
            let value = value.trim();
            (key == name && !value.is_empty()).then(|| format!("{name} {value}"))
        })
    };
    directive("toolchain")
        .filter(|toolchain| toolchain != "toolchain default")
        .or_else(|| directive("go"))
}

/// `.minimum_zig_version` in either form fromBuildZigZon reads: a string
/// ("0.15.2", Zig 0.13 and later) or the older tuple
/// (`.{ .major = 0, .minor = 15, .patch = 2 }`).
fn minimum_zig_version(text: &str) -> Option<String> {
    let text: String = text
        .lines()
        .map(|line| line.split("//").next().unwrap_or_default())
        .collect::<Vec<_>>()
        .join("\n");
    let (_, rest) = text.split_once("minimum_zig_version")?;
    let rest = rest.trim_start().strip_prefix('=')?.trim_start();
    if let Some(string) = rest.strip_prefix('"') {
        let version = string.split('"').next()?.trim().trim_start_matches('v');
        return (!version.is_empty()).then(|| version.to_string());
    }
    let tuple = rest.strip_prefix(".{")?.split('}').next()?;
    let part = |name: &str| {
        let (_, after) = tuple.split_once(name)?;
        let digits: String = after
            .trim_start()
            .strip_prefix('=')?
            .trim_start()
            .chars()
            .take_while(char::is_ascii_digit)
            .collect();
        (!digits.is_empty()).then_some(digits)
    };
    Some(format!(
        "{}.{}.{}",
        part(".major")?,
        part(".minor")?,
        part(".patch")?
    ))
}

/// The same order as fromPackageJson in lib/node/toolchain.nix:
/// devEngines.runtime, then the version file, then engines.node, then LTS.
fn node_version_from(json: &serde_json::Value, version_file: Option<&str>) -> String {
    let runtime = json.pointer("/devEngines/runtime").is_some_and(|runtime| {
        let entries = match runtime {
            serde_json::Value::Array(entries) => entries.iter().collect(),
            entry => vec![entry],
        };
        entries.iter().any(|entry| {
            entry.get("name").and_then(|name| name.as_str()) == Some("node")
                && entry.get("version").is_some()
        })
    });
    if runtime {
        "devEngines.runtime".to_string()
    } else if let Some(name) = version_file {
        name.to_string()
    } else if json.pointer("/engines/node").is_some() {
        "engines.node".to_string()
    } else {
        "the pinned LTS".to_string()
    }
}

/// The flake, formatted as nixfmt would leave it, so `nix fmt` on a fresh
/// project changes nothing. The pieces follow templates/*/flake.nix.
pub fn render(project: &Project) -> String {
    let rust = project.rust.as_ref();
    let manifest = rust.and_then(|rust| rust.manifest_url.as_deref());
    let shells = shells(project);

    let names: Vec<&str> = shells.iter().map(|shell| shell.name).collect();
    let description = match names.split_last() {
        None => "A project with coffee".to_string(),
        Some((last, [])) => format!("A {last} project with coffee"),
        Some((last, rest)) => format!("A {} and {last} project with coffee", rest.join(", ")),
    };

    let mut out = String::new();
    let _ = write!(
        out,
        r#"{{
  description = "{description}";

  inputs = {{
    nixpkgs.url = "github:nixos/nixpkgs/nixos-unstable";
    coffee = {{
      url = "github:kiyors/coffee";
      inputs.nixpkgs.follows = "nixpkgs";
    }};
"#
    );
    if let (Some(rust), Some(url)) = (rust, manifest) {
        let _ = write!(
            out,
            r#"    # Must match `channel` in {file}.
    rust-manifest = {{
      url = "{url}";
      flake = false;
    }};
"#,
            file = rust.file
        );
    }
    out.push_str("  };\n\n  outputs =\n");
    if manifest.is_some() {
        out.push_str("    { coffee, rust-manifest, ... }:\n");
    } else {
        out.push_str("    { coffee, ... }:\n");
    }
    out.push_str("    {\n");
    for shell in &shells {
        out.push_str(shell.comment);
    }
    out.push_str(
        "      devShells = coffee.lib.forAllSystems (system: {\n        default = coffee.lib.${system}.toolchain {\n          dir = ./.;\n",
    );
    if manifest.is_some() {
        out.push_str("          rust.manifest = rust-manifest;\n");
    }
    out.push_str("        };\n      });\n    };\n}\n");
    out
}

/// One detected language in the dev shell and the comment describing its file
/// resolution.
struct Shell {
    name: &'static str,
    comment: &'static str,
}

/// The project's languages in the README's order, describing what
/// `coffee.lib.${system}.toolchain { dir = ./.; }` picks up offline.
fn shells(project: &Project) -> Vec<Shell> {
    let mut shells = Vec::new();

    if project.rust.is_some() {
        shells.push(Shell {
            name: "Rust",
            comment: "      # Rust: rust-toolchain(.toml) -> rustc, huacnlee/cargo, rust-analyzer, RUST_SRC_PATH.\n",
        });
    }

    if project.node.is_some() {
        shells.push(Shell {
            name: "Node.js",
            comment: "      # Node.js: package.json / .node-version / .nvmrc -> node, npm, vp, packageManager.\n",
        });
    }

    if project.deno.is_some() {
        shells.push(Shell {
            name: "Deno",
            comment: "      # Deno: deno.json(c) -> newest pinned Deno release.\n",
        });
    }

    if project.python.is_some() {
        shells.push(Shell {
            name: "Python",
            comment: "      # Python: pyproject.toml / .python-version -> CPython and uv.\n",
        });
    }

    if project.go.is_some() {
        shells.push(Shell {
            name: "Go",
            comment: "      # Go: go.mod -> go.dev release with GOTOOLCHAIN=local.\n",
        });
    }

    if project.zig.is_some() {
        shells.push(Shell {
            name: "Zig",
            comment: "      # Zig: build.zig.zon -> pinned ziglang.org release.\n",
        });
    }

    if project.elm.is_some() {
        shells.push(Shell {
            name: "Elm",
            comment: "      # Elm: elm.json -> compiler from signed @elm_binaries npm packages.\n",
        });
    }

    shells
}

/// Writes `dir/flake.nix` and prints what to do next.
pub fn run(dir: &Path, force: bool) -> Result<()> {
    let project = detect(dir)?;
    let color = stdout_color_enabled();
    for note in &project.notes {
        if color {
            println!("\x1b[33m▲\x1b[0m \x1b[2mnote: {note}\x1b[0m");
        } else {
            println!("note: {note}");
        }
    }
    if shells(&project).is_empty() {
        anyhow::bail!(
            "found no rust-toolchain.toml, rust-toolchain, package.json, deno.json, deno.jsonc, pyproject.toml, .python-version, go.mod, build.zig.zon or elm.json in {}; add one and run init again, or start a new project: `coffee init <directory>`",
            dir.display()
        );
    }

    let path = dir.join("flake.nix");
    let flake = render(&project);
    // create_new so that a flake.nix appearing between a check and the write
    // is never clobbered either.
    let file = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .create_new(!force)
        .open(&path);
    let mut file = match file {
        Err(err) if err.kind() == ErrorKind::AlreadyExists => anyhow::bail!(
            "{} already exists; pass --force to replace it",
            path.display()
        ),
        result => result.with_context(|| format!("cannot write {}", path.display()))?,
    };
    file.write_all(flake.as_bytes())
        .with_context(|| format!("cannot write {}", path.display()))?;

    if color {
        println!(
            "\x1b[32m✓\x1b[0m wrote \x1b[1m{}\x1b[0m, with a dev shell for",
            path.display()
        );
    } else {
        println!("wrote {}, with a dev shell for", path.display());
    }
    print!("{}", next_steps_styled(dir, &project, color));
    Ok(())
}

pub(crate) fn stdout_color_enabled() -> bool {
    use std::io::IsTerminal;
    let no_color = env::var_os("NO_COLOR").is_some_and(|v| !v.is_empty());
    let dumb = env::var_os("TERM").is_some_and(|v| v == "dumb");
    !no_color && !dumb && std::io::stdout().is_terminal()
}

/// What the new flake uses, and the commands that take it from a file to a
/// working shell.
fn next_steps_styled(dir: &Path, project: &Project, color: bool) -> String {
    let mut out = String::new();
    let mut tracked = vec!["flake.nix"];
    let mut entries = Vec::new();
    if let Some(rust) = &project.rust {
        tracked.push(rust.file);
        match &rust.manifest_url {
            Some(_) => {
                entries.push(format!(
                    "rust: {} (channel {}, through the rust-manifest input)",
                    rust.file, rust.channel
                ));
            }
            None => {
                entries.push(format!("rust: {} (channel {})", rust.file, rust.channel));
            }
        }
    }
    if let Some(node) = &project.node {
        tracked.push("package.json");
        tracked.extend(node.version_file);
        entries.push(format!(
            "node: package.json (version from {})",
            node.version_from
        ));
    }
    if let Some(deno) = &project.deno {
        entries.push(format!(
            "deno: the newest pinned release ({} names no Deno version)",
            deno.file
        ));
    }
    if let Some(python) = &project.python {
        tracked.push(python.file);
        tracked.extend(python.version_file);
        if python.file == python.version_from {
            entries.push(format!("python: {}", python.file));
        } else {
            entries.push(format!(
                "python: {} (version from {})",
                python.file, python.version_from
            ));
        }
    }
    if let Some(go) = &project.go {
        tracked.push("go.mod");
        entries.push(format!("go: go.mod ({})", go.directive));
    }
    if let Some(zig) = &project.zig {
        match &zig.minimum {
            Some(minimum) => {
                tracked.push("build.zig.zon");
                entries.push(format!(
                    "zig: build.zig.zon (minimum_zig_version {minimum})"
                ));
            }
            None => entries.push("zig: the newest pinned release".to_string()),
        }
    }
    if let Some(elm) = &project.elm {
        tracked.push(elm.file);
        entries.push(format!("elm: {} (elm-version {})", elm.file, elm.version));
    }

    for (idx, entry) in entries.iter().enumerate() {
        if color {
            let branch = if idx + 1 == entries.len() {
                "└─"
            } else {
                "├─"
            };
            let _ = writeln!(out, "  \x1b[2m{branch}\x1b[0m {entry}");
        } else {
            let _ = writeln!(out, "  {entry}");
        }
    }

    if color {
        out.push_str("\n\x1b[1;36mnext steps:\x1b[0m\n");
    } else {
        out.push_str("\nnext steps:\n");
    }
    // A flake in a git repository sees only the files git knows about, so an
    // untracked flake.nix or toolchain file reads as a missing one.
    if dir.ancestors().any(|dir| dir.join(".git").exists()) {
        let cmd = format!("git add {}", tracked.join(" "));
        if color {
            let _ = writeln!(out, "  \x1b[2m▸\x1b[0m {cmd}");
        } else {
            let _ = writeln!(out, "  {cmd}");
        }
    }
    if color {
        out.push_str("  \x1b[2m▸\x1b[0m nix develop\n");
    } else {
        out.push_str("  nix develop\n");
    }
    let envrc = fs::read_to_string(dir.join(".envrc")).unwrap_or_default();
    if on_path("direnv") && !envrc.lines().any(|line| line.trim() == "use flake") {
        if color {
            out.push_str("  \x1b[2m▸\x1b[0m echo 'use flake' >> .envrc && direnv allow\n");
        } else {
            out.push_str("  echo 'use flake' >> .envrc && direnv allow\n");
        }
    }
    out
}

fn on_path(name: &str) -> bool {
    env::var_os("PATH")
        .is_some_and(|path| env::split_paths(&path).any(|dir| dir.join(name).is_file()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/init");

    /// The golden flakes are also evaluated by the `init-flakes` check, so
    /// matching them means the generated flake evaluates.
    #[test]
    fn renders_the_golden_flakes() {
        let mut cases = 0;
        for entry in fs::read_dir(FIXTURES).unwrap() {
            let dir = entry.unwrap().path();
            let project = detect(&dir).unwrap();
            let golden = fs::read_to_string(dir.join("flake.nix")).unwrap();
            assert_eq!(render(&project), golden, "{}", dir.display());
            cases += 1;
        }
        assert_eq!(cases, 11);
    }

    #[test]
    fn detects_numbered_channels_and_version_sources() {
        let project = detect(&PathBuf::from(FIXTURES).join("rust-numbered")).unwrap();
        assert_eq!(
            project.rust,
            Some(Rust {
                file: "rust-toolchain",
                channel: "1.100".to_string(),
                manifest_url: Some(
                    "https://static.rust-lang.org/dist/channel-rust-1.100.toml".to_string()
                ),
            })
        );
        assert_eq!(project.node, None);

        let project = detect(&PathBuf::from(FIXTURES).join("node")).unwrap();
        assert_eq!(
            project.node,
            Some(Node {
                version_from: ".node-version".to_string(),
                version_file: Some(".node-version"),
            })
        );
    }

    #[test]
    fn detects_the_other_languages() {
        let fixture = |name: &str| detect(&PathBuf::from(FIXTURES).join(name)).unwrap();

        let python = fixture("python");
        assert_eq!(
            python.python,
            Some(Python {
                file: "pyproject.toml",
                version_from: ".python-version".to_string(),
                version_file: Some(".python-version"),
            })
        );
        assert_eq!(
            fixture("python-version").python,
            Some(Python {
                file: ".python-version",
                version_from: ".python-version".to_string(),
                version_file: None,
            })
        );
        assert_eq!(
            fixture("go").go,
            Some(Go {
                directive: "toolchain go1.27.1".to_string()
            })
        );
        assert_eq!(
            fixture("zig").zig,
            Some(Zig {
                minimum: Some("0.17.1".to_string())
            })
        );
        assert_eq!(fixture("deno").deno, Some(Deno { file: "deno.json" }));
        assert_eq!(
            fixture("elm").elm,
            Some(Elm {
                file: "elm.json",
                version: "0.19.3".to_string()
            })
        );

        let mixed = fixture("mixed");
        assert!(mixed.rust.is_some() && mixed.node.is_some());
        assert_eq!(mixed.deno, Some(Deno { file: "deno.jsonc" }));
        assert_eq!(
            mixed.python.map(|python| python.version_from),
            Some("requires-python".to_string())
        );
        assert_eq!(
            mixed.go,
            Some(Go {
                directive: "go 1.27.0".to_string()
            })
        );
        assert_eq!(mixed.zig, Some(Zig { minimum: None }));
        assert_eq!(
            mixed.elm,
            Some(Elm {
                file: "elm.json",
                version: "0.19.3".to_string()
            })
        );
        assert_eq!(mixed.notes.len(), 1);
    }

    #[test]
    fn reads_elm_version_from_elm_json() {
        let dir = std::env::temp_dir().join(format!("coffee-init-elm-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("elm.json"),
            "{\"elm-version\":\"0.19.1\",\"source-directories\":[\"src\"]}\n",
        )
        .unwrap();
        assert_eq!(
            detect(&dir).unwrap().elm,
            Some(Elm {
                file: "elm.json",
                version: "0.19.1".to_string()
            })
        );

        // fromElmJson needs the field, so init says what to add rather than
        // writing a flake that cannot evaluate.
        fs::write(dir.join("elm.json"), "{\"source-directories\":[]}\n").unwrap();
        let err = detect(&dir).unwrap_err().to_string();
        assert!(err.contains("has no elm-version"), "{err}");

        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn reads_go_mod_as_from_go_mod_would() {
        assert_eq!(
            go_directive("module m\n\ngo 1.27 // comment\ntoolchain default\n").as_deref(),
            Some("go 1.27")
        );
        assert_eq!(
            go_directive("module m\ngo 1.26.0\ntoolchain\tgo1.27.4\n").as_deref(),
            Some("toolchain go1.27.4")
        );
        // A comment that only mentions the directive is not one.
        assert_eq!(go_directive("module m\n// go 1.27\n"), None);
    }

    #[test]
    fn reads_build_zig_zon_as_from_build_zig_zon_would() {
        assert_eq!(
            minimum_zig_version(".{ .minimum_zig_version = \"v0.15.2\" }").as_deref(),
            Some("0.15.2")
        );
        assert_eq!(
            minimum_zig_version(
                ".{\n    .minimum_zig_version = .{ .major = 0, .minor = 12, .patch = 1 },\n}"
            )
            .as_deref(),
            Some("0.12.1")
        );
        assert_eq!(
            minimum_zig_version(".{\n    // .minimum_zig_version = \"0.15.2\",\n}"),
            None
        );
    }

    #[test]
    fn reads_the_version_source_from_package_json_would() {
        let json = |text: &str| serde_json::from_str::<serde_json::Value>(text).unwrap();
        let dev = json(
            r#"{"devEngines":{"runtime":[{"name":"node","version":"24"}]},"engines":{"node":"22"}}"#,
        );
        assert_eq!(
            node_version_from(&dev, Some(".nvmrc")),
            "devEngines.runtime"
        );
        let engines = json(r#"{"engines":{"node":">=22"}}"#);
        assert_eq!(node_version_from(&engines, Some(".nvmrc")), ".nvmrc");
        assert_eq!(node_version_from(&engines, None), "engines.node");
        assert_eq!(node_version_from(&json("{}"), None), "the pinned LTS");
    }

    /// init's text is a trimmed copy of the templates; if one changes, the
    /// other should follow.
    #[test]
    fn shares_its_pieces_with_the_templates() {
        // The templates in templates/ — the user's nix-templates repo — and
        // the generated flakes share the nixpkgs input URL and the
        // coffee input; when one changes, the other should follow.
        let templates = [
            ("rust", include_str!("../../../templates/default/flake.nix")),
            ("node", include_str!("../../../templates/node/flake.nix")),
            (
                "python",
                include_str!("../../../templates/python/flake.nix"),
            ),
            ("go", include_str!("../../../templates/go/flake.nix")),
            ("zig", include_str!("../../../templates/zig/flake.nix")),
            ("deno", include_str!("../../../templates/deno/flake.nix")),
            ("elm", include_str!("../../../templates/elm/flake.nix")),
        ];

        let shared = |flake: &str, template: &str| {
            assert!(template.contains("nixpkgs.url = \"github:nixos/nixpkgs/nixos-unstable\""));
            assert!(flake.contains("nixpkgs.url = \"github:nixos/nixpkgs/nixos-unstable\""));
            assert!(flake.contains("url = \"github:kiyors/coffee\""));
            assert!(flake.contains("inputs.nixpkgs.follows = \"nixpkgs\""));
        };
        for (fixture, template) in templates {
            let flake = render(&detect(&PathBuf::from(FIXTURES).join(fixture)).unwrap());
            shared(&flake, template);
        }
    }

    #[test]
    fn refuses_to_overwrite_without_force() {
        let dir = std::env::temp_dir().join(format!("coffee-init-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("rust-toolchain.toml"),
            "[toolchain]\nchannel = \"stable\"\n",
        )
        .unwrap();
        fs::write(dir.join("flake.nix"), "{ }\n").unwrap();

        let err = run(&dir, false).unwrap_err().to_string();
        assert!(err.contains("pass --force"), "{err}");
        assert_eq!(fs::read_to_string(dir.join("flake.nix")).unwrap(), "{ }\n");

        run(&dir, true).unwrap();
        let written = fs::read_to_string(dir.join("flake.nix")).unwrap();
        assert!(written.contains("coffee.lib.${system}.toolchain"));
        assert!(written.contains("dir = ./.;"));

        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn needs_a_project_file() {
        let dir = std::env::temp_dir().join(format!("coffee-init-empty-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(".nvmrc"), "24\n").unwrap();
        let project = detect(&dir).unwrap();
        assert_eq!(project.node, None);
        assert_eq!(project.notes.len(), 1);
        assert!(run(&dir, false).is_err());
        assert!(!dir.join("flake.nix").exists());
        fs::remove_dir_all(&dir).unwrap();
    }
}
