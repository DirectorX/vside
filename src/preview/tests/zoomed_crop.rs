use super::super::crop::{Field, Mode, Rect};
use super::*;
use gpui_kit::{EntityInputHandler, ScrollDelta, point, px, test::TestWindowExt};

#[gpui_kit::test]
fn zoomed_scrolled_crop_edits_use_source_coordinates_and_keep_original_pixels(
    cx: &mut TestAppContext,
) {
    let (handle, preview) = crop_preview(cx);
    let original =
        image::RgbaImage::from_fn(104, 80, |x, y| image::Rgba([x as u8, y as u8, 10, 255]));
    handle
        .update(cx, |_, window, cx| {
            preview.update(cx, |this, cx| {
                this.accept_pixels(original.clone(), window, cx)
            });
            window.click("crop", cx);
            window.click("crop-absolute", cx);
            let zoom = preview.read(cx).crop_controls.zoom.clone();
            zoom.update(cx, |state, cx| {
                state.set_selected_range(0..state.value().len(), cx);
                state.replace_text_in_range(None, "20", window, cx);
            });
        })
        .unwrap();
    cx.run_until_parked();
    handle
        .update(cx, |_, window, cx| {
            window.render_frame(cx);
            for delta in [point(px(-100000.), px(0.)), point(px(0.), px(-100000.))] {
                window.scroll("preview-canvas", ScrollDelta::Pixels(delta), cx);
            }
        })
        .unwrap();
    for (field, value) in [(0, "10"), (1, "20"), (2, "32"), (3, "24")] {
        edit_crop_number(cx, handle, &preview, field, value);
    }
    handle
        .update(cx, |_, window, cx| {
            window.render_frame(cx);
            let this = preview.read(cx);
            let rect = this.crop.unwrap();
            assert_eq!(
                (rect.left, rect.top, rect.width, rect.height),
                (10, 20, 32, 24)
            );
            assert_eq!(this.pixels.as_ref().unwrap(), &original);
            let bytes = this.image.as_ref().unwrap().as_bytes(0).unwrap();
            assert_eq!(bytes.len(), 32 * 24 * 4);
            assert_eq!(&bytes[..4], &[10, 20, 10, 255]);
            assert_eq!(&bytes[bytes.len() - 4..], &[10, 43, 41, 255]);
            let shown = window.find("preview-frame").bounds();
            assert_eq!(shown.size, gpui_kit::size(px(640.), px(480.)));
            assert_eq!(
                rect.snippet(Mode::Absolute),
                "***CLIP*** = core.std.CropAbs(***CLIP***, left=10, top=20, width=32, height=24)"
            );
            assert!(this.crop_can_insert(cx));
        })
        .unwrap();
}

#[gpui_kit::test]
#[ignore = "requires installed VapourSynth/VSScript; no native window"]
async fn generated_absolute_crop_executes_with_real_vsscript(cx: &mut TestAppContext) {
    // Real worker wakes this explicit integration test, unlike deterministic
    // UI fixtures. No live app/window is involved.
    cx.background_executor.allow_parking();
    use crate::services::vapoursynth::{RuntimeSession, ScriptSnapshot};
    let directory = tempfile::tempdir().unwrap();
    let mut rect = Rect::full(16, 12).unwrap();
    for (field, value) in [
        (Field::Left, 2),
        (Field::Top, 4),
        (Field::Width, 8),
        (Field::Height, 6),
    ] {
        rect.edit(field, value, Mode::Absolute);
    }
    let snippet = rect.snippet(Mode::Absolute).replace("***CLIP***", "clip");
    let snapshot = ScriptSnapshot {
        path: directory.path().join("crop.vpy"),
        source: format!(
            "import vapoursynth as vs\ncore=vs.core\nclip=core.std.BlankClip(width=16,height=12,format=vs.RGB24,length=1)\nclip.set_output(1)\n{snippet}\nclip.set_output(0)\n"
        ),
    };
    let (session, outputs) = RuntimeSession::open(snapshot, true).await.unwrap();
    for (index, size) in [(0, (8, 6)), (1, (16, 12))] {
        let info = outputs.iter().find(|info| info.index == index).unwrap();
        assert_eq!((info.width, info.height), size);
        let frame = session
            .source_frame(index, 0, crate::video::DisplayMode::Auto)
            .await
            .unwrap();
        assert_eq!(frame.precision.dimensions(), (size.0 as u32, size.1 as u32));
    }
}
