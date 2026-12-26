use super::*;
use crate::video::{ColorTag, DisplayTarget, present};
use image::GenericImageView;

#[gpui_kit::test]
fn camera_saves_rendered_high_depth_frame_captured_before_picker_even_if_preview_changes(
    cx: &mut TestAppContext,
) {
    let (handle, preview) = opened(cx);
    let mut expected = [0; 3];
    handle
        .update(cx, |_, window, cx| {
            preview.update(cx, |this, cx| {
                let precision = Arc::new(
                    VideoFrame::new(
                        32,
                        24,
                        vec![[0.5, 0.25, 0.75]; 32 * 24],
                        SourceFormat {
                            family: SourceFamily::Rgb,
                            sample: SampleKind::Integer,
                            bits: 16,
                            subsampling: (0, 0),
                        },
                        ColorMetadata {
                            transfer: ColorTag::Value(1),
                            primaries: ColorTag::Value(1),
                            range: ColorTag::Value(1),
                            ..Default::default()
                        },
                    )
                    .unwrap(),
                );
                let display =
                    present(&precision, DisplayMode::Auto, DisplayTarget::platform()).unwrap();
                expected.copy_from_slice(&display.rgba[..3]);
                this.accept_frame(
                    snapshot("old"),
                    info(3),
                    4,
                    ReadyFrame {
                        precision,
                        pixels: image::RgbaImage::from_raw(32, 24, display.rgba).unwrap(),
                        presentation: display.presentation,
                        alignment: (1, 1),
                        properties: String::new(),
                    },
                    window,
                    cx,
                );
                this.zoom = 3;
            });
            window.click("crop", cx);
            preview.update(cx, |this, _| {
                this.crop.as_mut().unwrap().edit(
                    crate::preview::crop::Field::Left,
                    8,
                    crate::preview::crop::Mode::Relative,
                );
                this.rebuild_image(window);
            });
            window.click("snapshot", cx);
        })
        .unwrap();
    cx.run_until_parked();
    // A new frame while the save dialog is open must not retarget the export.
    handle
        .update(cx, |_, window, cx| {
            preview.update(cx, |this, cx| {
                this.accept_frame(snapshot("old"), info(3), 5, frame(20), window, cx);
            })
        })
        .unwrap();
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("source.png");
    cx.simulate_new_path_selection(|_| Some(path.clone()));
    cx.run_until_parked();
    let saved = image::open(path).unwrap();
    assert_eq!(
        saved.dimensions(),
        (32, 24),
        "Crop/zoom never resample the saved frame"
    );
    assert_eq!(saved.color(), image::ColorType::Rgb16);
    let actual = saved.to_rgb16().get_pixel(0, 0).0;
    assert_ne!(
        actual,
        [32768, 16384, 49151],
        "Save the rendering, not source codes"
    );
    for (actual, expected) in actual.into_iter().zip(expected) {
        assert!(((f64::from(actual) * 255. / 65535.).round() as u8).abs_diff(expected) <= 1);
    }
    cx.update(|cx| {
        assert_eq!(preview.read(cx).shown, Some(5));
        assert!(preview.read(cx).error.is_none());
    });
}

#[gpui_kit::test]
fn camera_saves_dv_preview_and_keeps_source_export_guard(cx: &mut TestAppContext) {
    let (handle, preview) = opened(cx);
    let mut expected = Vec::new();
    let mut original = None;
    handle
        .update(cx, |_, window, cx| {
            preview.update(cx, |this, cx| {
                this.hdr_preference = Some(false);
                let mut ready = super::playback::dv_frame();
                original = Some(ready.precision.clone());
                assert!(!ready.precision.source_export_available());
                let mapped = present(
                    &ready.precision,
                    DisplayMode::Auto,
                    DisplayTarget::DisplayP3,
                )
                .unwrap();
                expected = mapped.rgba.clone();
                ready.pixels = image::RgbaImage::from_raw(4, 2, mapped.rgba).unwrap();
                ready.presentation = mapped.presentation;
                this.accept_frame(snapshot("old"), info(3), 4, ready, window, cx);
            });
            window.click("snapshot", cx);
        })
        .unwrap();
    cx.run_until_parked();
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("frame.png");
    cx.simulate_new_path_selection(|_| Some(path.clone()));
    cx.run_until_parked();
    let saved = image::open(&path).unwrap().to_rgb16();
    assert_eq!(saved.dimensions(), (4, 2));
    for (actual, expected) in saved.pixels().zip(expected.as_chunks::<4>().0) {
        for c in 0..3 {
            assert!(
                ((f64::from(actual[c]) * 255. / 65535.).round() as u8).abs_diff(expected[c]) <= 1
            );
        }
    }
    let original = original.unwrap();
    assert!(original.dovi_reconstructed());
    assert!(!original.source_export_available());
    assert!(
        original
            .save_snapshot(&directory.path().join("source.png"), None)
            .is_err()
    );
    cx.update(|cx| assert!(preview.read(cx).error.is_none()));
}
