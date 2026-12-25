use super::*;
use crate::safety::process::ProcessRecord;
use std::fs;

#[test]
fn absent_known_app_only_and_unknown_owners_never_selected() {
    super::super::scope_tests::with_home(Scope::Orphans, |mut input| {
        let cache = input.home.join("Library/Caches");
        for id in [
            "com.openai.codex",
            "dev.zed.Zed",
            "com.apple.Safari",
            "com.unknown.app",
            "org.videolan.vlc",
        ] {
            fs::create_dir_all(cache.join(id)).unwrap();
        }
        let inv = AppInventory::from_apps(vec![], vec![], false, vec![]);
        let snap = ProcessSnapshot::from_records(vec![]);
        let discover = |ctx: &PlanBuildInput<'_>, inv: &AppInventory, snap: &ProcessSnapshot| {
            discover_with(ctx.home, ctx, snap, inv).unwrap()
        };
        let out = discover(&input, &inv, &snap);
        assert_eq!(out.actions.len(), 1);
        assert_eq!(
            out.actions[0].target.full_path(),
            cache.join("org.videolan.vlc")
        );
        assert_eq!(out.actions[0].sink, Sink::Trash);
        assert_eq!(out.exclusions.len(), 4);
        input.permanent = true;
        assert_eq!(
            discover(&input, &inv, &snap).actions[0].sink,
            Sink::DirectDelete
        );
        let incomplete = AppInventory::from_apps(vec![], vec![], true, vec![]);
        assert!(discover(&input, &incomplete, &snap).actions.is_empty());
        let running = ProcessSnapshot::from_records(vec![ProcessRecord {
            pid: 42,
            exe: Some("/bin/VLC".into()),
            ..Default::default()
        }]);
        assert!(discover(&input, &inv, &running).actions.is_empty());
        fs::create_dir_all(input.home.join(".nix-profile/bin")).unwrap();
        fs::write(input.home.join(".nix-profile/bin/vlc"), "").unwrap();
        assert!(discover(&input, &inv, &snap).actions.is_empty());
    });
}
