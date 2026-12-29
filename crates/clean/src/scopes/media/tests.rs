use super::*;
use crate::safety::process::ProcessRecord;
use std::fs;

#[test]
fn media_denylist_exception_only_allows_exact_children() {
    let dir = crate::safety::path::test_helpers::TestDir::new("media-deny");
    let home = std::fs::canonicalize(dir.path()).unwrap();
    let deny = Denylist::for_home(&home);

    let ctx = DenyContext {
        allow_media_contents: true,
        ..DenyContext::default()
    };

    // Allowed: strictly beneath the exact media roots.
    for rel in [
        "Library/Group Containers/group.net.whatsapp.WhatsApp.shared/Message/Media/12345",
        "Downloads/WhatsApp/photo.jpg",
        "Downloads/WhatsApp/Delete/old.png",
        "Downloads/Delete/tmp.pdf",
    ] {
        assert!(
            deny.check(&home.join(rel), ctx).is_none(),
            "expected allowed: {rel}"
        );
    }

    // Without the flag, all of them stay strictly denied.
    for rel in [
        "Library/Group Containers/group.net.whatsapp.WhatsApp.shared/Message/Media/12345",
        "Downloads/WhatsApp/photo.jpg",
        "Downloads/Delete/tmp.pdf",
    ] {
        assert!(
            deny.check(&home.join(rel), DenyContext::default())
                .is_some(),
            "expected denied by default: {rel}"
        );
    }

    // Even with allow_media_contents, roots themselves and siblings stay strictly denied.
    for rel in [
        "Library/Group Containers/group.net.whatsapp.WhatsApp.shared/Message/Media",
        "Library/Group Containers/group.net.whatsapp.WhatsApp.shared/ChatStorage.sqlite",
        "Library/Group Containers/com.other.app/file",
        "Downloads/WhatsApp",
        "Downloads/Delete",
        "Downloads/important.pdf",
    ] {
        assert!(
            deny.check(&home.join(rel), ctx).is_some(),
            "expected still denied: {rel}"
        );
    }
}

#[test]
fn media_scope_preserves_roots_dedups_overlaps_and_respects_whatsapp_guard() {
    super::super::scope_tests::with_home(Scope::Media, |input| {
        let wa_media = input
            .home
            .join("Library/Group Containers/group.net.whatsapp.WhatsApp.shared/Message/Media");
        let dl_wa = input.home.join("Downloads/WhatsApp");
        let dl_wa_del = dl_wa.join("Delete");
        let dl_del = input.home.join("Downloads/Delete");
        fs::create_dir_all(&wa_media).unwrap();
        fs::create_dir_all(&dl_wa_del).unwrap();
        fs::create_dir_all(&dl_del).unwrap();

        fs::write(wa_media.join("clip.mp4"), b"video").unwrap();
        fs::write(dl_wa.join("img.jpg"), b"img").unwrap();
        fs::write(dl_wa_del.join("old.jpg"), b"old").unwrap();
        fs::write(dl_del.join("junk.bin"), b"junk").unwrap();
        // Sibling outside approved roots must never be planned.
        fs::write(input.home.join("Downloads/keep.pdf"), b"keep").unwrap();

        assert!(has_entries(input.home, input.expected_uid));

        // Running WhatsApp blocks Message/Media entries only.
        let busy = ProcessSnapshot::from_records(vec![ProcessRecord {
            pid: 555,
            exe: Some(PathBuf::from(
                "/Applications/WhatsApp.app/Contents/MacOS/WhatsApp",
            )),
            ..Default::default()
        }]);
        let out = discover_with(
            input.home,
            input.expected_uid,
            &input.config.fingerprint,
            input.denylist,
            &input.config.whitelist,
            &busy,
            true,
        )
        .unwrap();
        if cfg!(target_os = "macos") {
            assert!(out.exclusions.iter().any(
                |e| e.reason == ExclusionReason::ActiveProcess && e.path.ends_with("clip.mp4")
            ));
        }
        assert!(out
            .actions
            .iter()
            .any(|a| a.target.full_path().ends_with("img.jpg")));
        assert!(out
            .actions
            .iter()
            .any(|a| a.target.full_path().ends_with("old.jpg")));
        assert!(out
            .actions
            .iter()
            .any(|a| a.target.full_path().ends_with("junk.bin")));
        assert!(!out
            .actions
            .iter()
            .any(|a| a.target.full_path().ends_with("keep.pdf")));

        // Idle WhatsApp allows clip.mp4 on macOS too, and roots themselves are never targeted.
        let idle = ProcessSnapshot::from_records(Vec::new());
        let out_idle = discover_with(
            input.home,
            input.expected_uid,
            &input.config.fingerprint,
            input.denylist,
            &input.config.whitelist,
            &idle,
            true,
        )
        .unwrap();
        if cfg!(target_os = "macos") {
            assert!(out_idle
                .actions
                .iter()
                .any(|a| a.target.full_path().ends_with("clip.mp4")));
        }
        for a in &out_idle.actions {
            let p = a.target.full_path();
            assert!(p != wa_media && p != dl_wa && p != dl_wa_del && p != dl_del);
        }
    });
}
