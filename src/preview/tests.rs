mod window_lifetime;
mod zoomed_crop;
use super::{Preview, render_image};
use crate::services::vapoursynth::OutputInfo;
use gpui_kit::{AppContext, TestAppContext, WindowOptions, init, open_window};

fn crop_preview(cx: &mut TestAppContext) -> (gpui_kit::AnyWindowHandle, gpui_kit::Entity<Preview>) {
    cx.update(|cx| {
        init(cx);
        open_window(WindowOptions::default(), cx, |window, cx| {
            let view = cx.new(|cx| Preview::new(window, cx));
            view.update(cx, |this, cx| {
                this.outputs.push(OutputInfo {
                    index: 0,
                    width: 104,
                    height: 80,
                    frames: 3,
                    fps_num: 24,
                    fps_den: 1,
                    format: "YUV420P10".into(),
                });
                this.crop_alignment = (2, 2);
                this.accept_pixels(
                    image::RgbaImage::from_pixel(104, 80, image::Rgba([20, 30, 40, 255])),
                    window,
                    cx,
                );
                this.shown = Some(0);
                this.allow_crop_insertion(cx);
                this.focus.focus(window, cx);
            });
            view
        })
        .unwrap()
    })
}

fn edit_crop_number(
    cx: &mut TestAppContext,
    handle: gpui_kit::AnyWindowHandle,
    preview: &gpui_kit::Entity<Preview>,
    field: usize,
    text: &str,
) {
    use gpui_kit::EntityInputHandler;
    handle
        .update(cx, |_, window, cx| {
            let state = preview.read(cx).crop_controls.fields[field].clone();
            state.update(cx, |state, cx| {
                state.focus(window, cx);
                state.set_selected_range(0..state.value().len(), cx);
                state.replace_text_in_range(None, text, window, cx);
            });
        })
        .unwrap();
    cx.run_until_parked();
}

#[gpui_kit::test]
fn crop_controls_update_local_preview_and_emit_only_on_insert(cx: &mut TestAppContext) {
    use gpui_kit::test::TestWindowExt;
    use std::{cell::RefCell, rc::Rc};
    let (handle, preview) = crop_preview(cx);
    let events = Rc::new(RefCell::new(Vec::new()));
    cx.update(|cx| {
        let events = events.clone();
        cx.subscribe(&preview, move |_, event: &super::InsertCropSnippet, _| {
            events.borrow_mut().push(event.0.clone())
        })
        .detach();
    });
    handle
        .update(cx, |_, window, cx| window.click("crop", cx))
        .unwrap();
    edit_crop_number(cx, handle, &preview, 0, "8");
    cx.update(|cx| {
        let this = preview.read(cx);
        assert!(this.crop_enabled);
        assert_eq!(this.crop.unwrap().left, 8);
        assert_eq!(
            this.image.as_ref().unwrap().as_bytes(0).unwrap().len(),
            96 * 80 * 4
        );
        assert_eq!(this.pixels.as_ref().unwrap().dimensions(), (104, 80));
        assert!(this.crop_can_insert(cx));
    });
    assert!(events.borrow().is_empty());
    handle
        .update(cx, |_, window, cx| window.click("crop-insert", cx))
        .unwrap();
    cx.run_until_parked();
    assert_eq!(
        events.borrow().as_slice(),
        &["***CLIP*** = core.std.CropRel(***CLIP***, left=8, top=0, right=0, bottom=0)"]
    );
    handle
        .update(cx, |_, window, cx| window.click("crop", cx))
        .unwrap();
    cx.update(|cx| {
        assert_eq!(
            preview
                .read(cx)
                .image
                .as_ref()
                .unwrap()
                .as_bytes(0)
                .unwrap()
                .len(),
            104 * 80 * 4
        )
    });
}

