use super::{
    ToggleDoviCore, ToggleDoviPlayback, ToggleNativeEdr, TogglePlaybackCatchUp,
    TogglePreviewDisplayMode, TogglePreviewPlayback, app_menus,
};
use gpui_kit::MenuItem;

#[test]
fn application_menu_exposes_settings() {
    let menu = app_menus(&[])
        .into_iter()
        .find(|menu| menu.name.as_ref() == "vside")
        .unwrap();
    assert!(menu.items.iter().any(|item| matches!(item,
        MenuItem::Action { name, action, .. }
            if name.as_ref() == "Settings…" && action.as_any().is::<super::OpenSettings>()
    )));
}
#[test]
fn open_recent_menu_keeps_order_and_disambiguates_duplicate_names() {
    use std::path::PathBuf;
    let paths = ["/first/file.vpy", "/second/file.vpy", "/other/unique.vpy"].map(PathBuf::from);
    let menus = app_menus(&paths);
    let file = menus
        .iter()
        .find(|menu| menu.name.as_ref() == "File")
        .unwrap();
    let recent = file
        .items
        .iter()
        .find_map(|item| match item {
            MenuItem::Submenu(menu) if menu.name.as_ref() == "Open Recent" => Some(menu),
            _ => None,
        })
        .unwrap();
    for (item, (path, expected_label)) in recent.items.iter().zip(paths.iter().zip([
        "/first/file.vpy",
        "/second/file.vpy",
        "unique.vpy",
    ])) {
        let MenuItem::Action {
            name,
            action,
            disabled,
            ..
        } = item
        else {
            panic!("Expected recent script action")
        };
        assert_eq!(name.as_ref(), expected_label);
        assert!(!disabled);
        assert_eq!(
            &action
                .as_any()
                .downcast_ref::<super::OpenRecent>()
                .unwrap()
                .0,
            path
        );
    }
    assert!(
        matches!(recent.items.last(), Some(MenuItem::Action { name, disabled: false, .. }) if name.as_ref() == "Clear Menu")
    );
}

#[test]
fn native_script_menu_keeps_common_actions_without_manual_dv_setup() {
    let menu = app_menus(&[])
        .into_iter()
        .find(|m| m.name.as_ref() == "Script")
        .unwrap();
    let actions: Vec<_> = menu
        .items
        .iter()
        .filter_map(|item| match item {
            MenuItem::Action { name, action, .. } => Some((name.as_ref(), action.as_ref())),
            _ => None,
        })
        .collect();
    assert_eq!(actions[0].0, "Preview / Refresh");
    assert!(
        actions
            .iter()
            .any(|(_, a)| a.as_any().is::<TogglePreviewPlayback>())
    );
    assert!(
        actions
            .iter()
            .any(|(_, a)| a.as_any().is::<TogglePlaybackCatchUp>())
    );
    assert!(
        actions
            .iter()
            .any(|(_, a)| a.as_any().is::<TogglePreviewDisplayMode>())
    );
    assert_eq!(
        actions
            .iter()
            .any(|(_, a)| a.as_any().is::<ToggleNativeEdr>()),
        cfg!(target_os = "macos")
    );
    assert!(
        !actions.iter().any(
            |(_, a)| a.as_any().is::<ToggleDoviCore>() || a.as_any().is::<ToggleDoviPlayback>()
        )
    );
    assert!(
        !actions
            .iter()
            .any(|(label, _)| label.to_ascii_lowercase().contains("experimental"))
    );
}
