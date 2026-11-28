use super::*;
use gpui_kit::Focusable;

#[gpui_kit::test]
fn invalid_frame_jump_stays_local_until_corrected(cx: &mut TestAppContext) {
    let (handle, preview) = opened(cx);
    handle
        .update(cx, |_, window, cx| {
            preview.update(cx, |this, cx| {
                this.session = None;
                this.error = Some("Existing preview notice".into());
                this.sync_timeline(window, cx);
            });
            let jump = preview.read(cx).jump.clone();
            jump.read(cx).focus_handle(cx).focus(window, cx);
        })
        .unwrap();
    let submit = |text: &str, cx: &mut TestAppContext| {
        handle
            .update(cx, |_, window, cx| {
                let jump = preview.read(cx).jump.clone();
                jump.update(cx, |input, cx| input.set_value(text, window, cx));
            })
            .unwrap();
        cx.run_until_parked();
        handle
            .update(cx, |_, window, cx| window.press("enter", cx))
            .unwrap();
        cx.run_until_parked();
    };
    for invalid in ["-1", "bad", "10", "999999999999999999999999999999"] {
        submit(invalid, cx);
        handle
            .update(cx, |_, window, cx| {
                window.render_frame(cx);
                let state = preview.read(cx);
                assert_eq!(state.desired, 4);
                assert_eq!(state.shown, Some(4));
                assert_eq!(state.error.as_deref(), Some("Existing preview notice"));
                assert!(state.jump_invalid, "{invalid}");
                let error = window.find("preview-frame-jump-error").bounds();
                let bar = window.find("title-bar").bounds();
                assert!(
                    error.top() >= bar.bottom(),
                    "error {error:?}, title bar {bar:?}"
                );
            })
            .unwrap();
    }
    submit(" 9 ", cx);
    handle
        .update(cx, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.find_all("preview-frame-jump-error").is_empty());
            assert_eq!(preview.read(cx).desired, 9);
            assert!(!preview.read(cx).jump_invalid);
        })
        .unwrap();
}

#[gpui_kit::test]
fn frame_jump_input_owns_arrows_and_space(cx: &mut TestAppContext) {
    let (handle, preview) = opened(cx);
    handle
        .update(cx, |_, window, cx| {
            let jump = preview.read(cx).jump.clone();
            jump.read(cx).focus_handle(cx).focus(window, cx);
            window.press("left", cx);
            window.press("right", cx);
            window.press("space", cx);
            let state = preview.read(cx);
            assert_eq!(state.desired, 4);
            assert!(!state.playing);
            assert!(jump.read(cx).focus_handle(cx).is_focused(window));
        })
        .unwrap();
}

#[gpui_kit::test]
fn modified_arrows_and_space_do_not_control_playback(cx: &mut TestAppContext) {
    let (handle, preview) = opened(cx);
    handle
        .update(cx, |_, window, cx| {
            preview.update(cx, |this, cx| {
                this.session = None;
                this.focus.focus(window, cx);
            });
            for key in ["alt-left", "shift-right", "ctrl-space"] {
                window.press(key, cx);
                assert_eq!(preview.read(cx).desired, 4, "{key} must not seek");
                assert!(!preview.read(cx).playing, "{key} must not play");
            }
            window.press("right", cx);
            assert_eq!(preview.read(cx).desired, 5);
            window.press("space", cx);
            assert!(preview.read(cx).playing);
            preview.update(cx, |this, _| this.stop());
        })
        .unwrap();
}

#[gpui_kit::test]
fn frame_buttons_keep_player_keyboard_focus(cx: &mut TestAppContext) {
    let (handle, preview) = opened(cx);
    handle
        .update(cx, |_, window, cx| {
            preview.update(cx, |this, cx| {
                this.session = None; // Navigation test, no decode worker.
                this.focus.focus(window, cx);
            });
            window.click("next", cx);
            assert_eq!(preview.read(cx).desired, 5);
            window.press("space", cx);
            assert!(
                preview.read(cx).playing,
                "Space after stepping must play, not activate Next again"
            );
            assert_eq!(preview.read(cx).desired, 5);
            preview.update(cx, |this, _| this.stop());
        })
        .unwrap();
}
