use super::Workspace;
use crate::app_menus::{self, NewDocument};
use gpui_kit::{
    AnyWindowHandle, AppContext, Entity, TestAppContext, WindowOptions,
    component::input::{Replace, Search, Undo},
    init, open_window,
};

fn workspace(cx: &mut TestAppContext, source: &str) -> (AnyWindowHandle, Entity<Workspace>) {
    let result = cx.update(|cx| {
        init(cx);
        app_menus::bind_keys(cx);
        open_window(WindowOptions::default(), cx, |window, cx| {
            cx.new(|cx| {
                let mut view = Workspace::new(window, cx);
                view.buffers[0].document.saved_source = source.into();
                view.buffers[0]
                    .editor
                    .update(cx, |editor, cx| editor.set_value(source, window, cx));
                view
            })
        })
        .unwrap()
    });
    cx.run_until_parked();
    result
}

#[gpui_kit::test]
fn built_in_find_and_replace_open_from_shortcuts_and_menu_actions(cx: &mut TestAppContext) {
    let (handle, view) = workspace(cx, "clip = 1");
    let find = if cfg!(target_os = "macos") {
        "cmd-f"
    } else {
        "ctrl-f"
    };
    cx.simulate_keystrokes(handle, find);
    cx.run_until_parked();
    cx.update(|cx| {
        let session = view.read(cx).buffers[0].editor.read(cx).search_session();
        assert!(session.open);
        assert!(!session.replace_mode);
    });
    handle
        .update(cx, |_, window, cx| {
            view.read(cx).buffers[0]
                .editor
                .clone()
                .update(cx, |editor, cx| {
                    editor.close_search(cx);
                    editor.focus(window, cx);
                })
        })
        .unwrap();
    let replace = if cfg!(target_os = "macos") {
        "cmd-alt-f"
    } else {
        "ctrl-h"
    };
    cx.simulate_keystrokes(handle, replace);
    cx.run_until_parked();
    cx.update(|cx| {
        assert!(
            view.read(cx).buffers[0]
                .editor
                .read(cx)
                .search_session()
                .replace_mode
        )
    });
    handle
        .update(cx, |_, window, cx| {
            view.read(cx).buffers[0]
                .editor
                .clone()
                .update(cx, |editor, cx| {
                    editor.close_search(cx);
                    editor.focus(window, cx);
                })
        })
        .unwrap();
    cx.dispatch_action(handle, Search);
    cx.run_until_parked();
    cx.update(|cx| {
        assert!(
            view.read(cx).buffers[0]
                .editor
                .read(cx)
                .search_session()
                .open
        )
    });
    cx.dispatch_action(handle, Replace);
    cx.run_until_parked();
    cx.update(|cx| {
        assert!(
            view.read(cx).buffers[0]
                .editor
                .read(cx)
                .search_session()
                .replace_mode
        )
    });
}

#[gpui_kit::test]
fn built_in_replace_all_preserves_unicode_and_undo_restores_clean_baseline(
    cx: &mut TestAppContext,
) {
    let source = "clip = '😀 café'\nclip.set_output()\n";
    let (handle, view) = workspace(cx, source);
    handle
        .update(cx, |_, window, cx| {
            view.read(cx).buffers[0]
                .editor
                .clone()
                .update(cx, |editor, cx| {
                    editor.set_search_query("clip", false, cx);
                    assert_eq!(editor.search_session().matcher.matched_ranges().len(), 2);
                    assert_eq!(editor.replace_all_search_matches("video", window, cx), 2);
                })
        })
        .unwrap();
    cx.run_until_parked();
    cx.update(|cx| {
        let this = view.read(cx);
        assert_eq!(
            this.source(0, cx),
            "video = '😀 café'\nvideo.set_output()\n"
        );
        assert!(this.dirty(0, cx));
        assert!(!this.buffers[0].initial_placeholder);
    });
    handle
        .update(cx, |_, window, cx| {
            view.read(cx).buffers[0]
                .editor
                .clone()
                .update(cx, |editor, cx| {
                    editor.close_search(cx);
                    editor.focus(window, cx);
                })
        })
        .unwrap();
    cx.dispatch_action(handle, Undo);
    cx.run_until_parked();
    cx.update(|cx| {
        assert_eq!(view.read(cx).source(0, cx), source);
        assert!(!view.read(cx).dirty(0, cx));
    });
}

#[gpui_kit::test]
fn built_in_search_is_per_document_and_case_navigation_wraps(cx: &mut TestAppContext) {
    let (handle, view) = workspace(cx, "α clip CLIP");
    handle
        .update(cx, |_, window, cx| {
            view.update(cx, |this, cx| {
                this.buffers[0].editor.update(cx, |editor, cx| {
                    editor.set_search_query("clip", false, cx);
                    assert_eq!(editor.search_session().matcher.matched_ranges().len(), 1);
                    editor.set_search_query("clip", true, cx);
                    assert_eq!(editor.search_session().matcher.matched_ranges().len(), 2);
                    let first = editor.next_search_match(cx).unwrap();
                    let second = editor.next_search_match(cx).unwrap();
                    assert_ne!(first, second);
                    assert_eq!(editor.next_search_match(cx), Some(first));
                });
                this.new_document(&NewDocument, window, cx);
                assert!(!this.buffers[1].editor.read(cx).search_session().open);
                assert!(
                    this.buffers[1]
                        .editor
                        .read(cx)
                        .search_session()
                        .query
                        .is_empty()
                );
                assert_eq!(
                    this.buffers[0].editor.read(cx).search_session().query,
                    "clip"
                );
            })
        })
        .unwrap();
}

#[gpui_kit::test]
fn preview_uses_primary_r_in_editor_and_find_panel_and_not_f5(cx: &mut TestAppContext) {
    // Invalid Python reaches Preview's syntax guard without loading a runtime
    // or executing user code, so this remains safe on CI.
    let (handle, view) = workspace(cx, "if");
    let preview = if cfg!(target_os = "macos") {
        "cmd-r"
    } else {
        "ctrl-r"
    };
    cx.simulate_keystrokes(handle, preview);
    cx.run_until_parked();
    cx.update(|cx| {
        assert!(
            view.read(cx)
                .error
                .as_ref()
                .unwrap()
                .contains("Fix Python syntax")
        )
    });
    view.update(cx, |this, _| this.error = None);
    cx.dispatch_action(handle, Search);
    cx.run_until_parked();
    cx.simulate_keystrokes(handle, preview);
    cx.run_until_parked();
    cx.update(|cx| {
        assert!(
            view.read(cx)
                .error
                .as_ref()
                .unwrap()
                .contains("Fix Python syntax")
        )
    });
    view.update(cx, |this, _| this.error = None);
    cx.simulate_keystrokes(handle, "f5");
    cx.run_until_parked();
    cx.update(|cx| assert!(view.read(cx).error.is_none()));
}
