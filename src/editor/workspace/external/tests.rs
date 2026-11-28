use super::Watch;
use crate::{
    app_menus::{CloseDocument, SaveDocument},
    editor::{document::DiskState, workspace::Workspace},
};
use gpui_kit::{
    AnyWindowHandle, AppContext, Entity, TestAppContext, WindowOptions, init, open_window,
};
use std::path::PathBuf;

fn opened(
    cx: &mut TestAppContext,
    source: &str,
) -> (
    tempfile::TempDir,
    PathBuf,
    AnyWindowHandle,
    Entity<Workspace>,
) {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("script.vpy");
    std::fs::write(&path, source).unwrap();
    let path = path.canonicalize().unwrap();
    let (handle, view) = cx.update(|cx| {
        init(cx);
        open_window(WindowOptions::default(), cx, |window, cx| {
            cx.new(|cx| {
                let mut view = Workspace::new(window, cx);
                view.open_paths(vec![path.clone()], window, cx);
                view
            })
        })
        .unwrap()
    });
    cx.run_until_parked();
    (directory, path, handle, view)
}
fn scan(cx: &mut TestAppContext, handle: AnyWindowHandle, view: &Entity<Workspace>) {
    handle
        .update(cx, |_, window, cx| {
            view.update(cx, |this, cx| this.check_disk(window, cx))
        })
        .unwrap();
    cx.run_until_parked();
}
fn edit(cx: &mut TestAppContext, handle: AnyWindowHandle, view: &Entity<Workspace>, source: &str) {
    handle
        .update(cx, |_, window, cx| {
            view.update(cx, |this, cx| {
                this.buffers[0]
                    .editor
                    .update(cx, |editor, cx| editor.set_value(source, window, cx));
            })
        })
        .unwrap();
}

#[gpui_kit::test]
fn periodic_background_monitor_detects_changes_without_user_action(cx: &mut TestAppContext) {
    let (_directory, path, _handle, view) = opened(cx, "old = 1");
    std::fs::write(path, "new = 2").unwrap();
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(2));
    cx.run_until_parked();
    cx.update(|cx| assert_eq!(view.read(cx).source(0, cx), "new = 2"));
}

#[gpui_kit::test]
fn clean_reload_preserves_logical_cursor_and_is_undoable(cx: &mut TestAppContext) {
    use gpui_kit::component::input::Undo;
    let old = "one\ncafé 😀 = 1\nlast\n";
    let new = "much longer first line\ncafé 😀 = 2\nlast\n";
    let (_directory, path, handle, view) = opened(cx, old);
    handle
        .update(cx, |_, _, cx| {
            view.update(cx, |this, cx| {
                let cursor = old.find(" = ").unwrap();
                this.buffers[0].editor.update(cx, |editor, cx| {
                    editor.set_selected_range(cursor..cursor, cx)
                });
            })
        })
        .unwrap();
    std::fs::write(&path, new).unwrap();
    scan(cx, handle, &view);
    cx.update(|cx| {
        let this = view.read(cx);
        assert_eq!(this.source(0, cx), new);
        assert!(!this.dirty(0, cx));
        assert!(this.buffers[0].external.is_none());
        let cursor = new.find(" = ").unwrap();
        assert_eq!(
            this.buffers[0].editor.read(cx).selected_range(),
            cursor..cursor
        );
    });
    cx.dispatch_action(handle, Undo);
    cx.run_until_parked();
    cx.update(|cx| {
        assert_eq!(view.read(cx).source(0, cx), old);
        assert!(view.read(cx).dirty(0, cx));
    });
}

