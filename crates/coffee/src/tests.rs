use super::*;
use anyhow::anyhow;

#[test]
fn errors_get_one_prefix_and_keep_their_chain() {
    assert_eq!(
        format_error(&anyhow!("no python3 is on PATH")),
        "coffee: no python3 is on PATH"
    );
    assert_eq!(
        format_error(&anyhow!("no such file").context("failed to read flake.nix")),
        "coffee: failed to read flake.nix: no such file"
    );
}

#[test]
fn an_existing_prefix_is_not_doubled() {
    assert_eq!(
        format_error(&anyhow!("coffee: refresh data/node/release-keys.asc")),
        "coffee: refresh data/node/release-keys.asc"
    );
}

#[test]
fn the_command_definition_is_internally_consistent() {
    use clap::CommandFactory;
    Cli::command().debug_assert();
}

#[cfg(feature = "maint")]
#[test]
fn maintenance_subcommands_parse_with_aliases() {
    for argv in [
        vec!["coffee", "reap-zombies"],
        vec!["coffee", "clean"],
        vec!["coffee", "clean", "caches", "tmp", "--dry-run"],
        vec![
            "coffee",
            "clean",
            "nix",
            "--keep",
            "3",
            "--keep-since",
            "7d",
        ],
        vec![
            "coffee",
            "clean",
            "external",
            "--path",
            "/Volumes/Backup",
            "--dry-run",
        ],
        vec!["coffee", "clean", "whitelist", "list"],
        vec![
            "coffee",
            "clean",
            "whitelist",
            "add",
            "~/Library/Caches/JetBrains*",
        ],
        vec![
            "coffee",
            "clean",
            "whitelist",
            "remove",
            "~/Library/Caches/JetBrains*",
        ],
        vec!["coffee", "system-cleanup"],
        vec!["coffee", "system-cleanup", "--deep", "--all"],
        vec!["coffee", "clean-tmp"],
        vec!["coffee", "clean-clutter"],
        vec!["coffee", "clean-files"],
        vec!["coffee", "space", "/tmp", "--top", "5"],
        vec!["coffee", "up", "zuse", "-y", "--dry-run"],
        #[cfg(feature = "net")]
        vec!["coffee", "up", "--pins"],
        #[cfg(feature = "net")]
        vec!["coffee", "up", "--pins", "node", "--check"],
        vec!["coffee", "generate-completion", "zsh"],
        vec!["coffee", "doctor", "--toolchains"],
        vec!["coffee", "doctor", "toolchains"],
        vec!["coffee", "doctor", "--system", "--strict"],
        vec!["coffee", "doctor", "system", "--strict"],
        vec!["coffee", "doctor", "system", "--reap-candidates"],
        vec!["coffee", "doctor", "--reap-candidates"],
        vec!["coffee", "purge", "roots", "list"],
        vec!["coffee", "purge", "--target", "target", "-n"],
        vec![
            "coffee",
            "clean",
            "external",
            "--path",
            "/Volumes/Backup",
            "-n",
        ],
        vec!["coffee", "clean", "trash", "-n"],
        vec!["coffee", "uninstall", "--list"],
        vec!["coffee", "uninstall", "Google Chrome", "--dry-run"],
        vec![
            "coffee",
            "uninstall",
            "--with-data",
            "--yes",
            "--",
            "-weird.app",
        ],
        vec![
            "coffee",
            "uninstall",
            "--keep-data",
            "--permanent",
            "com.example.App",
        ],
    ] {
        assert!(
            Cli::try_parse_from(&argv).is_ok(),
            "failed to parse {argv:?}"
        );
    }

    // Legacy visible `system-cleanup` must no longer appear in rendered help.
    let help = Cli::command().render_help().to_string();
    assert!(help.contains("  clean "));
    assert!(!help.contains("  system-cleanup "));
    assert!(!help.contains("  clean-tmp "));
    assert!(!help.contains("  clean-clutter "));
}
