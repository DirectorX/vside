use super::*;
use crate::services::vapoursynth::RuntimeSession;
use gpui_kit::test::TestWindowExt;

#[gpui_kit::test]
fn closing_window_releases_sessions_even_with_retained_preview_and_pending_tasks(
    cx: &mut TestAppContext,
) {
    for close in ["command", "escape", "window"] {
        let (handle, preview) = crop_preview(cx);
        let (session, released) = RuntimeSession::observed_lifetime();
        handle
            .update(cx, |_, window, cx| {
                preview.update(cx, |this, cx| {
                    let loading = session.clone();
                    let decoding = session.clone();
                    this.session = Some(session);
                    this.load_task = Some(cx.spawn_in(window, async move |_, _| {
                        let _held = loading;
                        std::future::pending::<()>().await;
                    }));
                    this.frame_task = Some(cx.spawn_in(window, async move |_, _| {
                        let _held = decoding;
                        std::future::pending::<()>().await;
                    }));
                    this.playback = Some(cx.spawn_in(window, async move |_, _| {
                        std::future::pending::<()>().await;
                    }));
                    this.playing = true;
                    this.playback_due = true;
                    this.loading = true;
                    this.busy = true;
                })
            })
            .unwrap();
        cx.run_until_parked();
        assert!(!released());
        let (other, open) = crop_preview(cx);
        let (other_session, other_released) = RuntimeSession::observed_lifetime();
        cx.update(|cx| open.update(cx, |this, _| this.session = Some(other_session)));
        match close {
            "command" => cx.dispatch_action(handle, crate::app_menus::CloseDocument),
            "escape" => handle
                .update(cx, |_, window, cx| {
                    window.render_frame(cx);
                    window.press("escape", cx);
                })
                .unwrap(),
            _ => handle
                .update(cx, |_, window, _| window.remove_window())
                .unwrap(),
        }
        cx.run_until_parked();
        assert!(
            released(),
            "All worker senders must close, not just native surface"
        );
        assert!(!cx.windows().contains(&handle));
        cx.update(|cx| {
            let this = preview.read(cx);
            assert!(this.closed);
            assert!(
                this.session.is_none() && this.frame_task.is_none() && this.load_task.is_none()
            );
            assert!(this.playback.is_none());
            assert!(!this.playing && !this.playback_due && !this.busy && !this.loading);
            assert!(this.image.is_none() && this.pixels.is_none() && this.precision.is_none());
        });
        // Closing one window must not terminate another document's runtime.
        assert!(!other_released());
        cx.update(|cx| assert!(!open.read(cx).closed));
        other
            .update(cx, |_, window, _| window.remove_window())
            .unwrap();
        cx.run_until_parked();
        assert!(other_released());
        // Shutdown is idempotent even if a close callback runs twice.
        cx.update(|cx| preview.update(cx, |this, _| this.shutdown()));
    }
}
