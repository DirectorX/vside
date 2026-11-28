use gpui_kit::{component::input, *};
#[cfg(test)]
mod tests;

actions!(
    vside,
    [
        Quit,
        About,
        OpenSettings,
        ToggleComment,
        DuplicateLines,
        MoveLinesUp,
        MoveLinesDown,
        DeleteLines,
        GoToLine,
        GoToSymbol,
        IncreaseEditorFont,
        DecreaseEditorFont,
        ResetEditorZoom,
        ToggleWordWrap,
        NewDocument,
        OpenDocument,
        ClearRecent,
        SaveDocument,
        SaveAllDocuments,
        SaveDocumentAs,
        CloseDocument,
        ReopenClosedTab,
        SwitchTab,
        NextDocument,
        PreviousDocument,
        PreviewDocument,
        ToggleDoviCore,
        TogglePreviewDisplayMode,
        ToggleNativeEdr,
        ToggleDoviPlayback,
        TogglePreviewPlayback,
        TogglePlaybackCatchUp
    ]
);

pub fn bind_keys(cx: &mut App) {
    macro_rules! primary {
        ($key:literal) => {
            if cfg!(target_os = "macos") {
                concat!("cmd-", $key)
            } else {
                concat!("ctrl-", $key)
            }
        };
    }
    cx.bind_keys([
        KeyBinding::new(primary!("n"), NewDocument, None),
        KeyBinding::new(primary!("o"), OpenDocument, None),
        KeyBinding::new(primary!("s"), SaveDocument, None),
        KeyBinding::new(primary!("alt-s"), SaveAllDocuments, None),
        KeyBinding::new(primary!("shift-s"), SaveDocumentAs, None),
        KeyBinding::new(primary!("w"), CloseDocument, None),
        KeyBinding::new(primary!("shift-t"), ReopenClosedTab, None),
        KeyBinding::new(primary!("q"), Quit, None),
        KeyBinding::new(primary!(","), OpenSettings, None),
        KeyBinding::new(primary!("/"), ToggleComment, Some("Workspace")),
        KeyBinding::new(primary!("shift-d"), DuplicateLines, Some("Workspace")),
        KeyBinding::new("alt-up", MoveLinesUp, Some("Workspace")),
        KeyBinding::new("alt-down", MoveLinesDown, Some("Workspace")),
        KeyBinding::new(primary!("shift-k"), DeleteLines, Some("Workspace")),
        KeyBinding::new(primary!("l"), GoToLine, Some("Workspace")),
        KeyBinding::new(primary!("shift-o"), GoToSymbol, Some("Workspace")),
        KeyBinding::new(primary!("="), IncreaseEditorFont, Some("Workspace")),
        KeyBinding::new(primary!("+"), IncreaseEditorFont, Some("Workspace")),
        KeyBinding::new(primary!("shift-="), IncreaseEditorFont, Some("Workspace")),
        KeyBinding::new(primary!("-"), DecreaseEditorFont, Some("Workspace")),
        KeyBinding::new(primary!("0"), ResetEditorZoom, Some("Workspace")),
        KeyBinding::new("alt-z", ToggleWordWrap, Some("Workspace")),
        KeyBinding::new(primary!("p"), SwitchTab, Some("Workspace")),
        KeyBinding::new("ctrl-tab", NextDocument, None),
        KeyBinding::new("ctrl-shift-tab", PreviousDocument, None),
        KeyBinding::new(primary!("r"), PreviewDocument, None),
        #[cfg(target_os = "macos")]
        KeyBinding::new("cmd-alt-f", input::Replace, Some("Input")),
    ]);
}

#[derive(Clone, PartialEq, Action)]
#[action(namespace = vside, no_json)]
pub struct OpenRecent(pub std::path::PathBuf);

#[cfg(target_os = "linux")]
struct LinuxMenuChanged;
#[cfg(target_os = "linux")]
impl gpui_kit::Global for LinuxMenuChanged {}

pub(crate) fn refresh_app_menus(cx: &mut App) {
    let menus = app_menus(crate::recent::paths(cx));
    #[cfg(target_os = "linux")]
    {
        let in_window = app_menus(crate::recent::paths(cx))
            .into_iter()
            .map(Menu::owned)
            .collect();
        gpui_kit::base::GlobalState::global_mut(cx).set_app_menus(in_window);
        cx.set_global(LinuxMenuChanged);
    }
    cx.set_menus(menus);
}

