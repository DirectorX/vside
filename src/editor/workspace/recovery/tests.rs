use crate::editor::{
    document::DiskState,
    recovery::{Recovery, Snapshot, Store, Tab},
    workspace::{CloseGoal, STARTER, Workspace},
};
use gpui_kit::{
    AnyWindowHandle, AppContext, Entity, TestAppContext, WindowOptions, init, open_window,
};

fn setup(
    cx: &mut TestAppContext,
    pending: Option<Snapshot>,
) -> (tempfile::TempDir, AnyWindowHandle, Entity<Workspace>) {
    let directory = tempfile::tempdir().unwrap();
    let (store, _) = Store::open(directory.path().into()).unwrap();
    let (handle, view) = cx.update(|cx| {
        init(cx);
        cx.set_global(Recovery { store, pending });
        open_window(WindowOptions::default(), cx, |window, cx| {
            cx.new(|cx| Workspace::new(window, cx))
        })
        .unwrap()
    });
    cx.run_until_parked();
    (directory, handle, view)
}
fn tab(source: &str) -> Tab {
    Tab {
        path: None,
        alias: None,
        untitled: 7,
        source: Some(source.into()),
        saved: STARTER.into(),
        disk: None,
        unavailable: false,
        selection: 0..0,
        reversed: false,
        scroll: [0., 0.],
    }
}
fn session(directory: &std::path::Path) -> serde_json::Value {
    serde_json::from_slice(&std::fs::read(directory.join("session.json")).unwrap()).unwrap()
}

#[gpui_kit::test]
fn reference_restore_keeps_edits_made_while_reading_disk(cx: &mut TestAppContext) {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("source.vpy");
    std::fs::write(&path, "restored = 1").unwrap();
    let mut reference = tab("");
    reference.path = Some(path);
    reference.source = None;
    let (store, _) = Store::open(directory.path().join("recovery")).unwrap();
    let (handle, view) = cx.update(|cx| {
        init(cx);
        cx.set_global(Recovery {
            store,
            pending: Some(Snapshot {
                active: 0,
                tabs: vec![reference],
            }),
        });
        open_window(WindowOptions::default(), cx, |window, cx| {
            cx.new(|cx| Workspace::new(window, cx))
        })
        .unwrap()
    });
    handle
        .update(cx, |_, window, cx| {
            view.update(cx, |this, cx| {
                assert!(this.restoring);
                this.checkpoint_session(window, cx);
                assert!(
                    !this.recovery_busy,
                    "do not overwrite recovery while references are pending"
                );
                this.buffers[0]
                    .editor
                    .update(cx, |editor, cx| editor.set_value("keep = 2", window, cx));
            });
        })
        .unwrap();
    cx.run_until_parked();
    cx.update(|cx| {
        let this = view.read(cx);
        assert!(!this.restoring);
        assert_eq!(this.buffers.len(), 2);
        assert_eq!(this.source(0, cx), "keep = 2");
        assert_eq!(this.source(1, cx), "restored = 1");
    });
}

#[gpui_kit::test]
fn durable_close_waits_for_a_new_background_open(cx: &mut TestAppContext) {
    let (directory, handle, view) = setup(cx, None);
    let path = directory.path().join("opened.vpy");
    std::fs::write(&path, "opened = 1").unwrap();
    handle
        .update(cx, |_, window, cx| {
            view.update(cx, |this, cx| {
                this.request_close(CloseGoal::Window, window, cx);
                assert!(this.recovery_finishing);
                this.open_paths(vec![path], window, cx);
                assert!(this.opening);
                this.advance_close(window, cx);
            });
        })
        .unwrap();
    cx.run_until_parked();
    assert!(cx.windows().is_empty());
    assert_eq!(
        session(directory.path())["tabs"].as_array().unwrap().len(),
        0
    );
}

