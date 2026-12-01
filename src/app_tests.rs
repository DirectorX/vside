use super::{DocumentHost, document_window, existing_document_window, open_recent_command};
use gpui_kit::TestAppContext;

#[test]
fn application_icon_catalog_contains_toolbar_and_preview_icons() {
    use gpui_kit::{
        AssetSource,
        assets::{AllAssets, IconName},
    };
    for icon in [
        IconName::Plus,
        IconName::FolderOpen,
        IconName::Save,
        IconName::X,
        IconName::Circle,
        IconName::CircleCheck,
        IconName::CircleAlert,
        IconName::Camera,
        IconName::Crop,
        IconName::ClipboardPaste,
        IconName::RotateCcw,
        IconName::ChevronLeft,
        IconName::ChevronRight,
        IconName::List,
        IconName::Pause,
        IconName::Play,
        IconName::SkipBack,
        IconName::SkipForward,
    ] {
        let bytes = AllAssets
            .load(&icon.path())
            .unwrap()
            .expect("Application icon must be embedded");
        assert!(std::str::from_utf8(&bytes).unwrap().contains("<svg"));
    }
}

#[gpui_kit::test]
fn document_host_reopens_after_last_window_closes(cx: &mut TestAppContext) {
    let host = DocumentHost::default();
    let (old, view) = cx.update(|cx| {
        gpui_kit::init(cx);
        document_window(&host, cx)
    });
    old.update(cx, |_, window, _| window.remove_window())
        .unwrap();
    cx.run_until_parked();
    let (new, _) = cx.update(|cx| document_window(&host, cx));
    assert_ne!(old, new);
    assert!(cx.windows().contains(&new));
    // A retained entity must not cause reuse of its already closed window.
    drop(view);
}

#[cfg(unix)]
#[gpui_kit::test]
fn recent_open_without_a_window_reads_in_background_and_refuses_pipes(cx: &mut TestAppContext) {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().canonicalize().unwrap();
    let pipe = root.join("pipe.vpy");
    assert!(
        std::process::Command::new("mkfifo")
            .arg(&pipe)
            .status()
            .unwrap()
            .success()
    );
    let host = DocumentHost::default();
    cx.update(|cx| {
        gpui_kit::init(cx);
        open_recent_command(&host, pipe.clone(), cx);
    });
    cx.run_until_parked();
    // Refused without blocking, and no document window was created for it.
    cx.update(|cx| assert!(existing_document_window(&host, cx).is_none()));

    let script = root.join("recent.vpy");
    std::fs::write(&script, "clip = 1\n").unwrap();
    cx.update(|cx| open_recent_command(&host, script.clone(), cx));
    cx.run_until_parked();
    cx.update(|cx| {
        let (_, workspace) = existing_document_window(&host, cx).unwrap();
        let documents = workspace.read(cx).document_paths();
        assert_eq!(documents, vec![script.clone()]);
    });
}
