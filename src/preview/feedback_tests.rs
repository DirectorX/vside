mod automatic_dv;
mod cadence;
mod canvas;
mod color_overrides;
mod controls;
mod dovi_labels;
mod error_panel;
mod frame_controls;
mod frame_properties;
mod layout;
mod playback;
mod snapshot;
mod status;
mod zoom;
use super::{LoadedPreview, Preview, ReadyFrame};
use crate::services::vapoursynth::{OutputInfo, RuntimeSession, ScriptSnapshot};
use crate::video::{
    ColorMetadata, DisplayMode, Presentation, SampleKind, SourceFamily, SourceFormat, VideoFrame,
};
use gpui_kit::{
    AnyWindowHandle, AppContext, Entity, TestAppContext, WindowOptions, init, open_window,
    test::TestWindowExt,
};
use std::sync::Arc;

fn snapshot(source: &str) -> Arc<ScriptSnapshot> {
    Arc::new(ScriptSnapshot {
        source: source.into(),
        path: std::env::temp_dir().join("owner.vpy"),
    })
}
fn info(index: i32) -> OutputInfo {
    OutputInfo {
        index,
        width: 32,
        height: 24,
        frames: 10,
        fps_num: 24,
        fps_den: 1,
        format: "RGB24".into(),
    }
}
fn precision(width: u32, height: u32, value: u8) -> Arc<VideoFrame> {
    Arc::new(
        VideoFrame::new(
            width,
            height,
            vec![[value as f32 / 255., 2. / 255., 3. / 255.]; (width * height) as usize],
            SourceFormat {
                family: SourceFamily::Rgb,
                sample: SampleKind::Integer,
                bits: 8,
                subsampling: (0, 0),
            },
            ColorMetadata::default(),
        )
        .unwrap(),
    )
}
fn frame(value: u8) -> ReadyFrame {
    ReadyFrame {
        precision: precision(32, 24, value),
        presentation: Presentation::diagnostic(DisplayMode::Auto, "Test fixture"),
        pixels: image::RgbaImage::from_pixel(32, 24, image::Rgba([value, 2, 3, 255])),
        alignment: (1, 1),
        properties: format!("value={value}"),
    }
}
#[gpui_kit::test]
fn native_playback_restores_latest_frame_when_hdr_becomes_unavailable(cx: &mut TestAppContext) {
    let (handle, preview) = opened(cx);
    let expected = handle
        .update(cx, |_, window, cx| {
            preview.update(cx, |this, cx| {
                let old = this.pixels.clone().unwrap();
                let precision = precision(32, 24, 200);
                let expected = crate::video::present(
                    &precision,
                    this.display_mode,
                    crate::video::DisplayTarget::platform(),
                )
                .unwrap();
                this.accept_native_frame(
                    snapshot("old"),
                    info(3),
                    5,
                    crate::services::vapoursynth::SourceFrame {
                        width: 32,
                        height: 24,
                        crop_alignment: (1, 1),
                        precision,
                        properties: String::new(),
                    },
                    cx,
                );
                assert!(this.native_fallback_dirty);
                assert_eq!(this.pixels.as_ref(), Some(&old));
                assert!(!this.native.active());
                this.restore_native_fallback(window, cx);
                assert!(this.native_fallback_task.is_some());
                assert_eq!(this.pixels.as_ref(), Some(&old));
                expected.rgba
            })
        })
        .unwrap();
    cx.run_until_parked();
    cx.update(|cx| {
        let this = preview.read(cx);
        assert!(!this.native_fallback_dirty);
        assert!(this.native_fallback_task.is_none());
        assert_eq!(this.shown, Some(5));
        assert_eq!(this.pixels.as_ref().unwrap().as_raw(), &expected);
    });
}