#[gpui_kit::test]
fn keep_mine_acknowledges_one_version_and_save_rechecks_for_new_edits(cx: &mut TestAppContext) {
    let (_directory, path, handle, view) = opened(cx, "original = 1");
    edit(cx, handle, &view, "mine = 2");
    std::fs::write(&path, "external = 3").unwrap();
    scan(cx, handle, &view);
    handle
        .update(cx, |_, _, cx| {
            view.update(cx, |this, cx| {
                assert_eq!(this.source(0, cx), "mine = 2");
                assert!(this.buffers[0].external.is_some());
                this.compare_disk(this.current_id(), cx);
                this.keep_mine(this.current_id(), cx);
                assert!(this.dirty(0, cx));
            })
        })
        .unwrap();
    let comparison = cx.update(|cx| view.read(cx).buffers[0].comparison.unwrap());
    assert_eq!(cx.windows().len(), 2);
    cx.dispatch_action(comparison, crate::app_menus::CloseDocument);
    cx.run_until_parked();
    assert!(cx.windows().contains(&handle));
    assert!(!cx.windows().contains(&comparison));
    std::fs::write(&path, "changed again = 4").unwrap();
    handle
        .update(cx, |_, window, cx| {
            view.update(cx, |this, cx| this.save_document(&SaveDocument, window, cx))
        })
        .unwrap();
    cx.run_until_parked();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "changed again = 4");
    handle
        .update(cx, |_, window, cx| {
            view.update(cx, |this, cx| {
                assert!(this.buffers[0].external.is_some());
                this.keep_mine(this.current_id(), cx);
                this.save_document(&SaveDocument, window, cx);
            })
        })
        .unwrap();
    cx.run_until_parked();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "mine = 2");
    cx.update(|cx| assert!(!view.read(cx).dirty(0, cx)));
}

#[gpui_kit::test]
fn close_checks_missing_file_even_before_monitor_and_recreate_is_explicit(cx: &mut TestAppContext) {
    let (_directory, path, handle, view) = opened(cx, "only_copy = 1");
    std::fs::remove_file(&path).unwrap();
    handle
        .update(cx, |_, window, cx| {
            view.update(cx, |this, cx| {
                this.close_document(&CloseDocument, window, cx)
            })
        })
        .unwrap();
    cx.run_until_parked();
    assert!(cx.has_pending_prompt());
    cx.simulate_prompt_answer("Cancel");
    cx.run_until_parked();
    assert!(cx.windows().contains(&handle));
    handle
        .update(cx, |_, window, cx| {
            view.update(cx, |this, cx| {
                assert_eq!(this.source(0, cx), "only_copy = 1");
                assert!(this.dirty(0, cx));
                this.save_document(&SaveDocument, window, cx);
            })
        })
        .unwrap();
    cx.run_until_parked();
    assert!(!path.exists());
    handle
        .update(cx, |_, window, cx| {
            view.update(cx, |this, cx| {
                this.keep_mine(this.current_id(), cx);
                this.save_document(&SaveDocument, window, cx);
            })
        })
        .unwrap();
    cx.run_until_parked();
    assert_eq!(std::fs::read_to_string(path).unwrap(), "only_copy = 1");
}

#[gpui_kit::test]
fn reload_requires_confirmation_and_never_drops_newer_typing(cx: &mut TestAppContext) {
    let (_directory, path, handle, view) = opened(cx, "original");
    edit(cx, handle, &view, "mine");
    std::fs::write(&path, "external").unwrap();
    scan(cx, handle, &view);
    handle
        .update(cx, |_, window, cx| {
            view.update(cx, |this, cx| {
                this.reload_disk(this.current_id(), window, cx)
            })
        })
        .unwrap();
    assert!(cx.has_pending_prompt());
    edit(cx, handle, &view, "newer typing");
    cx.simulate_prompt_answer("Reload");
    cx.run_until_parked();
    cx.update(|cx| {
        assert_eq!(view.read(cx).source(0, cx), "newer typing");
        assert!(view.read(cx).error.as_ref().unwrap().contains("cancelled"));
    });
    handle
        .update(cx, |_, window, cx| {
            view.update(cx, |this, cx| {
                this.reload_disk(this.current_id(), window, cx)
            })
        })
        .unwrap();
    cx.simulate_prompt_answer("Reload");
    cx.run_until_parked();
    cx.update(|cx| {
        assert_eq!(view.read(cx).source(0, cx), "external");
        assert!(!view.read(cx).dirty(0, cx));
    });
}