#[cfg(target_os = "linux")]
pub(crate) fn linux_menu_bar(
    cx: &mut App,
) -> gpui_kit::Entity<gpui_kit::component::menu::AppMenuBar> {
    let menu = gpui_kit::component::menu::AppMenuBar::new(cx);
    menu.update(cx, |_, cx| {
        cx.observe_global::<LinuxMenuChanged>(|menu, cx| menu.reload(cx))
            .detach();
    });
    menu
}

pub fn app_menus(recent: &[std::path::PathBuf]) -> Vec<Menu> {
    let mut recent_items: Vec<_> = recent
        .iter()
        .map(|path| {
            let name = path.file_name().unwrap_or(path.as_os_str());
            let label = if recent
                .iter()
                .filter(|p| p.file_name() == Some(name))
                .count()
                > 1
            {
                path.display().to_string()
            } else {
                name.to_string_lossy().into_owned()
            };
            MenuItem::action(label, OpenRecent(path.clone()))
        })
        .collect();
    if recent_items.is_empty() {
        recent_items.push(MenuItem::action("No Recent Scripts", ClearRecent).disabled(true));
    }
    recent_items.push(MenuItem::separator());
    recent_items.push(MenuItem::action("Clear Menu", ClearRecent).disabled(recent.is_empty()));
    vec![
        Menu {
            name: "vside".into(),
            items: vec![
                MenuItem::action("About vside", About),
                MenuItem::separator(),
                MenuItem::action("Settings…", OpenSettings),
                MenuItem::separator(),
                MenuItem::action("Quit vside", Quit),
            ],
            disabled: false,
        },
        Menu {
            name: "File".into(),
            disabled: false,
            items: vec![
                MenuItem::action("New", NewDocument),
                MenuItem::action("Open…", OpenDocument),
                MenuItem::submenu(Menu {
                    name: "Open Recent".into(),
                    items: recent_items,
                    disabled: false,
                }),
                MenuItem::separator(),
                MenuItem::action("Save", SaveDocument),
                MenuItem::action("Save All", SaveAllDocuments),
                MenuItem::action("Save As…", SaveDocumentAs),
                MenuItem::separator(),
                MenuItem::action("Close Tab", CloseDocument),
                MenuItem::action("Reopen Closed Tab", ReopenClosedTab),
            ],
        },
        Menu {
            name: "Edit".into(),
            disabled: false,
            items: vec![
                MenuItem::os_action("Undo", input::Undo, OsAction::Undo),
                MenuItem::os_action("Redo", input::Redo, OsAction::Redo),
                MenuItem::separator(),
                MenuItem::os_action("Cut", input::Cut, OsAction::Cut),
                MenuItem::os_action("Copy", input::Copy, OsAction::Copy),
                MenuItem::os_action("Paste", input::Paste, OsAction::Paste),
                MenuItem::separator(),
                MenuItem::action("Toggle Line Comment", ToggleComment),
                MenuItem::action("Duplicate Lines", DuplicateLines),
                MenuItem::action("Move Lines Up", MoveLinesUp),
                MenuItem::action("Move Lines Down", MoveLinesDown),
                MenuItem::action("Delete Lines", DeleteLines),
                MenuItem::separator(),
                MenuItem::action("Go to Line…", GoToLine),
                MenuItem::action("Go to Symbol…", GoToSymbol),
                MenuItem::separator(),
                MenuItem::action("Increase Editor Font Size", IncreaseEditorFont),
                MenuItem::action("Decrease Editor Font Size", DecreaseEditorFont),
                MenuItem::action("Reset Editor Zoom", ResetEditorZoom),
                MenuItem::action("Toggle Word Wrap", ToggleWordWrap),
                MenuItem::separator(),
                MenuItem::action("Find…", input::Search),
                MenuItem::action("Find and Replace…", input::Replace),
            ],
        },
        Menu {
            name: "Script".into(),
            disabled: false,
            items: vec![
                MenuItem::action("Preview / Refresh", PreviewDocument),
                MenuItem::action("Play / Pause Preview", TogglePreviewPlayback),
                MenuItem::action(
                    "Playback Cadence (Every Frame / Catch Up)",
                    TogglePlaybackCatchUp,
                ),
                MenuItem::separator(),
                MenuItem::action("Auto / Diagnostic", TogglePreviewDisplayMode),
                #[cfg(target_os = "macos")]
                MenuItem::action("Native HDR", ToggleNativeEdr),
            ],
        },
        Menu {
            name: "Window".into(),
            disabled: false,
            items: vec![
                MenuItem::action("Switch Tab…", SwitchTab),
                MenuItem::action("Next Tab", NextDocument),
                MenuItem::action("Previous Tab", PreviousDocument),
            ],
        },
    ]
}
