use super::{CloseGoal, Workspace, default_directory};
use crate::app_menus::{NewDocument, PreviousDocument, SaveDocumentAs};
use gpui_kit::{
    AnyWindowHandle, AppContext, Entity, MouseButton, MouseDownEvent, MouseUpEvent, PlatformInput,
    TestAppContext, WindowOptions, init, open_window, point, px, test::TestWindowExt,
};

fn workspace(cx: &mut TestAppContext) -> (AnyWindowHandle, Entity<Workspace>) {
    cx.update(|cx| {
        init(cx);
        open_window(WindowOptions::default(), cx, |window, cx| {
            cx.new(|cx| Workspace::new(window, cx))
        })
        .unwrap()
    })
}

fn open_files(
    handle: AnyWindowHandle,
    view: &Entity<Workspace>,
    paths: Vec<std::path::PathBuf>,
    cx: &mut TestAppContext,
) {
    handle
        .update(cx, |_, window, cx| {
            view.update(cx, |this, cx| this.open_paths(paths, window, cx));
        })
        .unwrap();
    cx.run_until_parked();
}

#[gpui_kit::test]
fn background_opens_preserve_typing_and_request_order(cx: &mut TestAppContext) {
    let directory = tempfile::tempdir().unwrap();
    let first = directory.path().join("first.vpy");
    let second = directory.path().join("second.vpy");
    std::fs::write(&first, "first = 1").unwrap();
    std::fs::write(&second, "second = 2").unwrap();
    let (handle, view) = workspace(cx);
    handle
        .update(cx, |_, window, cx| {
            view.update(cx, |this, cx| {
                this.open_paths(vec![first], window, cx);
                this.open_paths(vec![second], window, cx);
                assert!(this.opening);
                assert_eq!(this.source(0, cx), super::STARTER);
                this.buffers[0]
                    .editor
                    .update(cx, |editor, cx| editor.set_value("keep = 3", window, cx));
            });
        })
        .unwrap();
    cx.run_until_parked();
    cx.update(|cx| {
        let this = view.read(cx);
        assert!(!this.opening);
        assert_eq!(this.buffers.len(), 3);
        assert_eq!(this.source(0, cx), "keep = 3");
        assert_eq!(this.source(1, cx), "first = 1");
        assert_eq!(this.source(2, cx), "second = 2");
    });
}

#[cfg(unix)]
#[gpui_kit::test]
fn opening_a_pipe_reports_error_without_replacing_starter(cx: &mut TestAppContext) {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("pipe.vpy");
    assert!(
        std::process::Command::new("mkfifo")
            .arg(&path)
            .status()
            .unwrap()
            .success()
    );
    let (handle, view) = workspace(cx);
    open_files(handle, &view, vec![path], cx);
    cx.update(|cx| {
        let this = view.read(cx);
        assert!(!this.opening);
        assert_eq!(this.source(0, cx), super::STARTER);
        assert!(this.error.as_ref().unwrap().contains("regular file"));
    });
}

#[gpui_kit::test]
fn existing_file_uses_detected_indent_and_status_menu_changes_only_that_tab(
    cx: &mut TestAppContext,
) {
    use crate::settings::Preferences;
    let (handle, view) = workspace(cx);
    let source = "def f():\n  pass\n";
    handle
        .update(cx, |_, window, cx| {
            view.update(cx, |this, cx| {
                this.add_buffer(Some("/fixtures/two.vpy".into()), source.into(), window, cx);
            });
            let buffer = &view.read(cx).buffers[1];
            assert_eq!(buffer.indentation.detected, Some(2));
            assert_eq!(
                buffer
                    .indentation
                    .tab_size(Preferences::current(cx))
                    .tab_size,
                2
            );
            window.render_frame(cx);
            window.click("editor-indentation", cx);
        })
        .unwrap();
    cx.run_until_parked();
    handle
        .update(cx, |_, window, cx| {
            window.render_frame(cx);
            window.within("popup-menu").click(2_usize, cx);
        })
        .unwrap();
    cx.run_until_parked();
    cx.update(|cx| {
        let this = view.read(cx);
        assert_eq!(this.source(1, cx), source);
        assert_eq!(
            this.buffers[1]
                .indentation
                .tab_size(Preferences::current(cx))
                .tab_size,
            4
        );
        assert_eq!(this.buffers[0].indentation.detected, None);
        assert_eq!(Preferences::current(cx).indent_width, 4);
    });
}

#[gpui_kit::test]
fn right_click_tab_copies_its_path_without_switching_tabs(cx: &mut TestAppContext) {
    let (handle, view) = workspace(cx);
    handle
        .update(cx, |_, window, cx| {
            view.update(cx, |this, cx| {
                this.add_buffer(
                    Some("/fixtures/quoted file.vpy".into()),
                    "clip = 1".into(),
                    window,
                    cx,
                );
                this.new_document(&NewDocument, window, cx);
            });
            window.render_frame(cx);
            let position = window.find(("tab", 2_usize)).bounds().center();
            window.dispatch_event(
                PlatformInput::MouseDown(MouseDownEvent {
                    button: MouseButton::Right,
                    position,
                    modifiers: Default::default(),
                    click_count: 1,
                    first_mouse: false,
                }),
                cx,
            );
            window.dispatch_event(
                PlatformInput::MouseUp(MouseUpEvent {
                    button: MouseButton::Right,
                    position,
                    modifiers: Default::default(),
                    click_count: 1,
                }),
                cx,
            );
        })
        .unwrap();
    cx.run_until_parked();
    handle
        .update(cx, |_, window, cx| {
            window.render_frame(cx);
            window.within("popup-menu").click(0_usize, cx);
        })
        .unwrap();
    cx.run_until_parked();
    cx.update(|cx| {
        assert_eq!(
            cx.read_from_clipboard()
                .and_then(|item| item.text())
                .as_deref(),
            Some("/fixtures/quoted file.vpy")
        );
        assert_eq!(view.read(cx).current_id(), 3);
    });
}

#[gpui_kit::test]
fn wrap_shortcut_changes_layout_in_one_tab_without_changing_the_saved_default(
    cx: &mut TestAppContext,
) {
    use crate::settings::Preferences;
    let (handle, view) = workspace(cx);
    cx.update(crate::app_menus::bind_keys);
    cx.simulate_window_resize(handle, gpui_kit::size(px(620.), px(440.)));
    let source = "word ".repeat(32);
    handle
        .update(cx, |_, window, cx| {
            view.update(cx, |this, cx| {
                this.add_buffer(None, source.clone(), window, cx)
            });
            let editor = view.read(cx).buffers[1].editor.clone();
            editor.update(cx, |editor, cx| {
                editor.set_selected_range(source.len()..source.len(), cx)
            });
            window.render_frame(cx);
            let wrapped = editor.read(cx).cursor_layout().unwrap().0.top();
            window.press("alt-z", cx);
            window.render_frame(cx);
            assert!(editor.read(cx).cursor_layout().unwrap().0.top() < wrapped);
            let state = view.read(cx);
            assert_eq!(state.buffers[1].wrap_override, Some(false));
            assert_eq!(state.buffers[0].wrap_override, None);
            assert!(Preferences::current(cx).wrap);
        })
        .unwrap();
    cx.update(|cx| {
        cx.set_global(Preferences {
            show_whitespace: true,
            ..Preferences::default()
        })
    });
    handle
        .update(cx, |_, window, cx| {
            assert_eq!(view.read(cx).buffers[1].wrap_override, Some(false));
            window.press("alt-z", cx);
            assert_eq!(view.read(cx).buffers[1].wrap_override, None);
        })
        .unwrap();
}

#[gpui_kit::test]
fn switch_tab_filters_duplicate_names_by_path_and_focuses_the_live_editor(cx: &mut TestAppContext) {
    use gpui_kit::Focusable;
    let (handle, view) = workspace(cx);
    cx.update(crate::app_menus::bind_keys);
    handle
        .update(cx, |_, window, cx| {
            view.update(cx, |this, cx| {
                this.add_buffer(
                    Some("/fixtures/first/preview.vpy".into()),
                    "first = 1\n".into(),
                    window,
                    cx,
                );
                this.add_buffer(
                    Some("/fixtures/second/preview.vpy".into()),
                    "second = 2\n".into(),
                    window,
                    cx,
                );
            });
            window.render_frame(cx);
            window.press(
                if cfg!(target_os = "macos") {
                    "cmd-p"
                } else {
                    "ctrl-p"
                },
                cx,
            );
            window.render_frame(cx);
        })
        .unwrap();
    cx.run_until_parked();
    cx.simulate_input(handle, "FIRST preview");
    cx.run_until_parked();
    handle
        .update(cx, |_, window, cx| {
            window.render_frame(cx);
            window.press("enter", cx);
        })
        .unwrap();
    cx.run_until_parked();
    handle
        .update(cx, |_, window, cx| {
            let this = view.read(cx);
            assert_eq!(this.active, 1);
            assert!(
                this.buffers[this.active]
                    .editor
                    .read(cx)
                    .focus_handle(cx)
                    .is_focused(window)
            );
            assert_eq!(this.buffers.len(), 3);
        })
        .unwrap();
}