#[gpui_kit::test]
fn native_recovery_does_not_replace_newer_sdr_frame(cx: &mut TestAppContext) {
    let (handle, preview) = opened(cx);
    let expected = handle
        .update(cx, |_, window, cx| {
            preview.update(cx, |this, cx| {
                this.accept_native_frame(
                    snapshot("old"),
                    info(3),
                    5,
                    crate::services::vapoursynth::SourceFrame {
                        width: 32,
                        height: 24,
                        crop_alignment: (1, 1),
                        precision: precision(32, 24, 200),
                        properties: String::new(),
                    },
                    cx,
                );
                this.restore_native_fallback(window, cx);
                assert!(this.native_fallback_task.is_some());
                let newer = frame(20);
                let expected = newer.pixels.clone();
                this.accept_frame(snapshot("old"), info(3), 6, newer, window, cx);
                expected
            })
        })
        .unwrap();
    cx.run_until_parked();
    cx.update(|cx| {
        let this = preview.read(cx);
        assert!(this.native_fallback_task.is_none());
        assert_eq!(this.shown, Some(6));
        assert_eq!(this.pixels.as_ref(), Some(&expected));
    });
}

fn opened(cx: &mut TestAppContext) -> (AnyWindowHandle, Entity<Preview>) {
    cx.update(|cx| {
        init(cx);
        let options = WindowOptions {
            window_bounds: Some(gpui_kit::WindowBounds::Windowed(gpui_kit::Bounds {
                origin: gpui_kit::point(gpui_kit::px(0.), gpui_kit::px(0.)),
                size: gpui_kit::size(gpui_kit::px(600.), gpui_kit::px(350.)),
            })),
            ..Default::default()
        };
        open_window(options, cx, |window, cx| {
            cx.new(|cx| {
                let mut view = Preview::new(window, cx);
                let source = snapshot("old");
                view.source_changed((*source).clone(), cx);
                view.session_source = Some(source.clone());
                view.session = Some(RuntimeSession::disconnected());
                view.session_current = true;
                view.outputs = vec![info(3), info(9)];
                view.accept_frame(source, info(3), 4, frame(10), window, cx);
                view.desired = 4;
                view.allow_crop_insertion(cx);
                view
            })
        })
        .unwrap()
    })
}

fn click_inspector(
    window: &mut gpui_kit::Window,
    id: impl Into<gpui_kit::ElementId>,
    cx: &mut gpui_kit::App,
) {
    let id = id.into();
    window.render_frame(cx);
    let target = window.find(id.clone()).bounds();
    let viewport = window.find("preview-inspector-scroll").bounds();
    window.scroll(
        "preview-inspector-scroll",
        gpui_kit::ScrollDelta::Pixels(gpui_kit::point(
            gpui_kit::px(0.),
            viewport.top() + gpui_kit::px(8.) - target.top(),
        )),
        cx,
    );
    window.click(id, cx);
}

#[gpui_kit::test]
fn replacing_preview_pixels_retires_previous_image_atlas_entry(cx: &mut TestAppContext) {
    let (handle, view) = opened(cx);
    let previous = handle
        .update(cx, |_, window, cx| {
            window.render_frame(cx);
            let image = view.read(cx).image.clone().unwrap();
            assert!(
                window.has_image_atlas_entry(&image),
                "Fixture image was not uploaded"
            );
            image
        })
        .unwrap();
    handle
        .update(cx, |_, window, cx| {
            view.update(cx, |p, cx| {
                p.accept_frame(snapshot("old"), info(3), 5, frame(20), window, cx);
                cx.notify();
            });
            assert!(
                !window.has_image_atlas_entry(&previous),
                "Replaced preview image remains in atlas"
            );
            window.render_frame(cx);
            assert!(window.has_image_atlas_entry(view.read(cx).image.as_ref().unwrap()));
        })
        .unwrap();
}

