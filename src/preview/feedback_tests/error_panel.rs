use super::*;

#[gpui_kit::test]
fn failed_preview_keeps_frame_and_exposes_error_details(cx: &mut TestAppContext) {
    let (handle, preview) = opened(cx);
    let raw = "Script evaluation failed\nTraceback (most recent call last):\n    raise ValueError('test')\nValueError: test";
    handle
        .update(cx, |_, window, cx| {
            preview.update(cx, |this, cx| {
                this.reject_refresh(raw.into(), cx);
                this.script_error_line = Some(2);
            });
            window.render_frame(cx);
            let frame = window.find("preview-frame").bounds();
            let panel = window.find("preview-error").bounds();
            assert!(frame.bottom() <= panel.top());
            assert!(window.try_find("preview-error-traceback").is_none());
            window.find("preview-script-error");
            window.click("preview-copy-error", cx);
            assert_eq!(
                cx.read_from_clipboard()
                    .and_then(|item| item.text())
                    .as_deref(),
                Some(raw)
            );
            window.click(("trigger", 0_usize), cx);
            window.render_frame(cx);
            assert!(preview.read(cx).error_details_open);
            window.find("preview-error-traceback");
            assert_eq!(preview.read(cx).shown, Some(4));
            preview.update(cx, |this, cx| {
                this.source_changed((*snapshot("new edits")).clone(), cx)
            });
            window.render_frame(cx);
            assert!(window.try_find("preview-script-error").is_none());
        })
        .unwrap();
}