#[gpui_kit::test]
fn command_picker_is_non_modal_and_restores_focus_on_escape(cx: &mut TestAppContext) {
    use gpui_kit::{Focusable, component::WindowExt};
    let (handle, view) = workspace(cx);
    cx.update(crate::app_menus::bind_keys);
    let shortcut = if cfg!(target_os = "macos") {
        "cmd-p"
    } else {
        "ctrl-p"
    };
    handle
        .update(cx, |_, window, cx| {
            view.update(cx, |this, cx| this.new_document(&NewDocument, window, cx));
            window.render_frame(cx);
            window.press(shortcut, cx);
            window.render_frame(cx);
            assert!(view.read(cx).picker.is_some());
            assert!(!window.has_active_dialog(cx));
        })
        .unwrap();
    cx.run_until_parked();
    cx.simulate_input(handle, "untitled");
    cx.run_until_parked();
    handle
        .update(cx, |_, window, cx| window.press("escape", cx))
        .unwrap();
    cx.run_until_parked();
    assert!(cx.update(|cx| view.read(cx).picker.is_some()));
    handle
        .update(cx, |_, window, cx| window.press("escape", cx))
        .unwrap();
    cx.run_until_parked();
    handle
        .update(cx, |_, window, cx| {
            let this = view.read(cx);
            assert!(this.picker.is_none());
            assert!(
                this.buffers[1]
                    .editor
                    .read(cx)
                    .focus_handle(cx)
                    .is_focused(window)
            );
            window.render_frame(cx);
            window.press(shortcut, cx);
            window.render_frame(cx);
        })
        .unwrap();
    cx.run_until_parked();
    handle
        .update(cx, |_, window, cx| {
            window.click(("tab", 1_usize), cx);
            let this = view.read(cx);
            assert!(this.picker.is_none());
            assert_eq!(this.active, 0);
        })
        .unwrap();
}

#[gpui_kit::test]
fn line_edit_shortcuts_preserve_reversed_selection_and_undo_one_command_at_a_time(
    cx: &mut TestAppContext,
) {
    let (handle, view) = workspace(cx);
    cx.update(crate::app_menus::bind_keys);
    let source = "a = '😀'\nb = 2\nc = 3";
    let first_end = source.find('\n').unwrap() + 1;
    let undo = if cfg!(target_os = "macos") {
        "cmd-z"
    } else {
        "ctrl-z"
    };
    let duplicate = if cfg!(target_os = "macos") {
        "cmd-shift-d"
    } else {
        "ctrl-shift-d"
    };
    let delete = if cfg!(target_os = "macos") {
        "cmd-shift-k"
    } else {
        "ctrl-shift-k"
    };
    handle
        .update(cx, |_, window, cx| {
            let editor = view.read(cx).buffers[0].editor.clone();
            editor.update(cx, |editor, cx| {
                editor.set_value(source, window, cx);
                editor.set_selected_range_with_direction(0..first_end, true, cx);
            });
            window.render_frame(cx);
            window.press(duplicate, cx);
            assert_eq!(editor.read(cx).value(), "a = '😀'\na = '😀'\nb = 2\nc = 3");
            assert!(editor.read(cx).is_selection_reversed());
            assert_eq!(editor.read(cx).selected_range(), first_end..first_end * 2);
            window.press("alt-down", cx);
            assert_eq!(editor.read(cx).value(), "a = '😀'\nb = 2\na = '😀'\nc = 3");
            window.press(delete, cx);
            assert_eq!(editor.read(cx).value(), source);
            window.press(undo, cx);
            assert_eq!(editor.read(cx).value(), "a = '😀'\nb = 2\na = '😀'\nc = 3");
            window.press(undo, cx);
            assert_eq!(editor.read(cx).value(), "a = '😀'\na = '😀'\nb = 2\nc = 3");
            window.press(undo, cx);
            assert_eq!(editor.read(cx).value(), source);
        })
        .unwrap();
}

#[gpui_kit::test]
fn reopen_closed_tab_restores_order_and_cursor_but_not_discarded_text(cx: &mut TestAppContext) {
    let directory = tempfile::tempdir().unwrap();
    let first = directory.path().join("first.vpy");
    let second = directory.path().join("second.vpy");
    std::fs::write(&first, "one = 1\ntwo = 2\n").unwrap();
    std::fs::write(&second, "other = 0\n").unwrap();
    let first = first.canonicalize().unwrap();
    let second = second.canonicalize().unwrap();
    let (handle, view) = workspace(cx);
    cx.update(crate::app_menus::bind_keys);
    open_files(handle, &view, vec![first.clone(), second.clone()], cx);
    handle
        .update(cx, |_, window, cx| {
            view.update(cx, |this, cx| {
                let id = this.buffers[0].document.id;
                this.buffers[0].editor.update(cx, |editor, cx| {
                    editor.replace_all("one = 9\nunsaved = 99\n", window, cx);
                    editor.set_selected_range(10..10, cx);
                });
                this.request_close(CloseGoal::Tab(id), window, cx);
            });
        })
        .unwrap();
    cx.simulate_prompt_answer("Discard");
    cx.run_until_parked();
    assert_eq!(cx.update(|cx| view.read(cx).buffers.len()), 1);
    // An external replacement must win over both the discarded and last-saved buffers.
    std::fs::write(&first, "one = 3\ntwo = 4\n").unwrap();
    handle
        .update(cx, |_, window, cx| {
            window.render_frame(cx);
            window.press(
                if cfg!(target_os = "macos") {
                    "cmd-shift-t"
                } else {
                    "ctrl-shift-t"
                },
                cx,
            );
        })
        .unwrap();
    cx.run_until_parked();
    cx.update(|cx| {
        let this = view.read(cx);
        assert_eq!(this.buffers.len(), 2);
        assert_eq!(this.active, 0);
        assert_eq!(this.buffers[0].document.path.as_ref(), Some(&first));
        assert_eq!(this.buffers[1].document.path.as_ref(), Some(&second));
        assert_eq!(this.source(0, cx), "one = 3\ntwo = 4\n");
        assert_eq!(this.buffers[0].editor.read(cx).cursor(), 10);
        assert!(!Workspace::can_reopen_tab(cx));
    });
}

#[gpui_kit::test]
fn cursor_status_opens_go_to_line_and_line_numbers_toggle_live(cx: &mut TestAppContext) {
    use crate::settings::Preferences;
    use gpui_kit::component::WindowExt;
    let (handle, view) = workspace(cx);
    let with_numbers = handle
        .update(cx, |_, window, cx| {
            window.render_frame(cx);
            view.read(cx).buffers[0]
                .editor
                .read(cx)
                .cursor_layout()
                .unwrap()
                .0
                .left()
        })
        .unwrap();
    cx.update(|cx| {
        cx.set_global(Preferences {
            line_numbers: false,
            indent_guides: false,
            ..Preferences::default()
        })
    });
    handle
        .update(cx, |_, window, cx| {
            window.render_frame(cx);
            let without_numbers = view.read(cx).buffers[0]
                .editor
                .read(cx)
                .cursor_layout()
                .unwrap()
                .0
                .left();
            assert!(without_numbers < with_numbers);
            window.click("editor-cursor-position", cx);
            assert!(window.has_active_dialog(cx));
        })
        .unwrap();
}