#[gpui_kit::test]
fn busy_playback_ticks_coalesce_and_resume_without_an_extra_interval(cx: &mut TestAppContext) {
    let (handle, preview) = opened(cx);
    handle
        .update(cx, |_, window, cx| {
            preview.update(cx, |this, cx| {
                this.session = None; // Scheduling policy only; no native requests.
                this.playing = true;
                this.busy = true;
                for _ in 0..3 {
                    assert!(this.advance_playback(window, cx));
                }
                assert_eq!(this.desired, 4);
                assert!(this.playback_due);
                this.busy = false;
                assert!(this.advance_playback(window, cx)); // Frame completion drains the due tick.
                assert_eq!(this.desired, 5);
                assert!(!this.playback_due);
                this.busy = true;
                this.advance_playback(window, cx);
                this.stop();
                this.busy = false;
                assert!(!this.advance_playback(window, cx));
                assert_eq!(this.desired, 5);
                this.playing = true;
                this.desired = 9;
                assert!(!this.advance_playback(window, cx));
                assert!(!this.playing);
                assert!(!this.playback_due);
            })
        })
        .unwrap();
}

#[cfg(target_os = "macos")]
#[gpui_kit::test]
fn manual_edr_on_sdr_never_claims_hdr_or_fetches_frames_headlessly(cx: &mut TestAppContext) {
    let (handle, preview) = opened(cx);
    let source = cx.update(|cx| preview.read(cx).precision.clone().unwrap());
    handle
        .update(cx, |_, window, cx| {
            assert!(!preview.read(cx).native.requested());
            window.click("display-settings", cx);
            assert!(!preview.read(cx).native.requested());
            click_inspector(window, "native-edr", cx);
        })
        .unwrap();
    cx.run_until_parked();
    handle
        .update(cx, |_, window, cx| {
            let state = preview.read(cx);
            assert!(state.native.requested());
            assert!(!state.native.active());
            assert!(
                state
                    .native
                    .notice(window)
                    .to_ascii_lowercase()
                    .contains("native hdr is not active")
            );
            assert!(Arc::ptr_eq(state.precision.as_ref().unwrap(), &source));
            assert_eq!(state.shown, Some(4));
            assert!(state.error.is_none()); // Disconnected VSScript session was not touched.
            click_inspector(window, "native-edr", cx);
        })
        .unwrap();
    cx.run_until_parked();
    cx.update(|cx| assert!(!preview.read(cx).native.requested()));
}

#[cfg(target_os = "macos")]
#[gpui_kit::test]
fn pq_and_hlg_request_hdr_automatically_and_respect_manual_off(cx: &mut TestAppContext) {
    let (handle, preview) = opened(cx);
    let hdr_frame = |transfer| {
        let mut ready = frame(128);
        ready.precision = Arc::new(
            VideoFrame::new(
                32,
                24,
                vec![[0.5; 3]; 32 * 24],
                ready.precision.source.clone(),
                ColorMetadata {
                    transfer: crate::video::ColorTag::Value(transfer),
                    primaries: crate::video::ColorTag::Value(9),
                    matrix: crate::video::ColorTag::Value(0),
                    range: crate::video::ColorTag::Value(1),
                    ..Default::default()
                },
            )
            .unwrap(),
        );
        let rendered = crate::video::present(
            &ready.precision,
            DisplayMode::Auto,
            crate::video::DisplayTarget::DisplayP3,
        )
        .unwrap();
        assert!(rendered.presentation.is_hdr_source());
        ready.presentation = rendered.presentation;
        ready.pixels = image::RgbaImage::from_raw(32, 24, rendered.rgba).unwrap();
        ready
    };
    let pq = hdr_frame(16);
    let hlg = hdr_frame(18);
    handle
        .update(cx, |_, window, cx| {
            preview.update(cx, |this, cx| {
                assert!(!this.native.requested());
                this.accept_frame(snapshot("old"), info(3), 4, pq, window, cx);
                assert!(this.native.requested());
                assert!(this.can_play());
                this.accept_frame(snapshot("old"), info(9), 4, frame(80), window, cx);
                assert!(!this.native.requested());
                this.accept_frame(snapshot("old"), info(3), 4, hdr_frame(18), window, cx);
                assert!(this.native.requested());
                this.toggle_native_edr(cx);
                assert_eq!(this.hdr_preference, Some(false));
                this.accept_frame(snapshot("old"), info(3), 5, hlg, window, cx);
                assert!(!this.native.requested());
                assert!(!this.native.active());
            });
        })
        .unwrap();
}

