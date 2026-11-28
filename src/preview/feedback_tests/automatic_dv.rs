use super::*;
fn frame() -> ReadyFrame {
    let mut ready = playback::dv_frame();
    let mapped = crate::video::present(
        &ready.precision,
        DisplayMode::Auto,
        crate::video::DisplayTarget::DisplayP3,
    )
    .unwrap();
    ready.pixels = image::RgbaImage::from_raw(4, 2, mapped.rgba).unwrap();
    ready.presentation = mapped.presentation;
    ready
}
#[gpui_kit::test]
fn automatic_dv_is_playable_without_motion_toggle_and_hdr_override_survives_reload(
    cx: &mut TestAppContext,
) {
    let (handle, preview) = opened(cx);
    handle
        .update(cx, |_, window, cx| {
            preview.update(cx, |this, cx| {
                this.accept_frame(snapshot("old"), info(3), 4, frame(), window, cx);
                assert!(this.automatic_dovi());
                assert_eq!(this.display_mode, DisplayMode::Auto);
                assert_eq!(this.presentation.unwrap().mode, DisplayMode::Auto);
                assert!(!this.dovi_playback, "No hidden manual permission needed");
                assert!(this.can_play());
                assert_eq!(this.native.requested(), cfg!(target_os = "macos"));
                this.play(window, cx);
                assert!(this.playing);
                this.busy = true;
                this.play(window, cx); // Pause still works while preparing.
                this.busy = false;
                assert!(!this.playing);
                if cfg!(target_os = "macos") {
                    this.toggle_native_edr(cx);
                    assert_eq!(this.hdr_preference, Some(false));
                }
                let source = snapshot("old");
                let generation = this.begin_reload(source.clone(), cx);
                this.finish_reload(
                    generation,
                    Ok(LoadedPreview {
                        session: RuntimeSession::disconnected(),
                        outputs: vec![info(3), info(9)],
                        output: 0,
                        number: 4,
                        frame: Ok(frame()),
                        snapshot: source,
                    }),
                    window,
                    cx,
                );
                assert!(this.automatic_dovi() && this.can_play());
                assert!(
                    !this.native.requested(),
                    "Automatic configuration must respect HDR off"
                );
                this.reject_refresh("Invalid RPU".into(), cx);
                assert!(
                    !this.can_play(),
                    "Automatic policy must not bypass refresh errors"
                );
            })
        })
        .unwrap();
}
#[cfg(target_os = "macos")]
#[gpui_kit::test]
fn status_distinguishes_hdr_fallback_from_manual_sdr(cx: &mut TestAppContext) {
    let (handle, preview) = opened(cx);
    handle
        .update(cx, |_, window, cx| {
            preview.update(cx, |this, cx| {
                this.accept_frame(snapshot("old"), info(3), 4, frame(), window, cx);
            });
            window.render_frame(cx);
            assert!(!preview.read(cx).native.active());
            let fallback = window.find("preview-sdr-fallback").bounds();
            assert!(fallback.right() <= window.find("preview-frame-counter").bounds().left());

            preview.update(cx, |this, cx| this.toggle_native_edr(cx));
            window.render_frame(cx);
            assert!(window.find_all("preview-sdr-fallback").is_empty());
            assert!(!window.find_all("preview-color-label").is_empty());
        })
        .unwrap();
}

#[gpui_kit::test]
fn automatic_dv_requests_hdr_again_after_output_switch_but_does_not_leak_to_sdr(
    cx: &mut TestAppContext,
) {
    let (handle, preview) = opened(cx);
    handle
        .update(cx, |_, window, cx| {
            preview.update(cx, |this, cx| {
                this.accept_frame(snapshot("old"), info(3), 4, frame(), window, cx);
                assert_eq!(this.native.requested(), cfg!(target_os = "macos"));
                this.output = 1;
                this.accept_frame(snapshot("old"), info(9), 4, super::frame(80), window, cx);
                assert!(!this.automatic_dovi());
                assert!(!this.native.requested());
                this.output = 0;
                this.accept_frame(snapshot("old"), info(3), 4, frame(), window, cx);
                assert!(this.can_play());
                assert_eq!(this.native.requested(), cfg!(target_os = "macos"));
            })
        })
        .unwrap();
}