#[gpui_kit::test]
fn editor_zoom_changes_rendered_size_and_resets_to_saved_preference(cx: &mut TestAppContext) {
    use crate::settings::{EditorZoom, Preferences};
    let (handle, view) = workspace(cx);
    cx.update(|cx| {
        crate::app_menus::bind_keys(cx);
        cx.set_global(Preferences {
            font_size: 17,
            ..Preferences::default()
        });
    });
    let key = |mac, linux| {
        if cfg!(target_os = "macos") {
            mac
        } else {
            linux
        }
    };
    handle
        .update(cx, |_, window, cx| {
            let editor = view.read(cx).buffers[0].editor.clone();
            window.render_frame(cx);
            let original = editor.read(cx).line_height().unwrap();
            window.press(key("cmd-=", "ctrl-="), cx);
            window.render_frame(cx);
            assert_eq!(EditorZoom::font_size(cx), 18);
            assert!(editor.read(cx).line_height().unwrap() > original);
            window.press(key("cmd--", "ctrl--"), cx);
            assert_eq!(EditorZoom::font_size(cx), 17);
            window.press(key("cmd-+", "ctrl-+"), cx);
            assert_eq!(EditorZoom::font_size(cx), 18);
            assert_eq!(Preferences::current(cx).font_size, 17);
            window.press(key("cmd-0", "ctrl-0"), cx);
            window.render_frame(cx);
            assert_eq!(editor.read(cx).line_height(), Some(original));
        })
        .unwrap();
}

#[gpui_kit::test]
fn navigation_shortcuts_jump_to_a_line_and_a_filtered_symbol(cx: &mut TestAppContext) {
    let (handle, view) = workspace(cx);
    cx.update(crate::app_menus::bind_keys);
    let source =
        "# café\nclass Clip:\n    def build(self):\n        pass\n\ndef finish():\n    pass\n";
    let key = |mac, linux| {
        if cfg!(target_os = "macos") {
            mac
        } else {
            linux
        }
    };
    handle
        .update(cx, |_, window, cx| {
            view.update(cx, |this, cx| {
                this.add_buffer(None, source.into(), window, cx)
            });
            window.render_frame(cx);
            window.press(key("cmd-l", "ctrl-l"), cx);
            window.render_frame(cx);
        })
        .unwrap();
    cx.run_until_parked();
    cx.simulate_input(handle, "4");
    handle
        .update(cx, |_, window, cx| window.press("enter", cx))
        .unwrap();
    cx.run_until_parked();
    cx.update(|cx| {
        let editor = &view.read(cx).buffers[1].editor;
        assert_eq!(
            editor.read(cx).cursor(),
            source.find("        pass").unwrap()
        );
    });
    // Let the dialog close animation finish before opening the next picker.
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(500));
    cx.run_until_parked();
    handle
        .update(cx, |_, window, cx| {
            window.render_frame(cx);
            window.press(key("cmd-shift-o", "ctrl-shift-o"), cx);
            window.render_frame(cx);
        })
        .unwrap();
    cx.run_until_parked();
    cx.simulate_input(handle, "BUILD");
    cx.run_until_parked();
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(150));
    handle
        .update(cx, |_, window, cx| {
            window.render_frame(cx);
            window.press("enter", cx);
        })
        .unwrap();
    cx.update(|cx| {
        let editor = &view.read(cx).buffers[1].editor;
        assert_eq!(editor.read(cx).cursor(), source.find("build").unwrap());
    });
}

#[gpui_kit::test]
fn dragging_tabs_reorders_without_switching_documents(cx: &mut TestAppContext) {
    let (handle, view) = workspace(cx);
    handle
        .update(cx, |_, window, cx| {
            view.update(cx, |this, cx| {
                this.new_document(&NewDocument, window, cx);
                this.new_document(&NewDocument, window, cx);
            });
            window.render_frame(cx);
            window.drag_to(("tab", 1_usize), ("tab", 3_usize), cx);
            let workspace = view.read(cx);
            assert_eq!(
                workspace
                    .buffers
                    .iter()
                    .map(|buffer| buffer.document.id)
                    .collect::<Vec<_>>(),
                [2, 3, 1]
            );
            assert_eq!(workspace.current_id(), 3);
        })
        .unwrap();
}

#[gpui_kit::test]
fn middle_click_closes_inactive_tab_without_activating_it(cx: &mut TestAppContext) {
    let (handle, view) = workspace(cx);
    handle
        .update(cx, |_, window, cx| {
            view.update(cx, |this, cx| this.new_document(&NewDocument, window, cx));
            window.render_frame(cx);
            let position = window.find(("tab", 1_usize)).bounds().center();
            window.dispatch_event(
                PlatformInput::MouseDown(MouseDownEvent {
                    button: MouseButton::Middle,
                    position,
                    modifiers: Default::default(),
                    click_count: 1,
                    first_mouse: false,
                }),
                cx,
            );
            window.dispatch_event(
                PlatformInput::MouseUp(MouseUpEvent {
                    button: MouseButton::Middle,
                    position,
                    modifiers: Default::default(),
                    click_count: 1,
                }),
                cx,
            );
            assert_eq!(view.read(cx).buffers.len(), 1);
            assert_eq!(view.read(cx).current_id(), 2);
        })
        .unwrap();
}

#[gpui_kit::test]
fn new_tab_button_stays_at_right_with_overflowing_tabs(cx: &mut TestAppContext) {
    let (handle, view) = workspace(cx);
    handle
        .update(cx, |_, window, cx| {
            window.render_frame(cx);
            let initial = window.find("new-tab").bounds();
            for _ in 0..16 {
                window.click("new-tab", cx);
                window.render_frame(cx);
            }
            assert_eq!(window.find("new-tab").bounds(), initial);
            let workspace = view.read(cx);
            assert_eq!(workspace.buffers.len(), 17);
            assert_eq!(workspace.active, 16);
            let tab = window
                .find(("close-tab", workspace.current_id() as usize))
                .bounds();
            let list = workspace.tab_scroll.bounds();
            assert!(tab.left() >= list.left() && tab.right() <= list.right());
        })
        .unwrap();
}

#[cfg(target_os = "macos")]
#[gpui_kit::test]
fn editor_title_reclaims_traffic_light_space_in_fullscreen(cx: &mut TestAppContext) {
    let (handle, _) = workspace(cx);
    handle
        .update(cx, |_, window, cx| {
            window.render_frame(cx);
            let windowed = window.find("editor-window-title").bounds().left();
            assert!(windowed >= px(80.));

            window.toggle_fullscreen();
            window.render_frame(cx);
            assert!(window.is_fullscreen());
            let fullscreen = window.find("editor-window-title").bounds().left();
            assert!((fullscreen - px(12.)).abs() <= px(1.));

            window.toggle_fullscreen();
            window.render_frame(cx);
            assert_eq!(window.find("editor-window-title").bounds().left(), windowed);
        })
        .unwrap();
}

#[cfg(target_os = "linux")]
#[gpui_kit::test]
fn file_menu_routes_new_to_the_editor(cx: &mut TestAppContext) {
    let (handle, workspace) = workspace(cx);
    cx.update(crate::app_menus::refresh_app_menus);
    cx.run_until_parked();
    handle
        .update(cx, |_, window, cx| {
            window.render_frame(cx);
            window
                .within("app-menu-bar")
                .within(1_usize)
                .click("menu", cx);
        })
        .unwrap();
    cx.run_until_parked();
    handle
        .update(cx, |_, window, cx| {
            window.render_frame(cx);
            window.within("popup-menu").click(0_usize, cx);
        })
        .unwrap();
    cx.run_until_parked();
    cx.update(|cx| assert_eq!(workspace.read(cx).buffers.len(), 2));
}

#[gpui_kit::test]
fn inline_syntax_diagnostic_matches_unicode_byte_range_and_clears_after_edit(
    cx: &mut TestAppContext,
) {
    let (handle, view) = workspace(cx);
    let source = "label = 'café 😀'; clip = f(width=)\n";
    handle
        .update(cx, |_, window, cx| {
            view.update(cx, |this, cx| {
                this.add_buffer(None, source.into(), window, cx)
            });
            let editor = view.read(cx).buffers[1].editor.clone();
            let range = editor
                .read(cx)
                .diagnostics()
                .unwrap()
                .iter()
                .next()
                .unwrap()
                .range
                .clone();
            assert_eq!(&source[range.clone()], "=");
            editor.update(cx, |editor, cx| {
                editor.set_selected_range(range.start..range.start, cx)
            });
            window.render_frame(cx);
            let (caret, _) = editor.read(cx).cursor_layout().unwrap();
            window.dispatch_event(
                PlatformInput::MouseMove(gpui_kit::MouseMoveEvent {
                    position: point(caret.left() + px(1.), caret.center().y),
                    pressed_button: None,
                    modifiers: Default::default(),
                }),
                cx,
            );
            assert_eq!(editor.read(cx).diagnostic_popover().unwrap().range, range);
            assert!(editor.read(cx).hover_popover().is_none());
            editor.update(cx, |editor, cx| {
                editor.replace_all("label = 'café 😀'; clip = f(width=1)\n", window, cx)
            });
        })
        .unwrap();
    cx.run_until_parked();
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(251));
    cx.run_until_parked();
    cx.update(|cx| {
        let buffer = &view.read(cx).buffers[1];
        assert!(buffer.diagnostics.is_empty());
        let editor = buffer.editor.read(cx);
        assert!(editor.diagnostics().unwrap().is_empty());
        assert!(editor.diagnostic_popover().is_none());
    });
}