#[test]
fn malformed_frames_are_rejected_before_committing_pixels() {
    use crate::services::vapoursynth::PreviewFrame;
    for (width, height, rgba) in [
        (0, 0, vec![]),
        (2, 2, vec![0; 3]),
        (1, 1, vec![0; 8]),
        (2, 2, vec![0; 16]),
    ] {
        assert!(
            ReadyFrame::decode(PreviewFrame {
                width,
                height,
                rgba,
                precision: precision(1, 1, 0),
                presentation: Presentation::diagnostic(DisplayMode::Auto, "Test fixture"),
                crop_alignment: (1, 1),
                properties: String::new()
            })
            .is_err()
        );
    }
}

#[gpui_kit::test]
fn dovi_failure_retains_last_good_and_cannot_play_or_reenter_while_loading(
    cx: &mut TestAppContext,
) {
    let (handle, preview) = opened(cx);
    handle
        .update(cx, |_, window, cx| {
            preview.update(cx, |this, cx| {
                this.accept_frame(snapshot("old"), info(3), 4, frame(128), window, cx);
                let original = this.precision.clone().unwrap();
                this.display_mode = DisplayMode::DoviCore;
                let generation = this.begin_reload(snapshot("old"), cx);
                this.finish_reload(
                    generation,
                    Err(
                        anyhow::anyhow!("RPU CRC-32/MPEG-2 mismatch; integrity check failed")
                            .context("DV core output 3, frame 4"),
                    ),
                    window,
                    cx,
                );
                assert!(Arc::ptr_eq(this.precision.as_ref().unwrap(), &original));
                assert_eq!(this.presentation.unwrap().mode, DisplayMode::Auto);
                assert!(this.refresh_failed);
                assert!(
                    this.error
                        .as_ref()
                        .unwrap()
                        .contains("DV core output 3, frame 4")
                );
                assert!(this.error.as_ref().unwrap().contains("CRC-32/MPEG-2"));
                this.play(window, cx);
                assert!(!this.playing);
                this.source_changed((*snapshot("new edits")).clone(), cx);
                let generation = this.generation;
                this.loading = true;
                this.change_dovi_mode(window, cx);
                assert_eq!(this.generation, generation);
                assert_eq!(this.display_mode, DisplayMode::DoviCore);
                this.loading = false;
            })
        })
        .unwrap();
}
#[gpui_kit::test]
fn dovi_refresh_targets_current_owner_without_reinterpreting_last_good(cx: &mut TestAppContext) {
    let (handle, preview) = opened(cx);
    handle
        .update(cx, |_, window, cx| {
            preview.update(cx, |this, cx| {
                this.accept_frame(snapshot("old"), info(3), 4, frame(128), window, cx);
                let original = this.precision.clone().unwrap();
                let current =
                    snapshot("raise Exception('must not execute in cancelled unit test')");
                this.source_changed((*current).clone(), cx);
                this.change_dovi_mode(window, cx);
                assert_eq!(this.display_mode, DisplayMode::DoviCore);
                assert!(this.loading);
                assert_eq!(this.owner_source.as_ref(), Some(&current));
                assert_eq!(this.session_source.as_ref(), Some(&snapshot("old")));
                assert!(Arc::ptr_eq(this.precision.as_ref().unwrap(), &original));
                assert_eq!(this.presentation.unwrap().mode, DisplayMode::Auto);
                // Cancel before the lazy task is polled; no runtime/window probe.
                this.reject_refresh("Cancelled fixture request".into(), cx);
            })
        })
        .unwrap();
}
#[cfg(target_os = "macos")]
#[gpui_kit::test]
fn dv_mode_transitions_require_separate_edr_requests(cx: &mut TestAppContext) {
    let (handle, preview) = opened(cx);
    handle
        .update(cx, |_, window, cx| {
            preview.update(cx, |this, cx| {
                this.accept_frame(snapshot("old"), info(3), 4, frame(128), window, cx);
                this.native.toggle(cx);
                assert!(this.native.requested());
                this.reload_display_mode(DisplayMode::DoviCore, window, cx);
                assert!(!this.native.requested());
                this.reject_refresh("Cancel fixture evaluation".into(), cx);
                this.native.toggle(cx);
                assert!(this.native.requested());
                this.reload_display_mode(DisplayMode::Auto, window, cx);
                assert!(!this.native.requested());
                this.reject_refresh("Cancel fixture evaluation".into(), cx);
            })
        })
        .unwrap();
}
#[gpui_kit::test]
fn color_mode_reuses_the_retained_frame_without_requesting_vapoursynth(cx: &mut TestAppContext) {
    use crate::video::{ColorTag, DisplayTarget, present};
    let (handle, preview) = opened(cx);
    let source = handle
        .update(cx, |_, window, cx| {
            preview.update(cx, |this, cx| {
                let mut ready = frame(128);
                let precise = Arc::get_mut(&mut ready.precision).unwrap();
                precise.color.transfer = ColorTag::Value(16);
                precise.color.primaries = ColorTag::Value(9);
                precise.color.range = ColorTag::Value(1);
                let displayed = present(
                    &ready.precision,
                    DisplayMode::Auto,
                    DisplayTarget::platform(),
                )
                .unwrap();
                ready.pixels = image::RgbaImage::from_raw(32, 24, displayed.rgba).unwrap();
                ready.presentation = displayed.presentation;
                let source = ready.precision.clone();
                this.accept_frame(snapshot("old"), info(3), 4, ready, window, cx);
                this.change_display_mode(window, cx);
                let generation = this.generation;
                this.change_display_mode(window, cx); // Busy guard coalesces repeated toggles.
                assert_eq!(this.generation, generation);
                assert!(this.busy);
                source
            })
        })
        .unwrap();
    cx.run_until_parked();
    cx.update(|cx| {
        let this = preview.read(cx);
        assert_eq!(this.display_mode, DisplayMode::Diagnostic);
        assert_eq!(this.presentation.unwrap().mode, DisplayMode::Diagnostic);
        assert_eq!(
            this.pixels.as_ref().unwrap().as_raw(),
            &source.diagnostic_rgba8().unwrap()
        );
        assert!(Arc::ptr_eq(this.precision.as_ref().unwrap(), &source));
        assert_eq!(this.shown, Some(4));
        assert!(this.error.is_none()); // Disconnected session would fail any native request.
    });
    handle
        .update(cx, |_, window, cx| {
            preview.update(cx, |this, cx| this.change_display_mode(window, cx))
        })
        .unwrap();
    cx.run_until_parked();
    cx.update(|cx| {
        let this = preview.read(cx);
        assert_eq!(
            this.pixels.as_ref().unwrap().as_raw(),
            &present(&source, DisplayMode::Auto, DisplayTarget::platform())
                .unwrap()
                .rgba
        );
        assert!(this.error.is_none());
    });
}

