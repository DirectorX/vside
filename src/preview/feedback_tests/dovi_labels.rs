use super::*;
use crate::video::{DisplayTarget, OriginalCodes, dovi_fixtures::paired_fel, present};

fn fel(enhancement: bool) -> ReadyFrame {
    let codes = |luma| {
        let mut color = ColorMetadata {
            transfer: crate::video::ColorTag::Value(16),
            ..Default::default()
        };
        color.ancillary.insert(
            "DolbyVisionRPU".into(),
            crate::video::MetadataValue::Data(paired_fel().write_hevc_unspec62_nalu().unwrap()),
        );
        let source = SourceFormat {
            family: SourceFamily::Yuv,
            sample: SampleKind::Integer,
            bits: 10,
            subsampling: (1, 1),
        };
        let planes = [vec![luma; 8], vec![512; 2], vec![512; 2]];
        OriginalCodes::new(4, 2, planes, source, color, 0, (3, 4)).unwrap()
    };
    let mut original = codes(512);
    if enhancement {
        original = original.with_enhancement(Arc::new(codes(530))).unwrap();
    }
    let precision = Arc::new(Arc::new(original).reconstruct().unwrap());
    let shown = present(&precision, DisplayMode::Auto, DisplayTarget::platform()).unwrap();
    ReadyFrame {
        pixels: image::RgbaImage::from_raw(4, 2, shown.rgba).unwrap(),
        precision,
        presentation: shown.presentation,
        alignment: (1, 1),
        properties: String::new(),
    }
}

/// Switches complete -> approximate -> complete in one preview: every visible
/// label must follow the displayed frame, with and without HDR requested.
#[gpui_kit::test]
fn preview_labels_follow_the_displayed_dolby_vision_frame(cx: &mut TestAppContext) {
    let (handle, preview) = opened(cx);
    cx.simulate_window_resize(
        handle,
        gpui_kit::size(gpui_kit::px(600.), gpui_kit::px(500.)),
    );
    handle
        .update(cx, |_, window, cx| {
            for requested in [Some(false), Some(true)] {
                for (frame, approximate) in [
                    (playback::dv_frame(), false),
                    (fel(true), false),
                    (fel(false), true),
                    (fel(true), false),
                ] {
                    preview.update(cx, |this, cx| {
                        this.hdr_preference = requested;
                        this.accept_frame(snapshot("old"), info(3), 4, frame, window, cx);
                    });
                    window.render_frame(cx);
                    // The longer label must not run into the frame counter.
                    let badge = window.find("preview-color-mode").bounds();
                    let counter = window.find("preview-frame-counter").bounds();
                    assert!(badge.right() <= counter.left());
                    let this = preview.read(cx);
                    let report = this.frame_report(window).unwrap();
                    let (sdr, sdr_notice) = this.color_status(false, "Not active").unwrap();
                    let native =
                        crate::preview::native_hdr::active_label(this.precision.as_deref());
                    let (hdr, hdr_notice) = this.color_status(true, &native).unwrap();
                    let expected = if approximate {
                        ["DV · approximate · SDR", "DV · approximate · HDR"]
                    } else {
                        ["DV · SDR", "DV · HDR"]
                    };
                    assert_eq!([sdr, hdr], expected);
                    for text in [&sdr_notice, &hdr_notice, &report] {
                        assert_eq!(text.to_lowercase().contains("approximate"), approximate);
                    }
                }
            }
        })
        .unwrap();
}