#[gpui_kit::test]
fn syntax_diagnostic_menu_jumps_to_current_error(cx: &mut TestAppContext) {
    let (handle, workspace) = workspace(cx);
    let source = "name = 'é'\ndef broken(:\n    pass\n";
    let issue = super::PythonAnalyzer::new().diagnostics(source)[0];
    assert_eq!(issue.line, 2);
    handle
        .update(cx, |_, window, cx| {
            let editor = workspace.read(cx).buffers[0].editor.clone();
            editor.update(cx, |editor, cx| {
                editor.set_value(source, window, cx);
                editor.set_selected_range(0..0, cx);
            });
            window.click("syntax-status", cx);
        })
        .unwrap();
    cx.run_until_parked();
    handle
        .update(cx, |_, window, cx| {
            window.within("popup-menu").click(0_usize, cx);
        })
        .unwrap();
    cx.run_until_parked();
    cx.update(|cx| {
        let editor = workspace.read(cx).buffers[0].editor.read(cx);
        assert_eq!(editor.selected_range(), issue.offset..issue.offset);
        assert_eq!(editor.value().as_ref(), source);
    });
}

fn drop_files(
    cx: &mut TestAppContext,
    handle: AnyWindowHandle,
    position: gpui_kit::Point<gpui_kit::Pixels>,
    paths: &[&str],
) {
    use gpui_kit::{ExternalPaths, FileDropEvent, InputEvent as _};
    handle
        .update(cx, |_, window, cx| {
            window.dispatch_event(
                FileDropEvent::Entered {
                    position,
                    paths: ExternalPaths(paths.iter().map(std::path::PathBuf::from).collect()),
                }
                .to_platform_input(),
                cx,
            );
            window.draw(cx).clear(cx);
            window.dispatch_event(FileDropEvent::Submit { position }.to_platform_input(), cx);
        })
        .unwrap();
    cx.run_until_parked();
}

#[gpui_kit::test]
fn file_drop_inserts_at_pointer_without_opening_tabs_and_undo_is_per_drop(cx: &mut TestAppContext) {
    use gpui_kit::component::input::{Redo, Undo};
    let (handle, view) = workspace(cx);
    let prefix = "α😀 left + ";
    let source = format!("{prefix}right");
    let position = handle
        .update(cx, |_, window, cx| {
            view.read(cx).buffers[0]
                .editor
                .clone()
                .update(cx, |editor, cx| {
                    editor.set_value(source.clone(), window, cx);
                    editor.set_selected_range(0..source.len(), cx);
                });
            window.draw(cx).clear(cx);
            let bounds = view.read(cx).buffers[0]
                .editor
                .read(cx)
                .range_to_bounds(&(prefix.len()..prefix.len()))
                .unwrap();
            bounds.origin + point(px(0.1), bounds.size.height / 2.)
        })
        .unwrap();
    drop_files(cx, handle, position, &["/tmp/🎬 a\"b.mkv"]);
    let literal = "\"/tmp/🎬 a\\\"b.mkv\"";
    let expected = format!("{prefix}{literal}right");
    cx.update(|cx| {
        let this = view.read(cx);
        assert_eq!(this.source(0, cx), expected);
        assert_eq!(this.buffers.len(), 1);
        assert_eq!(this.untitled, 1);
        assert!(this.buffers[0].document.path.is_none());
        assert!(this.dirty(0, cx));
    });
    // Second drop inserts again; it does not activate/open another document.
    drop_files(cx, handle, position, &["/tmp/second.vpy"]);
    cx.dispatch_action(handle, Undo);
    cx.run_until_parked();
    cx.update(|cx| assert_eq!(view.read(cx).source(0, cx), expected));
    cx.dispatch_action(handle, Undo);
    cx.run_until_parked();
    cx.update(|cx| assert_eq!(view.read(cx).source(0, cx), source));
    cx.dispatch_action(handle, Redo);
    cx.run_until_parked();
    cx.update(|cx| assert_eq!(view.read(cx).source(0, cx), expected));
}

#[gpui_kit::test]
fn drop_on_blank_editor_space_appends_paths_without_replacing_selection(cx: &mut TestAppContext) {
    let (handle, view) = workspace(cx);
    let source = "keep = 1\n";
    let position = handle
        .update(cx, |_, window, cx| {
            view.read(cx).buffers[0]
                .editor
                .clone()
                .update(cx, |editor, cx| {
                    editor.set_value(source, window, cx);
                    editor.set_selected_range(0..source.len(), cx);
                });
            window.draw(cx).clear(cx);
            let bounds = view.read(cx).buffers[0]
                .editor
                .read(cx)
                .range_to_bounds(&(source.len()..source.len()))
                .unwrap();
            bounds.origin + point(px(100.), bounds.size.height * 2.)
        })
        .unwrap();
    drop_files(cx, handle, position, &["/tmp/a.mkv", "/tmp/b.vpy"]);
    cx.update(|cx| {
        let this = view.read(cx);
        assert_eq!(
            this.source(0, cx),
            "keep = 1\n\"/tmp/a.mkv\", \"/tmp/b.vpy\""
        );
        assert_eq!(this.buffers.len(), 1);
    });
}

#[gpui_kit::test]
fn drop_in_gutter_inserts_at_line_start_without_replacing_line(cx: &mut TestAppContext) {
    let (handle, view) = workspace(cx);
    let position = handle
        .update(cx, |_, window, cx| {
            view.read(cx).buffers[0]
                .editor
                .clone()
                .update(cx, |editor, cx| {
                    editor.set_value("first\nsecond", window, cx);
                });
            window.draw(cx).clear(cx);
            let bounds = view.read(cx).buffers[0]
                .editor
                .read(cx)
                .range_to_bounds(&(6..6))
                .unwrap();
            bounds.origin + point(px(-15.), bounds.size.height / 2.)
        })
        .unwrap();
    drop_files(cx, handle, position, &["/tmp/file.mkv"]);
    cx.update(|cx| {
        assert_eq!(
            view.read(cx).source(0, cx),
            "first\n\"/tmp/file.mkv\"second"
        )
    });
}

#[gpui_kit::test]
fn drop_undo_does_not_merge_with_adjacent_typing(cx: &mut TestAppContext) {
    use gpui_kit::{EntityInputHandler, component::input::Undo};
    let (handle, view) = workspace(cx);
    let position = handle
        .update(cx, |_, window, cx| {
            view.read(cx).buffers[0]
                .editor
                .clone()
                .update(cx, |editor, cx| {
                    editor.set_value("before", window, cx);
                    editor.set_selected_range(6..6, cx);
                    editor.replace_text_in_range(None, "!", window, cx);
                });
            window.draw(cx).clear(cx);
            let bounds = view.read(cx).buffers[0]
                .editor
                .read(cx)
                .range_to_bounds(&(7..7))
                .unwrap();
            bounds.origin + point(px(0.1), bounds.size.height / 2.)
        })
        .unwrap();
    drop_files(cx, handle, position, &["/tmp/file.mkv"]);
    handle
        .update(cx, |_, window, cx| {
            view.read(cx).buffers[0]
                .editor
                .clone()
                .update(cx, |editor, cx| {
                    editor.replace_text_in_range(None, " ", window, cx);
                });
        })
        .unwrap();
    for expected in ["before!\"/tmp/file.mkv\"", "before!", "before"] {
        cx.dispatch_action(handle, Undo);
        cx.run_until_parked();
        cx.update(|cx| assert_eq!(view.read(cx).source(0, cx), expected));
    }
}