#[gpui_kit::test]
fn reference_restore_rejects_oversized_files(cx: &mut TestAppContext) {
    let file = tempfile::NamedTempFile::new().unwrap();
    file.as_file().set_len(32 * 1024 * 1024 + 1).unwrap();
    let mut reference = tab("");
    reference.path = Some(file.path().canonicalize().unwrap());
    reference.source = None;
    let (_directory, _handle, view) = setup(
        cx,
        Some(Snapshot {
            active: 0,
            tabs: vec![reference],
        }),
    );
    cx.update(|cx| {
        let this = view.read(cx);
        assert_eq!(this.source(0, cx), STARTER);
        assert!(this.error.as_ref().unwrap().contains("32 MiB"));
    });
}

#[gpui_kit::test]
fn crash_restore_keeps_unsaved_source_identity_selection_and_dirty_state(cx: &mut TestAppContext) {
    let mut restored = tab("π = 3\n");
    restored.selection = 0..2;
    restored.reversed = true;
    let (_directory, handle, view) = setup(
        cx,
        Some(Snapshot {
            active: 0,
            tabs: vec![restored],
        }),
    );
    cx.update(|cx| {
        let this = view.read(cx);
        assert_eq!(this.buffers.len(), 1);
        assert_eq!(this.source(0, cx), "π = 3\n");
        assert!(this.dirty(0, cx));
        assert_eq!(this.buffers[0].document.name(), "Untitled-7.vpy");
        assert_eq!(this.buffers[0].editor.read(cx).selected_range(), 0..2);
        assert!(this.buffers[0].editor.read(cx).is_selection_reversed());
    });
    handle
        .update(cx, |_, window, cx| {
            view.update(cx, |this, cx| {
                this.new_document(&crate::app_menus::NewDocument, window, cx);
                assert_eq!(this.buffers[1].document.name(), "Untitled-8.vpy");
            })
        })
        .unwrap();
}

#[gpui_kit::test]
fn restored_named_edits_keep_original_disk_baseline_and_conflict(cx: &mut TestAppContext) {
    let file = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(file.path(), "external = 3").unwrap();
    let path = file.path().canonicalize().unwrap();
    let mut restored = tab("mine = 2");
    restored.path = Some(path.clone());
    restored.disk = Some(DiskState::Present(std::sync::Arc::from(
        &b"original = 1"[..],
    )));
    let (_directory, _handle, view) = setup(
        cx,
        Some(Snapshot {
            active: 0,
            tabs: vec![restored],
        }),
    );
    cx.update(|cx| {
        let this = view.read(cx);
        assert_eq!(this.source(0, cx), "mine = 2");
        assert!(this.dirty(0, cx));
        assert!(this.buffers[0].external.is_some());
        assert_eq!(std::fs::read_to_string(path).unwrap(), "external = 3");
    });
}

#[gpui_kit::test]
fn periodic_checkpoint_and_explicit_discard_remove_recoverable_text(cx: &mut TestAppContext) {
    let (directory, handle, view) = setup(cx, None);
    handle
        .update(cx, |_, window, cx| {
            view.update(cx, |this, cx| {
                this.buffers[0].editor.update(cx, |editor, cx| {
                    editor.set_value("private edits", window, cx)
                });
            })
        })
        .unwrap();
    cx.run_until_parked();
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    assert_eq!(
        session(directory.path())["tabs"][0]["source"],
        "private edits"
    );
    handle
        .update(cx, |_, window, cx| {
            view.update(cx, |this, cx| {
                this.request_close(CloseGoal::Window, window, cx)
            })
        })
        .unwrap();
    cx.run_until_parked();
    cx.simulate_prompt_answer("Discard");
    cx.run_until_parked();
    assert!(!cx.windows().contains(&handle));
    assert_eq!(session(directory.path())["tabs"], serde_json::json!([]));
}

