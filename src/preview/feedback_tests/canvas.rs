use super::*;
use gpui_kit::{point, px, size};

#[gpui_kit::test]
fn inspector_drag_keeps_canvas_reachable_and_remembers_width(cx: &mut TestAppContext) {
    let (handle, preview) = opened(cx);
    cx.simulate_window_resize(handle, size(px(1000.), px(600.)));
    handle
        .update(cx, |_, window, cx| {
            window.click("properties", cx);
            window.render_frame(cx);
            let initial = window.find("preview-inspector").bounds();
            assert_eq!(initial.size.width, px(280.));
            let start = window.find("preview-inspector-divider").bounds().center();
            window.drag(start, point(start.x - px(160.), start.y), cx);
            window.render_frame(cx);
            let widened = window.find("preview-inspector").bounds();
            assert!(widened.size.width >= px(420.));
            let canvas = window.find("preview-canvas").bounds();
            assert!(canvas.right() <= widened.left());
            assert_eq!(canvas, window.find("preview-frame").bounds());
            window.click("close-inspector", cx);
            window.click("display-settings", cx);
            window.render_frame(cx);
            assert_eq!(window.find("preview-inspector").bounds(), widened);
            window.click("crop", cx);
            window.render_frame(cx);
            assert!(
                window.find("preview-canvas").bounds().right()
                    <= window.find("preview-inspector").bounds().left()
            );
        })
        .unwrap();
    cx.simulate_window_resize(handle, size(px(600.), px(350.)));
    handle
        .update(cx, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(
                window.find("preview-inspector").bounds().size.width,
                px(280.)
            );
            assert!(window.find("preview-canvas").bounds().size.width >= px(300.));
            assert!(preview.read(cx).inspector_width >= px(420.));
        })
        .unwrap();
}

#[gpui_kit::test]
fn empty_canvas_offers_refresh_but_does_not_replace_loading_or_frames(cx: &mut TestAppContext) {
    let (handle, view) = opened(cx);
    let refreshes = std::rc::Rc::new(std::cell::Cell::new(0));
    let seen = refreshes.clone();
    cx.update(|cx| {
        cx.subscribe(&view, move |_, _: &super::super::RefreshPreview, _| {
            seen.set(seen.get() + 1)
        })
        .detach()
    });
    handle
        .update(cx, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("preview-empty").is_none());
            view.update(cx, |this, cx| {
                this.image = None;
                this.pixels = None;
                this.loading = true;
                cx.notify();
            });
            window.render_frame(cx);
            assert!(window.try_find("preview-empty").is_none());
            view.update(cx, |this, cx| {
                this.reject_refresh("Test failure".into(), cx);
            });
            window.render_frame(cx);
            window.find("preview-empty");
            window.find("preview-error");
            window.click("refresh-empty-preview", cx);
        })
        .unwrap();
    assert_eq!(refreshes.get(), 1);
}
