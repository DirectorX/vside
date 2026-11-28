use super::*;
use crate::preview::native_hdr::Playback;
pub(super) fn dv_frame() -> ReadyFrame {
    use crate::video::{DisplayTarget, MetadataValue, OriginalCodes, present};
    use dolby_vision::rpu::{dovi_rpu::DoviRpu, generate::GenerateConfig};
    let mut color = ColorMetadata::default();
    color.ancillary.insert(
        "DolbyVisionRPU".into(),
        MetadataValue::Data(
            DoviRpu::profile81_config(&GenerateConfig::default())
                .unwrap()
                .write_rpu()
                .unwrap(),
        ),
    );
    let original = OriginalCodes::new(
        4,
        2,
        [vec![512; 8], vec![512; 8], vec![512; 8]],
        SourceFormat {
            family: SourceFamily::Yuv,
            sample: SampleKind::Integer,
            bits: 10,
            subsampling: (0, 0),
        },
        color,
        0,
        (3, 4),
    )
    .unwrap();
    let precision = Arc::new(Arc::new(original).reconstruct().unwrap());
    let displayed = present(&precision, DisplayMode::DoviCore, DisplayTarget::DisplayP3).unwrap();
    ReadyFrame {
        pixels: image::RgbaImage::from_raw(4, 2, displayed.rgba).unwrap(),
        precision,
        presentation: displayed.presentation,
        alignment: (1, 1),
        properties: String::new(),
    }
}
fn install_dv(
    this: &mut Preview,
    window: &mut gpui_kit::Window,
    cx: &mut gpui_kit::Context<Preview>,
) {
    this.display_mode = DisplayMode::DoviCore;
    this.accept_frame(snapshot("old"), info(3), 4, dv_frame(), window, cx);
    this.desired = 4;
}
#[gpui_kit::test]
fn dv_playback_is_separate_opt_in_and_pause_remains_available(cx: &mut TestAppContext) {
    let (handle, preview) = opened(cx);
    handle
        .update(cx, |_, window, cx| {
            preview.update(cx, |this, cx| {
                install_dv(this, window, cx);
                assert!(!this.can_play());
                this.play(window, cx);
                assert!(!this.playing);
                assert!(!this.dovi_playback);
                this.toggle_dovi_playback(cx);
                assert!(this.dovi_playback);
                assert!(!this.playing, "Permission must not start motion");
                assert!(this.can_play());
                this.play(window, cx);
                assert!(this.playing);
                assert_eq!(this.playback_policy(), Playback::ExperimentalDovi);
                this.busy = true;
                assert!(this.can_play(), "Pause allowed during preparation");
                this.play(window, cx);
                assert!(!this.playing);
                assert_eq!(this.playback_policy(), Playback::Paused);
                this.playing = true;
                this.playback_due = true;
                this.toggle_dovi_playback(cx);
                assert!(!this.playing);
                assert!(!this.dovi_playback);
                assert!(!this.playback_due);
            })
        })
        .unwrap();
}
#[gpui_kit::test]
fn dv_permission_requires_owned_matching_frame_and_resets_on_source_or_reload(
    cx: &mut TestAppContext,
) {
    let (handle, preview) = opened(cx);
    handle
        .update(cx, |_, window, cx| {
            preview.update(cx, |this, cx| {
                assert!(
                    !this.can_toggle_dovi_playback(),
                    "Ordinary RGB cannot opt into DV motion"
                );
                install_dv(this, window, cx);
                this.busy = true;
                this.toggle_dovi_playback(cx);
                assert!(!this.dovi_playback);
                this.busy = false;
                this.desired = 5;
                this.toggle_dovi_playback(cx);
                assert!(!this.dovi_playback, "Unfinished seek must not grant motion");
                this.desired = 4;
                this.toggle_dovi_playback(cx);
                assert!(this.dovi_playback);
                this.source_changed((*snapshot("new edits")).clone(), cx);
                assert!(!this.dovi_playback);
                assert!(!this.can_play());
                this.owner_source = Some(snapshot("old"));
                this.toggle_dovi_playback(cx);
                assert!(this.dovi_playback);
                this.begin_reload(snapshot("old"), cx);
                assert!(!this.dovi_playback);
                this.loading = false;
                this.dovi_playback = true;
                this.reject_refresh("failure".into(), cx);
                assert!(!this.dovi_playback);
                assert!(!this.can_toggle_dovi_playback());
            })
        })
        .unwrap();
}
#[gpui_kit::test]
fn dv_playback_coalesces_work_and_opt_out_is_safe_while_busy(cx: &mut TestAppContext) {
    let (handle, preview) = opened(cx);
    handle
        .update(cx, |_, window, cx| {
            preview.update(cx, |this, cx| {
                install_dv(this, window, cx);
                this.session = None;
                this.toggle_dovi_playback(cx);
                this.play(window, cx);
                let original = this.precision.clone().unwrap();
                this.busy = true;
                for _ in 0..100 {
                    assert!(this.advance_playback(window, cx));
                    assert_eq!(this.desired, 4);
                }
                assert!(this.playback_due);
                assert!(Arc::ptr_eq(this.precision.as_ref().unwrap(), &original));
                this.busy = false;
                assert!(this.advance_playback(window, cx));
                assert_eq!(this.desired, 5);
                assert!(!this.playback_due);
                this.busy = true;
                this.toggle_dovi_playback(cx);
                assert!(!this.playing);
                assert!(!this.dovi_playback);
                assert!(!this.advance_playback(window, cx));
                assert_eq!(this.desired, 5);
            })
        })
        .unwrap();
}
#[gpui_kit::test]
fn changing_output_revokes_dv_motion_before_new_frame_arrives(cx: &mut TestAppContext) {
    let (handle, preview) = opened(cx);
    handle
        .update(cx, |_, window, cx| {
            preview.update(cx, |this, cx| {
                install_dv(this, window, cx);
                this.session = None;
                this.toggle_dovi_playback(cx);
                assert!(this.dovi_playback);
            });
            preview.update(cx, |this, cx| this.change_output(1, window, cx));
            let this = preview.read(cx);
            assert_eq!(this.output, 1);
            assert!(!this.dovi_playback);
            assert!(!this.playing);
            assert!(!this.can_toggle_dovi_playback());
        })
        .unwrap();
}
#[gpui_kit::test]
fn dv_stream_failure_stops_revokes_permission_and_keeps_last_good(cx: &mut TestAppContext) {
    let (handle, preview) = opened(cx);
    let original = handle
        .update(cx, |_, window, cx| {
            preview.update(cx, |this, cx| {
                install_dv(this, window, cx);
                let original = this.precision.clone().unwrap();
                this.toggle_dovi_playback(cx);
                this.play(window, cx);
                assert!(this.advance_playback(window, cx));
                original
            })
        })
        .unwrap();
    cx.run_until_parked();
    cx.update(|cx| {
        let this = preview.read(cx);
        assert!(!this.playing);
        assert!(!this.dovi_playback);
        assert!(!this.playback_due);
        assert!(this.error.is_some());
        assert!(Arc::ptr_eq(this.precision.as_ref().unwrap(), &original));
        assert_eq!(this.shown, Some(4));
        assert_eq!(this.desired, 5);
    });
}