#[gpui_kit::test]
fn drop_uses_scrolled_editor_coordinates(cx: &mut TestAppContext) {
    let (handle, view) = workspace(cx);
    let source = (0..200)
        .map(|row| format!("row_{row} = '🎬 {}'\n", "x".repeat(300)))
        .collect::<String>();
    let (position, offset) = handle
        .update(cx, |_, window, cx| {
            let editor = view.read(cx).buffers[0].editor.clone();
            editor.update(cx, |editor, cx| {
                editor.set_soft_wrap(false, window, cx);
                editor.set_value(source.clone(), window, cx);
            });
            window.draw(cx).clear(cx);
            editor.update(cx, |editor, cx| {
                editor.set_scroll_offset(point(px(-80.), px(-600.)), cx)
            });
            window.draw(cx).clear(cx);
            let row = editor.read(cx).visible_row_range().unwrap().start + 2;
            assert!(row > 2);
            assert!(editor.read(cx).scroll_offset().x < px(0.));
            let line_start = source
                .split_inclusive('\n')
                .take(row)
                .map(str::len)
                .sum::<usize>();
            let offset = line_start + format!("row_{row} = '🎬 ").len() + 20;
            let bounds = editor.read(cx).range_to_bounds(&(offset..offset)).unwrap();
            (
                bounds.origin + point(px(0.1), bounds.size.height / 2.),
                offset,
            )
        })
        .unwrap();
    drop_files(cx, handle, position, &["/tmp/drop.mkv"]);
    let expected = format!(
        "{}\"/tmp/drop.mkv\"{}",
        &source[..offset],
        &source[offset..]
    );
    cx.update(|cx| assert_eq!(view.read(cx).source(0, cx), expected));
}

#[gpui_kit::test]
fn crop_snippet_targets_owner_and_replaces_both_placeholders_with_one_typing_action(
    cx: &mut TestAppContext,
) {
    use gpui_kit::{EntityInputHandler, component::input::Undo};
    let (handle, view) = workspace(cx);
    let source = "title = 'café 😀'\nclip = core.std.BlankClip()\nclip.set_output()\n";
    let snippet = "***CLIP*** = core.std.CropRel(***CLIP***, left=0, top=2, right=0, bottom=2)";
    handle.update(cx, |_, window, cx| view.update(cx, |this, cx| {
        let owner = this.current_id();
        this.buffers[0].editor.update(cx, |editor, cx| {
            editor.set_value(source, window, cx);
            let cursor = source.find("BlankClip").unwrap();
            editor.set_selected_range(cursor..cursor, cx);
        });
        this.new_document(&NewDocument, window, cx);
        assert_eq!(this.active, 1);
        this.insert_crop_snippet(owner, snippet, window, cx);
        assert_eq!(this.active, 0);
        assert_eq!(this.source(1, cx), "");
        assert_eq!(this.source(0, cx), format!("title = 'café 😀'\nclip = core.std.BlankClip()\n{snippet}\nclip.set_output()\n"));
        this.buffers[0].editor.update(cx, |editor, cx| editor.replace_text_in_range(None, "clip", window, cx));
        assert!(!this.source(0, cx).contains("***CLIP***"));
        assert!(this.source(0, cx).contains("clip = core.std.CropRel(clip,"));
    })).unwrap();
    cx.dispatch_action(handle, Undo);
    cx.run_until_parked();
    cx.update(|cx| assert!(view.read(cx).source(0, cx).contains("***CLIP***")));
    cx.dispatch_action(handle, Undo);
    cx.run_until_parked();
    cx.update(|cx| assert_eq!(view.read(cx).source(0, cx), source));
}

#[gpui_kit::test]
fn crop_snippet_does_not_recreate_closed_owner_or_modify_other_documents(cx: &mut TestAppContext) {
    let (handle, view) = workspace(cx);
    handle
        .update(cx, |_, window, cx| {
            view.update(cx, |this, cx| {
                let owner = this.current_id();
                this.new_document(&NewDocument, window, cx);
                this.request_close(CloseGoal::Tab(owner), window, cx);
                let remaining = this.current_id();
                this.insert_crop_snippet(owner, "CROP", window, cx);
                assert_eq!(this.buffers.len(), 1);
                assert_eq!(this.current_id(), remaining);
                assert_eq!(this.source(0, cx), "");
            })
        })
        .unwrap();
}

#[gpui_kit::test]
fn open_after_last_window_closes_contains_only_requested_documents(cx: &mut TestAppContext) {
    let directory = tempfile::tempdir().unwrap();
    let first = directory.path().join("first.vpy");
    let second = directory.path().join("second.vpy");
    std::fs::write(&first, "first = 1").unwrap();
    std::fs::write(&second, "second = 2").unwrap();
    let host = crate::DocumentHost::default();
    let (old, retained) = cx.update(|cx| {
        init(cx);
        crate::document_window(&host, cx)
    });
    old.update(cx, |_, window, cx| {
        retained.update(cx, |this, cx| {
            this.close_document(&crate::app_menus::CloseDocument, window, cx)
        })
    })
    .unwrap();
    cx.run_until_parked();
    assert!(cx.windows().is_empty());
    cx.update(|cx| crate::open_document_command(&host, cx));
    assert!(cx.windows().is_empty(), "picker must not seed a window");
    cx.simulate_path_prompt_response(|_| Some(vec![first.clone(), second.clone()]));
    cx.run_until_parked();
    let (handle, view) = cx.update(|cx| crate::document_window(&host, cx));
    handle
        .update(cx, |_, window, cx| {
            view.update(cx, |this, cx| {
                assert_eq!(this.buffers.len(), 2);
                assert_eq!(
                    this.buffers[0].document.path.as_ref(),
                    Some(&first.canonicalize().unwrap())
                );
                assert_eq!(
                    this.buffers[1].document.path.as_ref(),
                    Some(&second.canonicalize().unwrap())
                );
                assert_eq!(this.untitled, 0);
                this.new_document(&NewDocument, window, cx);
                assert_eq!(this.buffers[2].document.name(), "Untitled-1.vpy");
            })
        })
        .unwrap();
}

#[gpui_kit::test]
fn cancelling_open_without_windows_does_not_create_one(cx: &mut TestAppContext) {
    let host = crate::DocumentHost::default();
    cx.update(|cx| {
        init(cx);
        crate::open_document_command(&host, cx);
    });
    assert!(cx.windows().is_empty());
    cx.simulate_path_prompt_response(|_| None);
    cx.run_until_parked();
    assert!(cx.windows().is_empty());
    assert!(host.borrow().is_none());
}

#[gpui_kit::test]
fn direct_file_open_replaces_starter_only_after_successful_read(cx: &mut TestAppContext) {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("script.vpy");
    let (handle, view) = workspace(cx);
    open_files(handle, &view, vec![path.clone()], cx);
    cx.update(|cx| {
        let this = view.read(cx);
        assert_eq!(this.buffers.len(), 1);
        assert!(this.buffers[0].initial_placeholder);
        assert_eq!(this.source(0, cx), super::STARTER);
        assert!(this.error.is_some());
    });
    std::fs::write(&path, "opened = 1").unwrap();
    open_files(handle, &view, vec![path], cx);
    cx.update(|cx| {
        let this = view.read(cx);
        assert_eq!(this.buffers.len(), 1);
        assert_eq!(this.source(0, cx), "opened = 1");
        assert_eq!(this.untitled, 0);
    });
}

#[gpui_kit::test]
fn open_picker_keeps_a_document_edited_while_picker_was_pending(cx: &mut TestAppContext) {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("script.vpy");
    std::fs::write(&path, "opened = 1").unwrap();
    let host = crate::DocumentHost::default();
    cx.update(|cx| {
        init(cx);
        crate::open_document_command(&host, cx);
        crate::new_document_command(&host, cx);
    });
    let (handle, view) = cx.update(|cx| crate::document_window(&host, cx));
    handle
        .update(cx, |_, window, cx| {
            view.update(cx, |this, cx| {
                this.buffers[0]
                    .editor
                    .update(cx, |editor, cx| editor.set_value("keep = 1", window, cx));
            })
        })
        .unwrap();
    cx.simulate_path_prompt_response(|_| Some(vec![path]));
    cx.run_until_parked();
    cx.update(|cx| {
        let this = view.read(cx);
        assert_eq!(this.buffers.len(), 2);
        assert_eq!(this.source(0, cx), "keep = 1");
        assert_eq!(this.source(1, cx), "opened = 1");
    });
}

#[gpui_kit::test]
fn opening_file_keeps_starter_when_save_pending_or_additional_tab_was_requested(
    cx: &mut TestAppContext,
) {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("script.vpy");
    std::fs::write(&path, "opened = 1").unwrap();
    for saving in [true, false] {
        let (handle, view) = workspace(cx);
        handle
            .update(cx, |_, window, cx| {
                view.update(cx, |this, cx| {
                    if saving {
                        this.saving.insert(this.current_id());
                    } else {
                        this.new_document(&NewDocument, window, cx);
                        this.close_document(&crate::app_menus::CloseDocument, window, cx);
                    }
                    this.open_paths(vec![path.clone()], window, cx);
                })
            })
            .unwrap();
        cx.run_until_parked();
        view.update(cx, |this, cx| {
            assert_eq!(this.buffers.len(), 2);
            assert_eq!(this.source(0, cx), super::STARTER);
            assert_eq!(this.source(1, cx), "opened = 1");
            this.saving.clear();
        });
    }
}

