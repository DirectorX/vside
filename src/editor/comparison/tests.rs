use super::{Comparison, snapshot_editor};
use crate::app_menus::{CloseDocument, SaveDocument, SaveDocumentAs};
use gpui_kit::{
    App, AppContext, EntityInputHandler, TestAppContext, WindowOptions, init, open_window,
};
use std::{cell::Cell, rc::Rc};

#[gpui_kit::test]
fn comparisons_are_read_only_and_save_does_not_reach_other_documents(cx: &mut TestAppContext) {
    let saves = Rc::new(Cell::new(0));
    let closes = Rc::new(Cell::new(0));
    let (handle, view) = cx.update(|cx| {
        init(cx);
        let counter = closes.clone();
        cx.on_action(move |_: &CloseDocument, _: &mut App| counter.set(counter.get() + 1));
        let counter = saves.clone();
        cx.on_action(move |_: &SaveDocument, _: &mut App| counter.set(counter.get() + 1));
        let counter = saves.clone();
        cx.on_action(move |_: &SaveDocumentAs, _: &mut App| counter.set(counter.get() + 1));
        open_window(WindowOptions::default(), cx, |window, cx| {
            cx.new(|cx| Comparison {
                name: "script.vpy".into(),
                mine: snapshot_editor("mine".into(), window, cx),
                disk: snapshot_editor("disk".into(), window, cx),
                focus: cx.focus_handle(),
            })
        })
        .unwrap()
    });
    handle
        .update(cx, |_, window, cx| {
            view.update(cx, |this, cx| this.focus.focus(window, cx));
            for state in [view.read(cx).mine.clone(), view.read(cx).disk.clone()] {
                state.update(cx, |state, cx| {
                    state.replace_text_in_range(Some(0..0), "bad", window, cx);
                    state.open_search(true, cx);
                    assert!(state.search_session().open);
                    assert!(!state.search_session().replace_mode);
                    state.set_search_query("i", false, cx);
                    assert_eq!(state.search_session().matcher.matched_ranges().len(), 1);
                    assert_eq!(state.replace_all_search_matches("bad", window, cx), 0);
                });
            }
            assert_eq!(view.read(cx).mine.read(cx).value(), "mine");
            assert_eq!(view.read(cx).disk.read(cx).value(), "disk");
        })
        .unwrap();
    cx.dispatch_action(handle, SaveDocument);
    cx.dispatch_action(handle, SaveDocumentAs);
    assert_eq!(saves.get(), 0);
    cx.dispatch_action(handle, CloseDocument);
    cx.run_until_parked();
    assert!(!cx.windows().contains(&handle));
    assert_eq!(closes.get(), 0);
}