#[gpui_kit::test]
fn invalid_utf8_keeps_memory_and_blocks_unacknowledged_overwrite(cx: &mut TestAppContext) {
    let (_directory, path, handle, view) = opened(cx, "readable = 1");
    std::fs::write(&path, [0xff, 0, 0xfe]).unwrap();
    scan(cx, handle, &view);
    handle
        .update(cx, |_, window, cx| {
            view.update(cx, |this, cx| {
                assert_eq!(this.source(0, cx), "readable = 1");
                assert!(this.dirty(0, cx));
                this.save_document(&SaveDocument, window, cx);
            })
        })
        .unwrap();
    cx.run_until_parked();
    assert_eq!(std::fs::read(&path).unwrap(), [0xff, 0, 0xfe]);
}

#[gpui_kit::test]
fn old_scan_cannot_clear_a_newer_missing_file_warning(cx: &mut TestAppContext) {
    let (_directory, path, handle, view) = opened(cx, "original");
    handle
        .update(cx, |_, window, cx| {
            view.update(cx, |this, cx| {
                let doc = &this.buffers[0].document;
                let watch = Watch {
                    id: doc.id,
                    path,
                    revision: doc.revision,
                    limit: doc.disk.as_ref().unwrap().read_limit(),
                };
                let old = doc.disk.clone().unwrap();
                this.observe_disk(watch.id, DiskState::Missing, false, window, cx);
                this.apply_disk_scan(vec![(watch, old)], window, cx);
                assert!(this.dirty(0, cx));
                assert!(matches!(this.buffers[0].external, Some(DiskState::Missing)));
            })
        })
        .unwrap();
}

#[gpui_kit::test]
fn save_as_needs_explicit_replace_and_rechecks_after_confirmation(cx: &mut TestAppContext) {
    let (_directory, path, handle, view) = opened(cx, "original");
    let target = path.with_file_name("existing.vpy");
    std::fs::write(&target, "other").unwrap();
    handle
        .update(cx, |_, window, cx| {
            view.update(cx, |this, cx| {
                this.write(this.current_id(), target.clone(), window, cx)
            })
        })
        .unwrap();
    cx.run_until_parked();
    assert!(cx.has_pending_prompt());
    std::fs::write(&target, "changed during prompt").unwrap();
    cx.simulate_prompt_answer("Replace");
    cx.run_until_parked();
    assert!(
        cx.has_pending_prompt(),
        "new destination version needs a new decision"
    );
    cx.simulate_prompt_answer("Cancel");
    cx.run_until_parked();
    assert_eq!(
        std::fs::read_to_string(target).unwrap(),
        "changed during prompt"
    );
    cx.update(|cx| assert_eq!(view.read(cx).buffers[0].document.path.as_ref(), Some(&path)));
}

#[cfg(unix)]
#[gpui_kit::test]
fn ordinary_save_does_not_canonicalize_a_replacement_leaf_symlink(cx: &mut TestAppContext) {
    let (_directory, path, handle, view) = opened(cx, "original");
    let other = path.with_file_name("other.vpy");
    std::fs::write(&other, "other").unwrap();
    std::fs::remove_file(&path).unwrap();
    std::os::unix::fs::symlink(&other, &path).unwrap();
    edit(cx, handle, &view, "mine");
    handle
        .update(cx, |_, window, cx| {
            view.update(cx, |this, cx| this.save_document(&SaveDocument, window, cx))
        })
        .unwrap();
    cx.run_until_parked();
    assert_eq!(std::fs::read_to_string(other).unwrap(), "other");
    assert!(path.symlink_metadata().unwrap().file_type().is_symlink());
}
