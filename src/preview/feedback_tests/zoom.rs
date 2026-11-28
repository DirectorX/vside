use super::*;
use crate::preview::zoom::ZoomChoice;

fn open_zoom(cx: &mut TestAppContext, handle: AnyWindowHandle) {
    handle
        .update(cx, |_, window, cx| window.click("zoom", cx))
        .unwrap();
    cx.run_until_parked(); // Stock popover opens after pointer dispatch completes.
    handle
        .update(cx, |_, window, cx| window.render_frame(cx))
        .unwrap();
}
fn pick(cx: &mut TestAppContext, handle: AnyWindowHandle, index: usize) {
    open_zoom(cx, handle);
    handle
        .update(cx, |_, window, cx| {
            window.within("popup-menu").click(index, cx)
        })
        .unwrap();
    cx.run_until_parked();
}

#[gpui_kit::test]
fn zoom_menu_selects_directly_and_escape_keeps_current_view(cx: &mut TestAppContext) {
    let (handle, preview) = opened(cx);
    let generation = cx.update(|cx| preview.read(cx).generation);
    open_zoom(cx, handle);
    cx.update(|cx| assert_eq!(preview.read(cx).zoom, 0, "Opening must not cycle scale"));
    handle
        .update(cx, |_, window, cx| {
            window.within("popup-menu").click(3usize, cx)
        })
        .unwrap();
    cx.run_until_parked();
    cx.update(|cx| assert_eq!(preview.read(cx).zoom, 3));
    open_zoom(cx, handle);
    handle
        .update(cx, |_, window, cx| window.press("escape", cx))
        .unwrap();
    cx.run_until_parked();
    cx.update(|cx| assert_eq!(preview.read(cx).zoom, 3));
    pick(cx, handle, 1);
    cx.update(|cx| assert_eq!(preview.read(cx).zoom, 1));
    pick(cx, handle, 0);
    cx.update(|cx| {
        let state = preview.read(cx);
        assert_eq!(state.zoom, 0);
        assert_eq!(state.generation, generation);
        assert_eq!(state.shown, Some(4));
        assert!(state.error.is_none());
    });
}

#[gpui_kit::test]
fn crop_zoom_menu_preserves_custom_value_source_rect_and_normal_zoom(cx: &mut TestAppContext) {
    let (handle, preview) = opened(cx);
    let (rect, source) = handle
        .update(cx, |_, window, cx| {
            window.click("crop", cx);
            preview.update(cx, |this, cx| {
                this.select_zoom(ZoomChoice::Crop(20), window, cx)
            });
            (preview.read(cx).crop, preview.read(cx).pixels.clone())
        })
        .unwrap();
    pick(cx, handle, 4); // Current custom 20x.
    cx.update(|cx| assert_eq!(preview.read(cx).crop_zoom, 20));
    pick(cx, handle, 2); // Direct 4x preset.
    handle
        .update(cx, |_, window, cx| {
            assert_eq!(preview.read(cx).crop_zoom, 4);
            assert_eq!(preview.read(cx).crop, rect);
            assert_eq!(preview.read(cx).pixels, source);
            assert_eq!(preview.read(cx).zoom, 0);
            preview.update(cx, |this, cx| {
                this.select_zoom(ZoomChoice::View(3), window, cx)
            });
            assert_eq!(
                preview.read(cx).zoom,
                0,
                "Stale normal-menu choice ignored in crop mode"
            );
        })
        .unwrap();
}
