use crate::{
    app_menus::{self, NewDocument, PreviewDocument},
    editor::workspace::Workspace,
    preview::Preview,
};
use gpui_kit::{
    AnyWindowHandle, AppContext, Entity, Focusable, TestAppContext, WindowOptions, init,
    open_window,
};

fn opened(
    cx: &mut TestAppContext,
) -> (
    AnyWindowHandle,
    Entity<Workspace>,
    AnyWindowHandle,
    Entity<Preview>,
) {
    let result = cx.update(|cx| {
        init(cx);
        app_menus::bind_keys(cx);
        let (editor_handle, editor) = open_window(WindowOptions::default(), cx, |window, cx| {
            cx.new(|cx| Workspace::new(window, cx))
        })
        .unwrap();
        let (preview_handle, preview) = open_window(WindowOptions::default(), cx, |window, cx| {
            cx.new(|cx| Preview::fixture(window, cx))
        })
        .unwrap();
        editor_handle
            .update(cx, |_, window, cx| {
                editor.update(cx, |this, cx| {
                    let owner = this.current_id();
                    this.connect_preview(owner, preview_handle, &preview, window, cx);
                    this.buffers[0]
                        .editor
                        .update(cx, |editor, cx| editor.set_value("if", window, cx));
                    this.new_document(&NewDocument, window, cx);
                    this.buffers[1]
                        .editor
                        .update(cx, |editor, cx| editor.set_value("for", window, cx));
                    for buffer in &mut this.buffers {
                        buffer.diagnostics.clear();
                    }
                })
            })
            .unwrap();
        preview_handle
            .update(cx, |_, window, cx| {
                preview.read(cx).focus_handle(cx).focus(window, cx)
            })
            .unwrap();
        let fallback = editor.clone();
        cx.on_action(move |_: &PreviewDocument, cx: &mut gpui_kit::App| {
            _ = editor_handle.update(cx, |_, window, cx| {
                fallback.update(cx, |this, cx| this.preview(&PreviewDocument, window, cx))
            });
        });
        (editor_handle, editor, preview_handle, preview)
    });
    cx.run_until_parked();
    result
}

#[gpui_kit::test]
fn runtime_error_jump_uses_owning_tab_and_rejects_stale_source(cx: &mut TestAppContext) {
    use crate::preview::GoToScriptError;

    let (handle, editor, _, preview) = opened(cx);
    let snapshot = handle
        .update(cx, |_, window, cx| {
            editor.update(cx, |this, cx| {
                this.buffers[0].editor.update(cx, |input, cx| {
                    input.set_value("label = 'é'\nraise RuntimeError()\n", window, cx);
                });
                std::sync::Arc::new(this.preview_snapshot(0, cx))
            })
        })
        .unwrap();
    cx.update(|cx| {
        preview.update(cx, |_, cx| {
            cx.emit(GoToScriptError {
                snapshot: snapshot.clone(),
                line: 2,
            })
        })
    });
    cx.run_until_parked();
    handle
        .update(cx, |_, window, cx| {
            editor.update(cx, |this, cx| {
                assert_eq!(this.active, 0);
                let offset = "label = 'é'\n".len();
                assert_eq!(
                    this.buffers[0].editor.read(cx).selected_range(),
                    offset..offset
                );
                this.buffers[0].editor.update(cx, |input, cx| {
                    input.set_value("edited = True\n", window, cx)
                });
                this.activate(1, window, cx);
            });
        })
        .unwrap();
    cx.update(|cx| preview.update(cx, |_, cx| cx.emit(GoToScriptError { snapshot, line: 2 })));
    cx.run_until_parked();
    cx.update(|cx| assert_eq!(editor.read(cx).active, 1));
}

#[gpui_kit::test]
fn preview_refresh_shortcut_targets_owner_not_active_tab(cx: &mut TestAppContext) {
    let (_editor_handle, editor, preview_handle, _preview) = opened(cx);
    cx.simulate_keystrokes(
        preview_handle,
        if cfg!(target_os = "macos") {
            "cmd-r"
        } else {
            "ctrl-r"
        },
    );
    cx.run_until_parked();
    cx.update(|cx| {
        let this = editor.read(cx);
        assert_eq!(this.active, 1);
        assert!(!this.buffers[0].diagnostics.is_empty());
        assert!(this.buffers[1].diagnostics.is_empty());
        assert!(this.error.as_ref().unwrap().contains("Untitled-1.vpy"));
    });
}