#[gpui_kit::test]
fn png_export_saves_rendered_preview_instead_of_source_diagnostic(cx: &mut TestAppContext) {
    use crate::video::{ColorTag, DisplayTarget, present};
    let (handle, preview) = opened(cx);
    let expected = handle
        .update(cx, |_, window, cx| {
            preview.update(cx, |this, cx| {
                let mut ready = frame(128);
                let precise = Arc::get_mut(&mut ready.precision).unwrap();
                precise.color.transfer = ColorTag::Value(16);
                precise.color.primaries = ColorTag::Value(9);
                precise.color.range = ColorTag::Value(1);
                let original = ready.precision.diagnostic_rgba8().unwrap();
                let displayed = present(
                    &ready.precision,
                    DisplayMode::Auto,
                    DisplayTarget::platform(),
                )
                .unwrap();
                assert_ne!(original, displayed.rgba);
                let expected = displayed.rgba.clone();
                ready.pixels = image::RgbaImage::from_raw(32, 24, displayed.rgba).unwrap();
                ready.presentation = displayed.presentation;
                this.accept_frame(snapshot("old"), info(3), 4, ready, window, cx);
                expected
            })
        })
        .unwrap();
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("diagnostic.png");
    handle
        .update(cx, |_, window, cx| {
            assert!(!preview.read(cx).show_display);
            window.click("snapshot", cx);
        })
        .unwrap();
    cx.run_until_parked();
    cx.simulate_new_path_selection(|_| Some(path.clone()));
    cx.run_until_parked();
    let saved = image::open(&path).unwrap().to_rgba8();
    for (actual, expected) in saved.as_raw().iter().zip(expected) {
        assert!(actual.abs_diff(expected) <= 1);
    }
    let reader = png::Decoder::new(std::io::BufReader::new(std::fs::File::open(path).unwrap()))
        .read_info()
        .unwrap();
    let tags = reader.info().coding_independent_code_points.unwrap();
    assert_eq!(
        (
            tags.color_primaries,
            tags.transfer_function,
            tags.matrix_coefficients
        ),
        (DisplayTarget::platform().primaries() as u8, 13, 0)
    );
}