#[gpui_kit::test]
fn crop_rejects_unaligned_or_incomplete_input_and_does_not_seek_while_editing(
    cx: &mut TestAppContext,
) {
    use gpui_kit::test::TestWindowExt;
    let (handle, preview) = crop_preview(cx);
    handle
        .update(cx, |_, window, cx| window.click("crop", cx))
        .unwrap();
    edit_crop_number(cx, handle, &preview, 0, "9");
    cx.update(|cx| assert!(!preview.read(cx).crop_can_insert(cx)));
    edit_crop_number(cx, handle, &preview, 0, "8");
    cx.update(|cx| assert!(preview.read(cx).crop_can_insert(cx)));
    cx.simulate_keystrokes(handle, "right c");
    cx.update(|cx| {
        assert_eq!(preview.read(cx).desired, 0);
        assert!(preview.read(cx).crop_enabled);
    });
    edit_crop_number(cx, handle, &preview, 0, "");
    cx.update(|cx| assert!(!preview.read(cx).crop_can_insert(cx)));
    cx.simulate_keystrokes(handle, "enter");
    cx.run_until_parked();
    cx.update(|cx| assert!(preview.read(cx).crop_can_insert(cx)));
    handle
        .update(cx, |_, window, cx| window.click("crop-reset", cx))
        .unwrap();
    cx.update(|cx| assert_eq!(preview.read(cx).crop.unwrap().left, 0));
}

#[gpui_kit::test]
fn crop_mode_and_zoom_defaults_are_remembered_across_previews_in_this_run(cx: &mut TestAppContext) {
    use gpui_kit::{EntityInputHandler, test::TestWindowExt};
    let (handle, preview) = crop_preview(cx);
    handle
        .update(cx, |_, window, cx| {
            window.click("crop", cx);
            window.click("crop-absolute", cx);
            let zoom = preview.read(cx).crop_controls.zoom.clone();
            zoom.update(cx, |state, cx| {
                state.set_selected_range(0..state.value().len(), cx);
                state.replace_text_in_range(None, "3", window, cx);
            });
        })
        .unwrap();
    cx.run_until_parked();
    handle
        .update(cx, |_, window, cx| {
            assert_eq!(preview.read(cx).crop_mode, super::crop::Mode::Absolute);
            let next = cx.new(|cx| Preview::new(window, cx));
            assert_eq!(next.read(cx).crop_mode, super::crop::Mode::Absolute);
            assert_eq!(next.read(cx).crop_zoom, 3);
        })
        .unwrap();
}

#[gpui_kit::test]
fn frame_dimension_changes_reset_crop_but_same_size_frames_keep_it(cx: &mut TestAppContext) {
    let (handle, preview) = crop_preview(cx);
    handle
        .update(cx, |_, window, cx| {
            preview.update(cx, |this, cx| {
                this.crop.as_mut().unwrap().edit(
                    super::crop::Field::Left,
                    8,
                    super::crop::Mode::Relative,
                );
                this.accept_pixels(image::RgbaImage::new(104, 80), window, cx);
                assert_eq!(this.crop.unwrap().left, 8);
                this.accept_pixels(image::RgbaImage::new(16, 12), window, cx);
                assert_eq!(this.crop.unwrap(), super::crop::Rect::full(16, 12).unwrap());
                this.busy = true;
                assert!(!this.crop_can_insert(cx));
            })
        })
        .unwrap();
}