#[gpui_kit::test]
fn edits_undo_and_save_as_update_preview_source_identity(cx: &mut TestAppContext) {
    use gpui_kit::{EntityInputHandler, component::input::Undo};
    let (handle, editor, _preview_handle, preview) = opened(cx);
    handle
        .update(cx, |_, window, cx| {
            editor.update(cx, |this, cx| {
                this.activate(0, window, cx);
                this.buffers[0].editor.update(cx, |editor, cx| {
                    editor.set_selected_range(0..0, cx);
                    editor.replace_text_in_range(Some(0..2), "if x", window, cx);
                    editor.set_selected_range(4..4, cx);
                });
            })
        })
        .unwrap();
    cx.run_until_parked();
    cx.update(|cx| assert_eq!(preview.read(cx).fixture_source().unwrap().source, "if x"));
    cx.dispatch_action(handle, Undo);
    cx.run_until_parked();
    cx.update(|cx| assert_eq!(preview.read(cx).fixture_source().unwrap().source, "if"));
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("renamed.vpy");
    handle
        .update(cx, |_, window, cx| {
            editor.update(cx, |this, cx| {
                this.write(this.current_id(), path.clone(), window, cx);
            })
        })
        .unwrap();
    cx.run_until_parked();
    cx.update(|cx| {
        assert_eq!(
            preview.read(cx).fixture_source().unwrap().path,
            path.canonicalize().unwrap()
        );
        assert_eq!(preview.read(cx).fixture_source().unwrap().source, "if");
    });
}

#[gpui_kit::test]
fn automatic_disk_reload_updates_preview_source_without_evaluation(cx: &mut TestAppContext) {
    let (handle, editor, _preview_handle, preview) = opened(cx);
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("external.vpy");
    std::fs::write(&path, "old = 1").unwrap();
    handle
        .update(cx, |_, window, cx| {
            editor.update(cx, |this, cx| {
                this.buffers[0]
                    .document
                    .did_save(path.clone(), "old = 1".into());
                this.buffers[0]
                    .editor
                    .update(cx, |editor, cx| editor.set_value("old = 1", window, cx));
                this.notify_preview_source(this.buffers[0].document.id, cx);
            })
        })
        .unwrap();
    std::fs::write(&path, "new = 2").unwrap();
    handle
        .update(cx, |_, window, cx| {
            editor.update(cx, |this, cx| this.check_disk(window, cx))
        })
        .unwrap();
    cx.run_until_parked();
    cx.update(|cx| assert_eq!(preview.read(cx).fixture_source().unwrap().source, "new = 2"));
}

#[gpui_kit::test]
fn detached_preview_never_refreshes_another_document_or_recreates_owner(cx: &mut TestAppContext) {
    let (editor_handle, editor, preview_handle, _preview) = opened(cx);
    editor_handle
        .update(cx, |_, _, cx| {
            editor.update(cx, |this, _| {
                this.buffers.remove(0); // Drop both owning subscriptions, retain test window.
                this.active = 0;
            })
        })
        .unwrap();
    cx.simulate_keystrokes(
        preview_handle,
        if cfg!(target_os = "macos") {
            "cmd-r"
        } else {
            "ctrl-r"
        },
    );
    cx.run_until_parked();
    cx.update(|cx| {
        let this = editor.read(cx);
        assert_eq!(this.buffers.len(), 1);
        assert!(this.buffers[0].diagnostics.is_empty());
        assert!(this.error.is_none());
    });
}

#[gpui_kit::test]
fn preview_evaluates_symlinked_scripts_at_their_opened_path(cx: &mut TestAppContext) {
    let (handle, view) = cx.update(|cx| {
        init(cx);
        open_window(WindowOptions::default(), cx, |window, cx| {
            cx.new(|cx| Workspace::new(window, cx))
        })
        .unwrap()
    });
    handle
        .update(cx, |_, _, cx| {
            view.update(cx, |this, cx| {
                let document = &mut this.buffers[0].document;
                document.path = Some("/real/target.vpy".into());
                document.alias = Some("/work/link.vpy".into());
                assert_eq!(
                    this.preview_snapshot(0, cx).path,
                    std::path::PathBuf::from("/work/link.vpy")
                );
            })
        })
        .unwrap();
}
