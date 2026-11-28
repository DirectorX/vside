use super::{DocumentHost, document_window};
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