#[gpui_kit::test]
fn zoomed_preview_and_crop_keep_all_edges_reachable_and_small_images_centered(
    cx: &mut TestAppContext,
) {
    use gpui_kit::{ScrollDelta, point, px, test::TestWindowExt};
    let (handle, preview) = crop_preview(cx);
    for (crop, (width, height)) in [false, true]
        .into_iter()
        .flat_map(|crop| [(1280, 720), (1280, 80), (100, 720)].map(|dimensions| (crop, dimensions)))
    {
        handle
            .update(cx, |_, window, cx| {
                preview.update(cx, |this, cx| {
                    this.zoom = 3;
                    this.crop_enabled = crop;
                    this.crop_zoom = 2;
                    this.accept_pixels(image::RgbaImage::new(width, height), window, cx);
                });
                window.render_frame(cx);
                let viewport = window.find("preview-canvas").bounds();
                let image = window.find("preview-frame").bounds();
                let margin_x = (viewport.size.width - image.size.width).max(px(0.)) / 2.;
                let margin_y = (viewport.size.height - image.size.height).max(px(0.)) / 2.;
                assert!(
                    (image.left() - viewport.left() - margin_x).abs() <= px(1.),
                    "left edge must start at scroll origin"
                );
                assert!(
                    (image.top() - viewport.top() - margin_y).abs() <= px(1.),
                    "top edge must start at scroll origin: crop={crop}, viewport={viewport:?}, image={image:?}"
                );
                // Native scrolling axis-locks diagonal wheel deltas.
                for delta in [point(px(-100000.), px(0.)), point(px(0.), px(-100000.))] {
                    window.scroll("preview-canvas", ScrollDelta::Pixels(delta), cx);
                }
                let image = window.find("preview-frame").bounds();
                assert!(
                    (image.right() - viewport.right() + margin_x).abs() <= px(1.),
                    "right edge must be reachable: crop={crop}, viewport={viewport:?}, image={image:?}"
                );
                assert!(
                    (image.bottom() - viewport.bottom() + margin_y).abs() <= px(1.),
                    "bottom edge must be reachable: crop={crop}, viewport={viewport:?}, image={image:?}"
                );
                for delta in [point(px(100000.), px(0.)), point(px(0.), px(100000.))] {
                    window.scroll("preview-canvas", ScrollDelta::Pixels(delta), cx);
                }
                let image = window.find("preview-frame").bounds();
                assert!((image.left() - viewport.left() - margin_x).abs() <= px(1.));
                assert!((image.top() - viewport.top() - margin_y).abs() <= px(1.));
                // Shrinking content while scrolled to the end must also clear
                // obsolete overflow offsets and restore centering.
                for delta in [point(px(-100000.), px(0.)), point(px(0.), px(-100000.))] {
                    window.scroll("preview-canvas", ScrollDelta::Pixels(delta), cx);
                }
                preview.update(cx, |this, cx| {
                    this.accept_pixels(image::RgbaImage::new(104, 80), window, cx)
                });
                window.render_frame(cx);
                let viewport = window.find("preview-canvas").bounds();
                let image = window.find("preview-frame").bounds();
                assert!((image.center().x - viewport.center().x).abs() <= px(1.));
                assert!((image.center().y - viewport.center().y).abs() <= px(1.));
            })
            .unwrap();
    }
}

#[test]
fn gpu_pixels_are_bgra_but_export_pixels_remain_rgba() {
    let rgba = image::RgbaImage::from_raw(1, 1, vec![255, 12, 4, 255]).unwrap();
    assert_eq!(render_image(&rgba).as_bytes(0).unwrap(), &[4, 12, 255, 255]);
    assert_eq!(rgba.as_raw(), &[255, 12, 4, 255]);
}

#[gpui_kit::test]
fn close_command_removes_preview_window(cx: &mut TestAppContext) {
    let (handle, _) = cx.update(|cx| {
        init(cx);
        open_window(WindowOptions::default(), cx, |window, cx| {
            let view = cx.new(|cx| Preview::new(window, cx));
            view.update(cx, |view, cx| view.focus.focus(window, cx));
            view
        })
        .unwrap()
    });
    cx.dispatch_action(handle, crate::app_menus::CloseDocument);
    cx.run_until_parked();
    assert!(!cx.windows().contains(&handle));
}

#[gpui_kit::test]
fn seek_clamps_to_valid_frame_range(cx: &mut TestAppContext) {
    let (handle, preview) = cx.update(|cx| {
        init(cx);
        open_window(WindowOptions::default(), cx, |window, cx| {
            cx.new(|cx| Preview::new(window, cx))
        })
        .unwrap()
    });
    handle
        .update(cx, |_, window, cx| {
            preview.update(cx, |this, cx| {
                this.outputs.push(OutputInfo {
                    index: 7,
                    width: 16,
                    height: 16,
                    frames: 3,
                    fps_num: 24,
                    fps_den: 1,
                    format: "RGB24".into(),
                });
                this.seek(usize::MAX, window, cx);
                assert_eq!(this.desired, 2);
                this.seek(0, window, cx);
                assert_eq!(this.desired, 0);
                assert_eq!(this.slider.read(cx).max_value(), 2.);
            })
        })
        .unwrap();
}