#[gpui_kit::test]
fn quit_remembers_paths_but_not_discarded_text_and_cancel_keeps_session(cx: &mut TestAppContext) {
    let file = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(file.path(), "on_disk = 1").unwrap();
    let mut restored = tab("unsaved = 2");
    restored.path = Some(file.path().canonicalize().unwrap());
    restored.disk = Some(DiskState::Present(std::sync::Arc::from(
        &b"on_disk = 1"[..],
    )));
    let (directory, handle, view) = setup(
        cx,
        Some(Snapshot {
            active: 0,
            tabs: vec![restored],
        }),
    );
    let quit = |cx: &mut TestAppContext| {
        handle
            .update(cx, |_, window, cx| {
                view.update(cx, |this, cx| {
                    this.request_close(CloseGoal::Quit, window, cx)
                })
            })
            .unwrap();
        cx.run_until_parked();
    };
    quit(cx);
    cx.simulate_prompt_answer("Cancel");
    cx.run_until_parked();
    cx.update(|cx| assert!(view.read(cx).closing.is_none()));
    quit(cx);
    cx.simulate_prompt_answer("Discard");
    cx.run_until_parked();
    let state = session(directory.path());
    assert_eq!(state["tabs"].as_array().unwrap().len(), 1);
    assert!(state["tabs"][0]["source"].is_null());
    assert!(state["tabs"][0]["disk"].is_null());
    assert_eq!(state["tabs"][0]["saved"], "");
    assert_eq!(std::fs::read_to_string(file.path()).unwrap(), "on_disk = 1");
}

#[gpui_kit::test]
fn normal_session_reopens_latest_disk_and_restore_is_only_consumed_once(cx: &mut TestAppContext) {
    let file = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(file.path(), "new_disk = 4").unwrap();
    let mut reference = tab("");
    reference.path = Some(file.path().canonicalize().unwrap());
    reference.source = None;
    let (_directory, handle, view) = setup(
        cx,
        Some(Snapshot {
            active: 0,
            tabs: vec![reference],
        }),
    );
    cx.update(|cx| {
        assert_eq!(view.read(cx).source(0, cx), "new_disk = 4");
        assert!(!view.read(cx).dirty(0, cx));
        assert!(cx.global::<Recovery>().pending.is_none());
    });
    handle
        .update(cx, |_, window, cx| {
            view.update(cx, |this, cx| {
                this.request_close(CloseGoal::Window, window, cx)
            })
        })
        .unwrap();
    cx.run_until_parked();
    assert!(!cx.windows().contains(&handle));
}

#[gpui_kit::test]
fn closing_middle_tab_keeps_survivor_order_and_active_neighbor(cx: &mut TestAppContext) {
    let tabs = (7..=9)
        .map(|untitled| Tab {
            untitled,
            ..tab(STARTER)
        })
        .collect();
    let (directory, handle, view) = setup(cx, Some(Snapshot { active: 1, tabs }));
    handle
        .update(cx, |_, window, cx| {
            view.update(cx, |this, cx| {
                this.request_close(CloseGoal::Tab(this.current_id()), window, cx);
            })
        })
        .unwrap();
    cx.run_until_parked();
    cx.update(|cx| {
        let this = view.read(cx);
        assert_eq!(this.active, 1);
        assert_eq!(this.buffers[1].document.untitled, 9);
    });
    let snapshot = session(directory.path());
    assert_eq!(snapshot["active"], 1);
    assert_eq!(snapshot["tabs"][0]["untitled"], 7);
    assert_eq!(snapshot["tabs"][1]["untitled"], 9);
}

#[gpui_kit::test]
fn quit_discard_does_not_resurrect_untitled_text(cx: &mut TestAppContext) {
    let (directory, handle, view) = setup(
        cx,
        Some(Snapshot {
            active: 0,
            tabs: vec![tab("discard this")],
        }),
    );
    handle
        .update(cx, |_, window, cx| {
            view.update(cx, |this, cx| {
                this.request_close(CloseGoal::Quit, window, cx)
            })
        })
        .unwrap();
    cx.run_until_parked();
    cx.simulate_prompt_answer("Discard");
    cx.run_until_parked();
    assert_eq!(session(directory.path())["tabs"], serde_json::json!([]));
}