#[gpui_kit::test]
fn diagnostic_badge_and_frame_counter_remain_visible_in_compact_window(cx: &mut TestAppContext) {
    use crate::video::ColorTag;
    use gpui_kit::px;
    let (handle, preview) = opened(cx);
    handle
        .update(cx, |_, window, cx| {
            for transfer in [
                ColorTag::Value(16),
                ColorTag::Value(18),
                ColorTag::Value(1),
                ColorTag::Missing,
            ] {
                preview.update(cx, |this, cx| {
                    Arc::get_mut(this.precision.as_mut().unwrap())
                        .unwrap()
                        .color
                        .transfer = transfer;
                    this.source_changed((*snapshot("edited")).clone(), cx);
                });
                window.render_frame(cx);
                let mode = window.find("preview-color-mode").bounds();
                let counter = window.find("preview-frame-counter").bounds();
                let status = window.find("preview-status").bounds();
                let display_button = window.find("display-settings").bounds();
                let properties = window.find("properties").bounds();
                assert!(
                    properties.right() <= display_button.left()
                        && display_button.right() <= px(600.)
                );
                assert!(mode.left() >= px(0.) && mode.right() <= px(600.));
                assert!(counter.top() >= status.top() && counter.bottom() <= status.bottom());
                assert!(mode.right() <= counter.left());
                assert!(counter.right() <= px(600.));
                assert!(mode.size.width > px(0.) && mode.size.width <= px(112.));
                assert_eq!(counter.right(), status.right() - px(12.));
                assert_eq!(status.size.height, px(28.));
            }
        })
        .unwrap();
}

#[gpui_kit::test]
fn edits_and_undo_compare_against_displayed_snapshot_and_disable_crop(cx: &mut TestAppContext) {
    let (handle, preview) = opened(cx);
    handle
        .update(cx, |_, window, cx| {
            window.click("crop", cx);
            preview.update(cx, |this, cx| {
                assert!(!this.is_stale());
                assert!(this.crop_can_insert(cx));
                this.playing = true;
                this.source_changed((*snapshot("edited")).clone(), cx);
                assert!(!this.playing);
                assert!(this.is_stale());
                assert!(!this.crop_can_insert(cx));
                this.source_changed((*snapshot("old")).clone(), cx);
                assert!(!this.is_stale());
                assert!(this.crop_can_insert(cx));
                let mut renamed = (*snapshot("old")).clone();
                renamed.path = std::env::temp_dir().join("renamed.vpy");
                this.source_changed(renamed, cx);
                assert!(this.is_stale());
            });
        })
        .unwrap();
}