#[gpui_kit::test]
fn edited_then_undone_starter_is_not_discarded_on_open(cx: &mut TestAppContext) {
    use gpui_kit::{EntityInputHandler, component::input::Undo};
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("script.vpy");
    std::fs::write(&path, "opened = 1").unwrap();
    let (handle, view) = workspace(cx);
    handle
        .update(cx, |_, window, cx| {
            view.update(cx, |this, cx| {
                this.buffers[0].editor.update(cx, |editor, cx| {
                    editor.replace_text_in_range(None, "# edit\n", window, cx)
                });
            })
        })
        .unwrap();
    cx.run_until_parked();
    cx.dispatch_action(handle, Undo);
    cx.run_until_parked();
    handle
        .update(cx, |_, window, cx| {
            view.update(cx, |this, cx| {
                assert_eq!(this.source(0, cx), super::STARTER);
                assert!(!this.buffers[0].initial_placeholder);
                this.open_paths(vec![path], window, cx);
            })
        })
        .unwrap();
    cx.run_until_parked();
    cx.update(|cx| {
        let this = view.read(cx);
        assert_eq!(this.buffers.len(), 2);
        assert_eq!(this.source(0, cx), super::STARTER);
    });
}

#[gpui_kit::test]
fn quit_from_active_editor_and_menu_preserves_save_cancel_safeguards(cx: &mut TestAppContext) {
    let host = crate::DocumentHost::default();
    let (handle, view) = cx.update(|cx| {
        init(cx);
        crate::app_menus::bind_keys(cx);
        crate::register_quit_handler(&host, cx);
        crate::document_window(&host, cx)
    });
    handle
        .update(cx, |_, window, cx| {
            view.update(cx, |this, cx| {
                this.buffers[0]
                    .editor
                    .update(cx, |editor, cx| editor.set_value("unsaved = 1", window, cx));
            })
        })
        .unwrap();
    for keyboard in [true, false] {
        if keyboard {
            cx.simulate_keystrokes(
                handle,
                if cfg!(target_os = "macos") {
                    "cmd-q"
                } else {
                    "ctrl-q"
                },
            );
        } else {
            cx.dispatch_action(handle, crate::app_menus::Quit);
        }
        cx.run_until_parked();
        assert!(
            cx.has_pending_prompt(),
            "Quit must reach document save prompt, not fail on a borrowed window"
        );
        cx.simulate_prompt_answer("Cancel");
        cx.run_until_parked();
        assert!(cx.windows().contains(&handle));
        cx.update(|cx| {
            let this = view.read(cx);
            assert_eq!(this.source(0, cx), "unsaved = 1");
            assert!(this.closing.is_none());
        });
    }
}

#[gpui_kit::test]
fn reopening_with_new_creates_one_tab_and_restarts_untitled_counter(cx: &mut TestAppContext) {
    cx.update(init);
    let host = crate::DocumentHost::default();
    let mut retained = Vec::new();
    for _ in 0..3 {
        cx.update(|cx| crate::new_document_command(&host, cx));
        let (handle, view) = cx.update(|cx| crate::document_window(&host, cx));
        cx.update(|cx| {
            let this = view.read(cx);
            assert_eq!(this.buffers.len(), 1);
            assert_eq!(this.buffers[0].document.name(), "Untitled-1.vpy");
            assert_eq!(this.untitled, 1);
        });
        cx.update(|cx| crate::new_document_command(&host, cx));
        cx.update(|cx| {
            let this = view.read(cx);
            assert_eq!(this.buffers.len(), 2);
            assert_eq!(this.buffers[1].document.name(), "Untitled-2.vpy");
        });
        cx.dispatch_action(handle, crate::app_menus::CloseDocument);
        cx.run_until_parked();
        assert!(cx.windows().contains(&handle));
        cx.dispatch_action(handle, crate::app_menus::CloseDocument);
        cx.run_until_parked();
        assert!(!cx.windows().contains(&handle));
        // Retain old views to ensure stale handles cannot leak their counters.
        retained.push(view);
    }
    cx.update(|cx| assert!(retained.iter().all(|view| view.read(cx).buffers.is_empty())));
}

#[test]
fn finder_root_and_app_bundle_directories_fall_back_to_home() {
    let home = tempfile::tempdir().unwrap();
    let fallback = Some(home.path().to_path_buf());
    assert_eq!(
        default_directory(
            Some(std::path::PathBuf::from(std::path::MAIN_SEPARATOR_STR)),
            fallback.clone()
        ),
        home.path()
    );
    assert_eq!(
        default_directory(
            Some(home.path().join("vside.app/Contents/MacOS")),
            fallback.clone()
        ),
        home.path()
    );
    let project = home.path().join("project");
    assert_eq!(default_directory(Some(project.clone()), fallback), project);
}

#[gpui_kit::test]
fn closing_last_clean_tab_closes_document_window(cx: &mut TestAppContext) {
    let (handle, workspace) = workspace(cx);
    handle
        .update(cx, |_, window, cx| {
            workspace.update(cx, |this, cx| {
                this.close_document(&crate::app_menus::CloseDocument, window, cx);
            })
        })
        .unwrap();
    cx.run_until_parked();
    assert!(!cx.windows().contains(&handle));
    cx.update(|cx| assert!(workspace.read(cx).buffers.is_empty()));
}

#[gpui_kit::test]
fn cancelling_last_tab_close_keeps_it_and_discard_closes_window(cx: &mut TestAppContext) {
    let (handle, workspace) = workspace(cx);
    handle
        .update(cx, |_, window, cx| {
            workspace.update(cx, |this, cx| {
                this.buffers[0].editor.update(cx, |editor, cx| {
                    editor.set_value("modified = 1", window, cx)
                });
                this.close_document(&crate::app_menus::CloseDocument, window, cx);
            })
        })
        .unwrap();
    cx.simulate_prompt_answer("Cancel");
    cx.run_until_parked();
    assert!(cx.windows().contains(&handle));
    handle
        .update(cx, |_, window, cx| {
            workspace.update(cx, |this, cx| {
                assert_eq!(this.source(0, cx), "modified = 1");
                this.close_document(&crate::app_menus::CloseDocument, window, cx);
            })
        })
        .unwrap();
    cx.simulate_prompt_answer("Discard");
    cx.run_until_parked();
    assert!(!cx.windows().contains(&handle));
}

#[gpui_kit::test]
fn saving_last_modified_tab_saves_then_closes_window(cx: &mut TestAppContext) {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("script.vpy");
    let (handle, workspace) = workspace(cx);
    handle
        .update(cx, |_, window, cx| {
            workspace.update(cx, |this, cx| {
                this.buffers[0].document.path = Some(path.clone());
                this.buffers[0].editor.update(cx, |editor, cx| {
                    editor.set_value("modified = 1", window, cx)
                });
                this.close_document(&crate::app_menus::CloseDocument, window, cx);
            })
        })
        .unwrap();
    cx.simulate_prompt_answer("Save");
    cx.run_until_parked();
    assert!(!cx.windows().contains(&handle));
    assert_eq!(std::fs::read_to_string(path).unwrap(), "modified = 1");
}

#[gpui_kit::test]
fn double_click_empty_tab_strip_creates_one_tab_but_tab_labels_do_not(cx: &mut TestAppContext) {
    let (handle, workspace) = workspace(cx);
    handle
        .update(cx, |_, window, cx| {
            window.render_frame(cx);
            let tab = window.find(("close-tab", 1usize)).bounds();
            let label = point(tab.left() - px(30.), tab.center().y);
            let empty = point(
                window.find("new-tab").bounds().left() - px(30.),
                tab.center().y,
            );
            for (position, click_count, count) in [(label, 2, 1), (empty, 1, 1), (empty, 2, 2)] {
                window.dispatch_event(
                    PlatformInput::MouseDown(MouseDownEvent {
                        button: MouseButton::Left,
                        position,
                        modifiers: Default::default(),
                        click_count,
                        first_mouse: false,
                    }),
                    cx,
                );
                window.dispatch_event(
                    PlatformInput::MouseUp(MouseUpEvent {
                        button: MouseButton::Left,
                        position,
                        modifiers: Default::default(),
                        click_count,
                    }),
                    cx,
                );
                window.render_frame(cx);
                assert_eq!(workspace.read(cx).buffers.len(), count);
            }
        })
        .unwrap();
}

