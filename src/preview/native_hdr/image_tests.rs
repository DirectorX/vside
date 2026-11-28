use core::prelude::v1::test;
use gpui_kit::{test::TestWindowExt, *};
use std::sync::Arc;
struct Probe {
    image: Arc<RenderImage>,
    native: bool,
    zero_opacity: bool,
}
impl Render for Probe {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        if self.zero_opacity {
            div()
                .size_full()
                .child(img(self.image.clone()).size_full().opacity(0.))
        } else {
            super::image_content(self.image.clone(), self.native, None).size_full()
        }
    }
}
fn fixture() -> Arc<RenderImage> {
    Arc::new(RenderImage::new(vec![image::Frame::new(
        image::RgbaImage::from_pixel(32, 24, image::Rgba([16, 32, 64, 255])),
    )]))
}
#[gpui_kit::test]
fn opacity_zero_does_not_prevent_sdr_atlas_upload(cx: &mut TestAppContext) {
    let image = fixture();
    let owned = image.clone();
    let (handle, _) = cx
        .update(|cx| {
            init(cx);
            open_window(WindowOptions::default(), cx, |_, cx| {
                cx.new(|_| Probe {
                    image: owned,
                    native: true,
                    zero_opacity: true,
                })
            })
        })
        .unwrap();
    handle
        .update(cx, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.has_image_atlas_entry(&image));
        })
        .unwrap();
}
#[gpui_kit::test]
fn native_wrapper_omits_sdr_upload_and_restores_fallback(cx: &mut TestAppContext) {
    let image = fixture();
    let owned = image.clone();
    let (handle, view) = cx
        .update(|cx| {
            init(cx);
            open_window(WindowOptions::default(), cx, |_, cx| {
                cx.new(|_| Probe {
                    image: owned,
                    native: true,
                    zero_opacity: false,
                })
            })
        })
        .unwrap();
    handle
        .update(cx, |_, window, cx| {
            window.render_frame(cx);
            assert!(!window.has_image_atlas_entry(&image));
            view.update(cx, |p, cx| {
                p.native = false;
                cx.notify();
            });
            window.render_frame(cx);
            assert!(window.has_image_atlas_entry(&image));
        })
        .unwrap();
}
