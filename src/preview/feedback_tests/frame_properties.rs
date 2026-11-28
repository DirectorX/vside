use super::*;
use crate::video::{ColorTag, MetadataValue};
use gpui_kit::{px, size};

#[gpui_kit::test]
fn frame_properties_stay_compact_and_copy_the_report(cx: &mut TestAppContext) {
    let (handle, preview) = opened(cx);
    cx.simulate_window_resize(handle, size(px(900.), px(650.)));
    handle
        .update(cx, |_, window, cx| {
            preview.update(cx, |preview, cx| {
                let mut ready = frame(10);
                let precision = Arc::get_mut(&mut ready.precision).unwrap();
                precision.color.transfer = ColorTag::Value(16);
                precision.color.primaries = ColorTag::Value(9);
                precision.color.range = ColorTag::Value(0);
                precision.color.ancillary.insert(
                    "MasteringDisplayPrimariesX".into(),
                    MetadataValue::Floats(vec![0.68, 0.265, 0.15]),
                );
                ready.properties = "_Transfer: 16\nCustomProperty: preserved".into();
                preview.accept_frame(snapshot("test"), info(3), 5, ready, window, cx);
            });
            window.render_frame(cx);
            window.click("properties", cx);
            window.render_frame(cx);
            assert!(preview.read(cx).frame_properties_section.is_none());
            window.find("frame-properties");
            window.click(("trigger", 1_usize), cx);
            window.render_frame(cx);
            assert_eq!(preview.read(cx).frame_properties_section, Some(1));
            window.click("copy-frame-report", cx);
            let text = cx
                .read_from_clipboard()
                .and_then(|item| item.text())
                .unwrap();
            assert!(text.contains("MasteringDisplayPrimariesX: 0.68, 0.265, 0.15"));
            assert!(
                text.ends_with("Raw frame properties\n_Transfer: 16\nCustomProperty: preserved")
            );
            assert!(text.contains("No Dolby Vision indicators observed"));
        })
        .unwrap();
}