#[gpui_kit::test]
fn comment_shortcut_preserves_unicode_selection_direction_and_undo(cx: &mut TestAppContext) {
    use gpui_kit::component::input::{Redo, Undo};
    cx.update(crate::app_menus::bind_keys);
    let (handle, workspace) = workspace(cx);
    let source = "    title = 'café 😀'\n    next = 1\n";
    let commented = "    # title = 'café 😀'\n    # next = 1\n";
    handle
        .update(cx, |_, window, cx| {
            workspace.update(cx, |this, cx| {
                this.buffers[0].editor.update(cx, |editor, cx| {
                    editor.set_value(source, window, cx);
                    editor.set_selected_range_with_direction(4..source.len(), true, cx);
                });
            })
        })
        .unwrap();
    let key = if cfg!(target_os = "macos") {
        "cmd-/"
    } else {
        "ctrl-/"
    };
    cx.simulate_keystrokes(handle, key);
    cx.run_until_parked();
    handle
        .update(cx, |_, _, cx| {
            let this = workspace.read(cx);
            let editor = this.buffers[0].editor.read(cx);
            assert_eq!(editor.value(), commented);
            assert_eq!(editor.selected_range(), 6..commented.len());
            assert!(editor.is_selection_reversed());
        })
        .unwrap();
    cx.simulate_keystrokes(handle, key);
    cx.run_until_parked();
    handle
        .update(cx, |_, _, cx| {
            assert_eq!(workspace.read(cx).source(0, cx), source)
        })
        .unwrap();
    cx.dispatch_action(handle, Undo);
    cx.run_until_parked();
    handle
        .update(cx, |_, _, cx| {
            assert_eq!(workspace.read(cx).source(0, cx), commented)
        })
        .unwrap();
    cx.dispatch_action(handle, Undo);
    cx.run_until_parked();
    handle
        .update(cx, |_, _, cx| {
            let editor = workspace.read(cx).buffers[0].editor.read(cx);
            assert_eq!(editor.value(), source);
            assert_eq!(editor.selected_range(), 4..source.len());
            assert!(editor.is_selection_reversed());
        })
        .unwrap();
    cx.dispatch_action(handle, Redo);
    cx.run_until_parked();
    handle
        .update(cx, |_, _, cx| {
            assert_eq!(workspace.read(cx).source(0, cx), commented)
        })
        .unwrap();
}

#[gpui_kit::test]
fn buffers_keep_independent_text_and_dirty_state(cx: &mut TestAppContext) {
    let (handle, workspace) = workspace(cx);
    handle
        .update(cx, |_, window, cx| {
            workspace.update(cx, |this, cx| {
                let first = this.current_id();
                this.buffers[0]
                    .editor
                    .update(cx, |editor, cx| editor.set_value("first = 1", window, cx));
                this.new_document(&NewDocument, window, cx);
                assert_ne!(this.current_id(), first);
                this.buffers[1]
                    .editor
                    .update(cx, |editor, cx| editor.set_value("second = 2", window, cx));
                this.previous_document(&PreviousDocument, window, cx);
                assert_eq!(this.source(this.active, cx), "first = 1");
                assert!(this.dirty(0, cx));
                assert!(this.dirty(1, cx));
            })
        })
        .unwrap();
}

#[gpui_kit::test]
fn duplicate_open_activates_existing_tab_without_losing_unsaved_changes(cx: &mut TestAppContext) {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("script.vpy");
    std::fs::write(&path, "original = 1").unwrap();
    let (handle, workspace) = workspace(cx);
    open_files(handle, &workspace, vec![path.clone()], cx);
    let id = cx.update(|cx| workspace.read(cx).current_id());
    handle
        .update(cx, |_, window, cx| {
            workspace.update(cx, |this, cx| {
                this.buffers[this.active]
                    .editor
                    .update(cx, |editor, cx| editor.set_value("edited = 2", window, cx));
                this.new_document(&NewDocument, window, cx);
                std::fs::write(&path, [0xff]).unwrap();
                this.open_paths(vec![path], window, cx);
            })
        })
        .unwrap();
    cx.run_until_parked();
    cx.update(|cx| {
        let this = workspace.read(cx);
        assert_eq!(this.buffers.len(), 2);
        assert_eq!(this.current_id(), id);
        assert_eq!(this.source(this.active, cx), "edited = 2");
    });
}

#[gpui_kit::test]
fn cancelled_close_keeps_buffer_and_discard_closes_only_requested_tab(cx: &mut TestAppContext) {
    let (handle, workspace) = workspace(cx);
    let id = handle
        .update(cx, |_, window, cx| {
            workspace.update(cx, |this, cx| {
                this.buffers[0]
                    .editor
                    .update(cx, |editor, cx| editor.set_value("changed = 1", window, cx));
                let id = this.current_id();
                this.new_document(&NewDocument, window, cx);
                this.request_close(CloseGoal::Tab(id), window, cx);
                id
            })
        })
        .unwrap();
    assert!(cx.has_pending_prompt());
    cx.simulate_prompt_answer("Cancel");
    cx.run_until_parked();
    handle
        .update(cx, |_, window, cx| {
            workspace.update(cx, |this, cx| {
                assert!(this.index(id).is_some());
                assert_eq!(this.buffers.len(), 2);
                this.request_close(CloseGoal::Tab(id), window, cx);
            })
        })
        .unwrap();
    cx.simulate_prompt_answer("Discard");
    cx.run_until_parked();
    handle
        .update(cx, |_, _, cx| {
            workspace.update(cx, |this, _| {
                assert!(this.index(id).is_none());
                assert_eq!(this.buffers.len(), 1);
            })
        })
        .unwrap();
}

fn save_all_fixture(
    cx: &mut TestAppContext,
) -> (tempfile::TempDir, AnyWindowHandle, Entity<Workspace>) {
    let dir = tempfile::tempdir().unwrap();
    let first = dir.path().join("first.vpy");
    let last = dir.path().join("last.vpy");
    std::fs::write(&first, "first = 1\n").unwrap();
    std::fs::write(&last, "last = 1\n").unwrap();
    let (handle, view) = workspace(cx);
    cx.update(crate::app_menus::bind_keys);
    open_files(handle, &view, vec![first], cx);
    handle
        .update(cx, |_, window, cx| {
            view.update(cx, |this, cx| this.new_document(&NewDocument, window, cx));
        })
        .unwrap();
    open_files(handle, &view, vec![last], cx);
    handle
        .update(cx, |_, window, cx| {
            view.update(cx, |this, cx| {
                this.new_document(&NewDocument, window, cx);
                for (index, source) in ["first = 2\n", "new = 2\n", "last = 2\n"]
                    .into_iter()
                    .enumerate()
                {
                    this.buffers[index]
                        .editor
                        .update(cx, |editor, cx| editor.set_value(source, window, cx));
                }
            })
        })
        .unwrap();
    (dir, handle, view)
}

fn invoke_save_all(handle: AnyWindowHandle, cx: &mut TestAppContext) {
    handle
        .update(cx, |_, window, cx| {
            window.render_frame(cx);
            window.press(
                if cfg!(target_os = "macos") {
                    "cmd-alt-s"
                } else {
                    "ctrl-alt-s"
                },
                cx,
            );
        })
        .unwrap();
    cx.run_until_parked();
}

#[gpui_kit::test]
fn save_all_saves_modified_tabs_skips_clean_untitled_and_keeps_active_tab(cx: &mut TestAppContext) {
    let (dir, handle, view) = save_all_fixture(cx);
    invoke_save_all(handle, cx);
    let new_path = dir.path().join("new.vpy");
    cx.simulate_new_path_selection(|_| Some(new_path.clone()));
    cx.run_until_parked();
    assert_eq!(
        std::fs::read_to_string(dir.path().join("first.vpy")).unwrap(),
        "first = 2\n"
    );
    assert_eq!(std::fs::read_to_string(new_path).unwrap(), "new = 2\n");
    assert_eq!(
        std::fs::read_to_string(dir.path().join("last.vpy")).unwrap(),
        "last = 2\n"
    );
    cx.update(|cx| {
        let this = view.read(cx);
        assert_eq!(this.active, 3);
        assert!(this.buffers[3].document.path.is_none());
        assert!(this.save_all.is_none());
        assert!(this.saving.is_empty());
        assert!(!this.has_changes(cx));
    });
}

