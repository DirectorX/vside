use super::*;
use std::time::{Duration, Instant};
#[gpui_kit::test]
fn catch_up_is_optional_and_keeps_one_pending_request_until_final_frame(cx: &mut TestAppContext) {
    let (handle, preview) = opened(cx);
    handle
        .update(cx, |_, window, cx| {
            preview.update(cx, |this, cx| {
                this.session = None;
                assert!(!this.playback_catch_up);
                this.toggle_catch_up(cx);
                assert!(this.playback_catch_up);
                assert!(!this.playing);
                this.play(window, cx);
                assert!(this.playing);
                this.playback_clock.as_mut().unwrap().started =
                    Instant::now() - Duration::from_secs(1);
                this.busy = true;
                for _ in 0..100 {
                    assert!(this.advance_playback(window, cx));
                    assert_eq!(this.desired, 4);
                }
                assert!(this.playback_due);
                this.busy = false;
                assert!(this.advance_playback(window, cx));
                assert_eq!(this.desired, 9);
                assert!(!this.playback_due);
                this.busy = true;
                assert!(this.advance_playback(window, cx));
                assert!(this.playing, "Last frame must finish before EOF stops");
                this.busy = false;
                assert!(!this.advance_playback(window, cx));
                assert!(!this.playing);
                assert!(this.playback_clock.is_none());
                this.play(window, cx);
                assert_eq!(this.desired, 0);
                assert_eq!(
                    this.playback_clock.as_ref().unwrap().target_after(
                        0,
                        9,
                        Duration::from_millis(42)
                    ),
                    Some(1)
                );
                this.stop();
                this.display_mode = DisplayMode::DoviCore;
                this.toggle_catch_up(cx);
                this.play(window, cx);
                assert!(!this.playing);
                assert!(
                    !this.dovi_playback,
                    "Cadence preference is not DV input/playback clearance"
                );
            })
        })
        .unwrap();
}
#[gpui_kit::test]
fn user_seek_reanchors_catch_up_and_changing_cadence_pauses(cx: &mut TestAppContext) {
    let (handle, preview) = opened(cx);
    handle
        .update(cx, |_, window, cx| {
            preview.update(cx, |this, cx| {
                this.session = None;
                this.toggle_catch_up(cx);
                this.play(window, cx);
                this.playback_clock.as_mut().unwrap().started =
                    Instant::now() - Duration::from_secs(60);
                this.seek_from_user(6, window, cx);
                assert_eq!(this.desired, 6);
                assert!(this.playing);
                assert_eq!(
                    this.playback_clock.as_ref().unwrap().target_after(
                        6,
                        9,
                        Duration::from_millis(42)
                    ),
                    Some(7)
                );
                this.toggle_catch_up(cx);
                assert!(!this.playing);
                assert!(!this.playback_catch_up);
                assert!(this.playback_clock.is_none());
                assert!(!this.playback_due);
                this.play(window, cx);
                assert!(this.playing);
                assert!(
                    this.playback_clock.is_none(),
                    "Every-frame mode has no clip-time clock"
                );
                this.stop();
            })
        })
        .unwrap();
}