#[gpui_kit::test]
fn evaluation_or_first_frame_failure_keeps_last_good_pixels_and_metadata(cx: &mut TestAppContext) {
    let (handle, preview) = opened(cx);
    handle
        .update(cx, |_, window, cx| {
            preview.update(cx, |this, cx| {
                let generation = this.begin_reload(snapshot("changed"), cx);
                assert!(this.loading);
                assert_eq!(this.pixels.as_ref().unwrap().get_pixel(0, 0)[0], 10);
                this.finish_reload(
                    generation,
                    Err(anyhow::anyhow!("first frame failed")),
                    window,
                    cx,
                );
                assert!(!this.loading);
                assert!(this.refresh_failed);
                assert!(this.is_stale());
                assert_eq!(this.shown, Some(4));
                assert_eq!(this.display_info().unwrap().index, 3);
                assert!(this.raw_properties.contains("value=10"));
                assert_eq!(this.precision.as_ref().unwrap().rgb()[0][0], 10. / 255.);
                assert_eq!(this.session_source.as_ref().unwrap().source, "old");
                assert!(this.session.is_some());
                assert_eq!(this.pixels.as_ref().unwrap().get_pixel(0, 0)[0], 10);
                assert!(this.image.is_some());
            })
        })
        .unwrap();
}

#[gpui_kit::test]
fn new_frame_commit_preserves_edits_made_during_evaluation_and_rejects_old_results(
    cx: &mut TestAppContext,
) {
    let (handle, preview) = opened(cx);
    handle
        .update(cx, |_, window, cx| {
            preview.update(cx, |this, cx| {
                let old = this.begin_reload(snapshot("first request"), cx);
                let newer = this.begin_reload(snapshot("second request"), cx);
                this.finish_reload(old, Err(anyhow::anyhow!("obsolete")), window, cx);
                assert!(this.loading);
                assert!(this.error.is_none());
                this.source_changed((*snapshot("typing after request")).clone(), cx);
                this.finish_reload(
                    newer,
                    Ok(LoadedPreview {
                        session: RuntimeSession::disconnected(),
                        outputs: vec![info(9)],
                        output: 0,
                        number: 2,
                        frame: Ok(frame(99)),
                        snapshot: snapshot("second request"),
                    }),
                    window,
                    cx,
                );
                assert_eq!(this.display_info().unwrap().index, 9);
                assert_eq!(this.shown, Some(2));
                assert_eq!(this.pixels.as_ref().unwrap().get_pixel(0, 0)[0], 99);
                assert!(this.raw_properties.contains("value=99"));
                assert!(this.is_stale());
                assert!(!this.refresh_failed);
                this.source_changed((*snapshot("second request")).clone(), cx);
                assert!(!this.is_stale());
            })
        })
        .unwrap();
}

#[gpui_kit::test]
fn syntax_rejection_invalidates_inflight_refresh_without_clearing_frame(cx: &mut TestAppContext) {
    let (handle, preview) = opened(cx);
    handle
        .update(cx, |_, window, cx| {
            preview.update(cx, |this, cx| {
                let old = this.begin_reload(snapshot("pending"), cx);
                this.source_changed((*snapshot("if")).clone(), cx);
                this.reject_refresh("Syntax error".into(), cx);
                this.finish_reload(
                    old,
                    Ok(LoadedPreview {
                        session: RuntimeSession::disconnected(),
                        outputs: vec![info(9)],
                        output: 0,
                        number: 0,
                        frame: Ok(frame(99)),
                        snapshot: snapshot("pending"),
                    }),
                    window,
                    cx,
                );
                assert!(this.refresh_failed);
                assert!(this.error.as_ref().unwrap().contains("Syntax error"));
                assert_eq!(this.display_info().unwrap().index, 3);
                assert_eq!(this.pixels.as_ref().unwrap().get_pixel(0, 0)[0], 10);
            })
        })
        .unwrap();
}

#[gpui_kit::test]
fn output_switch_keeps_display_provenance_until_a_new_frame_arrives(cx: &mut TestAppContext) {
    let (handle, preview) = opened(cx);
    handle
        .update(cx, |_, window, cx| {
            window.click("crop", cx);
            preview.update(cx, |this, cx| {
                this.output = 1;
                assert_eq!(this.info().unwrap().index, 9);
                assert_eq!(this.display_info().unwrap().index, 3);
                assert!(!this.crop_can_insert(cx));
                this.accept_frame(snapshot("old"), info(9), 4, frame(20), window, cx);
                assert_eq!(this.display_info().unwrap().index, 9);
            });
        })
        .unwrap();
}