#[gpui_kit::test]
fn save_all_stops_when_naming_an_untitled_tab_is_cancelled(cx: &mut TestAppContext) {
    let (dir, handle, view) = save_all_fixture(cx);
    invoke_save_all(handle, cx);
    cx.simulate_new_path_selection(|_| None);
    cx.run_until_parked();
    assert_eq!(
        std::fs::read_to_string(dir.path().join("first.vpy")).unwrap(),
        "first = 2\n"
    );
    assert_eq!(
        std::fs::read_to_string(dir.path().join("last.vpy")).unwrap(),
        "last = 1\n"
    );
    cx.update(|cx| {
        let this = view.read(cx);
        assert!(this.save_all.is_none());
        assert!(this.saving.is_empty());
        assert!(this.dirty(1, cx) && this.dirty(2, cx));
    });
}

#[gpui_kit::test]
fn save_all_does_not_replace_an_existing_destination(cx: &mut TestAppContext) {
    let (dir, handle, view) = save_all_fixture(cx);
    let destination = dir.path().join("existing.vpy");
    std::fs::write(&destination, "existing = 1\n").unwrap();
    invoke_save_all(handle, cx);
    cx.simulate_new_path_selection(|_| Some(destination.clone()));
    cx.run_until_parked();
    assert_eq!(
        std::fs::read_to_string(destination).unwrap(),
        "existing = 1\n"
    );
    assert_eq!(
        std::fs::read_to_string(dir.path().join("last.vpy")).unwrap(),
        "last = 1\n"
    );
    cx.update(|cx| {
        let this = view.read(cx);
        assert!(this.saving.is_empty() && this.save_all.is_none());
        assert!(this.buffers[1].document.path.is_none());
        assert!(
            this.error
                .as_deref()
                .unwrap()
                .starts_with("Save All stopped:")
        );
    });
}

#[gpui_kit::test]
fn save_all_stops_at_external_conflict_and_reveals_the_affected_tab(cx: &mut TestAppContext) {
    let (dir, handle, view) = save_all_fixture(cx);
    let first = dir.path().join("first.vpy");
    std::fs::write(&first, "external = 3\n").unwrap();
    invoke_save_all(handle, cx);
    assert_eq!(std::fs::read_to_string(first).unwrap(), "external = 3\n");
    assert_eq!(
        std::fs::read_to_string(dir.path().join("last.vpy")).unwrap(),
        "last = 1\n"
    );
    cx.update(|cx| {
        let this = view.read(cx);
        assert!(this.save_all.is_none());
        assert!(this.saving.is_empty());
        assert_eq!(this.active, 0);
        assert!(this.buffers[0].external.is_some());
        assert!(
            this.error
                .as_deref()
                .unwrap()
                .starts_with("Save All stopped:")
        );
        assert_eq!(this.source(0, cx), "first = 2\n");
    });
}

#[gpui_kit::test]
fn save_as_stays_bound_to_original_document_when_active_tab_changes(cx: &mut TestAppContext) {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("saved.vpy");
    let (handle, workspace) = workspace(cx);
    let id = handle
        .update(cx, |_, window, cx| {
            workspace.update(cx, |this, cx| {
                this.buffers[0].editor.update(cx, |editor, cx| {
                    editor.set_value("original = 1", window, cx)
                });
                let id = this.current_id();
                this.save_as(&SaveDocumentAs, window, cx);
                this.new_document(&NewDocument, window, cx);
                id
            })
        })
        .unwrap();
    cx.simulate_new_path_selection(|_| Some(path.clone()));
    cx.run_until_parked();
    handle
        .update(cx, |_, _, cx| {
            workspace.update(cx, |this, cx| {
                let index = this.index(id).unwrap();
                assert_eq!(
                    this.buffers[index].document.path.as_ref(),
                    Some(&path.canonicalize().unwrap())
                );
                assert!(!this.dirty(index, cx));
                assert!(this.buffers[this.active].document.path.is_none());
            })
        })
        .unwrap();
    assert_eq!(std::fs::read_to_string(path).unwrap(), "original = 1");
}

#[gpui_kit::test]
fn edits_during_async_save_remain_dirty(cx: &mut TestAppContext) {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("saved.vpy");
    let (handle, workspace) = workspace(cx);
    handle
        .update(cx, |_, window, cx| {
            workspace.update(cx, |this, cx| {
                this.buffers[0].editor.update(cx, |editor, cx| {
                    editor.set_value("snapshot = 1", window, cx)
                });
                this.write(this.current_id(), path.clone(), window, cx);
                this.buffers[0]
                    .editor
                    .update(cx, |editor, cx| editor.set_value("newer = 2", window, cx));
            })
        })
        .unwrap();
    cx.run_until_parked();
    assert_eq!(std::fs::read_to_string(path).unwrap(), "snapshot = 1");
    handle
        .update(cx, |_, _, cx| {
            workspace.update(cx, |this, cx| {
                assert!(this.dirty(0, cx));
                assert_eq!(this.source(0, cx), "newer = 2");
            })
        })
        .unwrap();
}

#[gpui_kit::test]
fn concurrent_saves_cannot_claim_same_file(cx: &mut TestAppContext) {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("same.vpy");
    let (handle, workspace) = workspace(cx);
    handle
        .update(cx, |_, window, cx| {
            workspace.update(cx, |this, cx| {
                this.buffers[0]
                    .editor
                    .update(cx, |editor, cx| editor.set_value("first = 1", window, cx));
                this.write(this.current_id(), path.clone(), window, cx);
                this.new_document(&NewDocument, window, cx);
                this.write(this.current_id(), path.clone(), window, cx);
                assert!(this.error.as_ref().unwrap().contains("already open"));
            })
        })
        .unwrap();
    cx.run_until_parked();
    assert_eq!(std::fs::read_to_string(path).unwrap(), "first = 1");
}

#[gpui_kit::test]
fn keyboard_new_creates_exactly_one_document(cx: &mut TestAppContext) {
    cx.update(crate::app_menus::bind_keys);
    let (handle, workspace) = workspace(cx);
    cx.simulate_keystrokes(
        handle,
        if cfg!(target_os = "macos") {
            "cmd-n"
        } else {
            "ctrl-n"
        },
    );
    cx.run_until_parked();
    handle
        .update(cx, |_, _, cx| {
            workspace.update(cx, |this, _| assert_eq!(this.buffers.len(), 2))
        })
        .unwrap();
}

#[cfg(unix)]
#[gpui_kit::test]
fn symlinked_scripts_keep_their_opened_path_and_save_through_to_the_target(
    cx: &mut TestAppContext,
) {
    use crate::app_menus::SaveDocument;
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().canonicalize().unwrap();
    std::fs::create_dir(root.join("real")).unwrap();
    let target = root.join("real/target.vpy");
    let link = root.join("link.vpy");
    std::fs::write(&target, "old = 1\n").unwrap();
    std::os::unix::fs::symlink(&target, &link).unwrap();
    let (handle, view) = workspace(cx);
    open_files(handle, &view, vec![link.clone()], cx);
    cx.update(|cx| {
        let this = view.read(cx);
        assert_eq!(this.buffers.len(), 1);
        let document = &this.buffers[0].document;
        assert_eq!(document.path.as_ref(), Some(&target));
        assert_eq!(document.alias.as_ref(), Some(&link));
        assert_eq!(document.name(), "link.vpy");
        assert_eq!(document.script_path(), Some(link.as_path()));
    });
    // The same file opened by its real name is the same tab.
    open_files(handle, &view, vec![target.clone()], cx);
    cx.update(|cx| assert_eq!(view.read(cx).buffers.len(), 1));
    handle
        .update(cx, |_, window, cx| {
            view.update(cx, |this, cx| {
                this.buffers[0]
                    .editor
                    .update(cx, |editor, cx| editor.set_value("new = 2\n", window, cx));
                this.save_document(&SaveDocument, window, cx);
            })
        })
        .unwrap();
    cx.run_until_parked();
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "new = 2\n");
    assert!(link.symlink_metadata().unwrap().file_type().is_symlink());
    assert_eq!(std::fs::read_link(&link).unwrap(), target);
    cx.update(|cx| {
        let this = view.read(cx);
        assert!(!this.dirty(0, cx));
        assert_eq!(this.buffers[0].document.alias.as_ref(), Some(&link));
    });
}