#[gpui_kit::test]
fn typing_during_close_checkpoint_is_not_silently_lost(cx: &mut TestAppContext) {
    let (_directory, handle, view) = setup(cx, None);
    handle
        .update(cx, |_, window, cx| {
            view.update(cx, |this, cx| {
                this.request_close(CloseGoal::Window, window, cx);
                assert!(this.recovery_finishing);
                this.buffers[0].editor.update(cx, |editor, cx| {
                    editor.set_value("newer typing", window, cx)
                });
            })
        })
        .unwrap();
    cx.run_until_parked();
    assert!(cx.windows().contains(&handle));
    cx.simulate_prompt_answer("Cancel");
    cx.run_until_parked();
    cx.update(|cx| assert_eq!(view.read(cx).source(0, cx), "newer typing"));
}

#[gpui_kit::test]
fn save_picker_started_during_close_checkpoint_keeps_window_alive(cx: &mut TestAppContext) {
    let (_directory, handle, view) = setup(cx, None);
    handle
        .update(cx, |_, window, cx| {
            view.update(cx, |this, cx| {
                this.request_close(CloseGoal::Window, window, cx);
                assert!(this.recovery_finishing);
                this.save(this.current_id(), true, window, cx);
            })
        })
        .unwrap();
    cx.run_until_parked();
    assert!(cx.windows().contains(&handle));
    cx.simulate_new_path_selection(|_| None);
    cx.run_until_parked();
    assert!(cx.windows().contains(&handle));
    cx.update(|cx| assert!(view.read(cx).closing.is_none()));
}

#[gpui_kit::test]
fn superseded_close_resumes_new_request_and_republishes_live_data_after_cancel(
    cx: &mut TestAppContext,
) {
    let file = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(file.path(), "baseline").unwrap();
    let mut restored = tab("do not lose");
    restored.path = Some(file.path().canonicalize().unwrap());
    restored.disk = Some(DiskState::Present(std::sync::Arc::from(&b"baseline"[..])));
    let (directory, handle, view) = setup(
        cx,
        Some(Snapshot {
            active: 0,
            tabs: vec![restored],
        }),
    );
    handle
        .update(cx, |_, window, cx| {
            view.update(cx, |this, cx| this.checkpoint_session(window, cx))
        })
        .unwrap();
    cx.run_until_parked();
    handle
        .update(cx, |_, window, cx| {
            view.update(cx, |this, cx| {
                this.close_serial += 1;
                let serial = this.close_serial;
                let id = this.current_id();
                this.closing = Some(crate::editor::workspace::CloseRequest {
                    serial,
                    goal: CloseGoal::Quit,
                    discarded: [(id, this.source(0, cx))].into(),
                    checked_disk: Default::default(),
                });
                assert!(this.finish_recovery_before_close(CloseGoal::Quit, serial, window, cx));
                this.closing = None; // Save picker cancellation while the checkpoint is pending.
                this.request_close(CloseGoal::Window, window, cx);
            })
        })
        .unwrap();
    cx.run_until_parked();
    cx.simulate_prompt_answer("Cancel");
    cx.run_until_parked();
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    assert!(cx.windows().contains(&handle));
    assert_eq!(
        session(directory.path())["tabs"][0]["source"],
        "do not lose"
    );
}

#[gpui_kit::test]
fn failed_durable_close_checkpoint_keeps_document_open(cx: &mut TestAppContext) {
    let (directory, handle, view) = setup(cx, None);
    std::fs::create_dir(directory.path().join("session.json")).unwrap();
    handle
        .update(cx, |_, window, cx| {
            view.update(cx, |this, cx| {
                this.request_close(CloseGoal::Window, window, cx)
            })
        })
        .unwrap();
    cx.run_until_parked();
    assert!(cx.windows().contains(&handle));
    cx.update(|cx| {
        let this = view.read(cx);
        assert!(this.closing.is_none());
        assert!(this.error.as_ref().unwrap().contains("Close cancelled"));
    });
}
