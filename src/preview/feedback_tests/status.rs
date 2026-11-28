use super::*;
use crate::preview::RefreshPreview;
use gpui_kit::{px, size};

#[gpui_kit::test]
fn status_groups_stay_aligned_at_compact_and_wide_sizes_in_every_activity_state(
    cx: &mut TestAppContext,
) {
    let (handle, preview) = opened(cx);
    handle
        .update(cx, |_, _, cx| {
            preview.update(cx, |this, _| {
                let info = &mut this.displayed.as_mut().unwrap().info;
                info.width = 3840;
                info.height = 2160;
                info.frames = 248289;
                info.fps_num = 24000;
                info.fps_den = 1001;
                info.format = "YUV420P10".repeat(20);
                this.shown = Some(147892);
            })
        })
        .unwrap();
    for width in [600., 760., 960.] {
        cx.simulate_window_resize(handle, size(px(width), px(500.)));
        for state in 0..6 {
            handle
                .update(cx, |_, window, cx| {
                    preview.update(cx, |this, cx| {
                        this.loading = state == 1;
                        this.refresh_failed = state == 2;
                        this.busy = state == 3;
                        this.playing = state == 4;
                        this.playback_catch_up = state == 4;
                        this.source_changed(
                            (*snapshot(if state == 5 { "edited" } else { "old" })).clone(),
                            cx,
                        );
                    });
                    window.render_frame(cx);
                    let bar = window.find("preview-status").bounds();
                    let metadata = window.find("frame-provenance").bounds();
                    let dimensions = window.find("preview-dimensions").bounds();
                    let details = window.find("preview-status-details").bounds();
                    let color = window.find("preview-color-mode").bounds();
                    let counter = window.find("preview-frame-counter").bounds();
                    assert_eq!(bar.size.height, px(28.));
                    assert!(metadata.right() <= details.left());
                    assert!(
                        dimensions.right() <= metadata.right(),
                        "Resolution must not be displaced by long format text"
                    );
                    assert!(color.right() <= counter.left());
                    assert_eq!(counter.right(), bar.right() - px(12.));
                    assert!(details.left() >= px(0.) && details.right() <= px(width));
                    if width >= 760. {
                        let format = window.find("preview-format").bounds();
                        let rate = window.find("preview-rate").bounds();
                        assert!(format.right() <= rate.left());
                        assert!(rate.right() <= metadata.right());
                    } else {
                        assert!(window.find_all("preview-format").is_empty());
                    }
                    if matches!(state, 1 | 3) {
                        assert_eq!(
                            window.find("preview-status-state").bounds().size,
                            size(px(20.), px(20.))
                        );
                    }
                    if matches!(state, 2 | 5) {
                        let action = window.find("preview-status-refresh").bounds();
                        assert!(color.right() <= action.left() && action.right() <= counter.left());
                    }
                })
                .unwrap();
        }
    }
}

#[gpui_kit::test]
fn status_refresh_uses_existing_event_without_changing_displayed_frame(cx: &mut TestAppContext) {
    let (handle, preview) = opened(cx);
    let count = std::rc::Rc::new(std::cell::Cell::new(0));
    let observed = count.clone();
    let _subscription = cx.update(|cx| {
        cx.subscribe(&preview, move |_, _: &RefreshPreview, _| {
            observed.set(observed.get() + 1)
        })
    });
    cx.run_until_parked();
    let original = cx.update(|cx| preview.read(cx).precision.clone().unwrap());
    for failed in [false, true] {
        handle
            .update(cx, |_, window, cx| {
                preview.update(cx, |this, cx| {
                    this.source_changed((*snapshot("edited")).clone(), cx);
                    this.refresh_failed = failed;
                });
                window.render_frame(cx);
                window.click("preview-status-refresh", cx);
            })
            .unwrap();
        cx.run_until_parked();
        cx.update(|cx| {
            assert!(Arc::ptr_eq(
                preview.read(cx).precision.as_ref().unwrap(),
                &original
            ))
        });
    }
    assert_eq!(count.get(), 2);
}
