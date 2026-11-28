use super::*;
use gpui_kit::px;

#[gpui_kit::test]
fn compact_preview_integrates_tools_in_title_bar_and_keeps_timeline_below_canvas(
    cx: &mut TestAppContext,
) {
    let (handle, preview) = opened(cx);
    let source = cx.update(|cx| preview.read(cx).precision.clone().unwrap());
    handle
        .update(cx, |_, window, cx| {
            window.render_frame(cx);
            let titlebar = window.find("title-bar").bounds();
            let title = window.find("preview-window-title").bounds();
            let tools = window.find("preview-view-tools").bounds();
            let canvas = window.find("preview-canvas").bounds();
            let transport = window.find("preview-transport").bounds();
            let timeline = window.find("preview-timeline").bounds();
            assert!(title.right() <= tools.left() && title.size.width > px(0.));
            assert!(tools.top() <= transport.top() && transport.bottom() <= tools.bottom());
            assert!(titlebar.top() <= tools.top() && tools.bottom() <= titlebar.bottom());
            assert_eq!(titlebar.bottom(), canvas.top());
            assert!(canvas.bottom() <= timeline.top());
            assert!(timeline.bottom() <= window.find("preview-status").bounds().top());
            let left = window.find("preview-left-controls").bounds();
            let gap = window.find("preview-titlebar-gap").bounds();
            let right = window.find("preview-right-controls").bounds();
            assert!(left.right() <= gap.left() && gap.right() <= right.left());
            assert!(gap.size.width >= px(8.));
            assert_eq!(gap.top(), tools.top());
            assert_eq!(gap.bottom(), tools.bottom());
            let outputs = window.find("preview-outputs").bounds();
            let first_output = window.find(("output", 0_usize)).bounds();
            assert!(outputs.left() <= first_output.left() && first_output.right() <= outputs.right());
            for id in [
                "crop",
                "zoom",
                "display-settings",
                "properties",
                "snapshot",
                "first",
                "previous",
                "play",
                "next",
                "last",
            ] {
                let bounds = window.find(id).bounds();
                assert!(
                    bounds.left() >= px(0.) && bounds.right() <= px(600.),
                    "{id} must fit compact window: {bounds:?}; controls {tools:?}; title bar {titlebar:?}"
                );
                assert!(
                    titlebar.top() <= bounds.top() && bounds.bottom() <= titlebar.bottom(),
                    "{id} must be in title bar"
                );
            }
            let generation = preview.read(cx).generation;
            window.click("display-settings", cx);
            assert!(preview.read(cx).show_display && !preview.read(cx).show_properties);
            window.render_frame(cx);
            let panel = window.find("preview-inspector").bounds();
            let canvas = window.find("preview-canvas").bounds();
            assert!(
                canvas.size.width > px(0.)
                    && canvas.right() <= panel.left()
                    && panel.right() <= px(600.)
            );
            // Opening settings must not refresh or reinterpret ordinary input.
            let state = preview.read(cx);
            assert_eq!(state.display_mode, DisplayMode::Auto);
            assert!(!state.dovi_playback && !state.native.requested());
            assert_eq!(state.generation, generation);
            assert!(Arc::ptr_eq(state.precision.as_ref().unwrap(), &source));
            window.click("properties", cx);
            assert!(preview.read(cx).show_properties && !preview.read(cx).show_display);
            window.click("close-inspector", cx);
            assert!(!preview.read(cx).show_properties && !preview.read(cx).show_display);
            assert!(preview.read(cx).error.is_none());
        })
        .unwrap();
}

#[gpui_kit::test]
fn compact_preview_keeps_many_outputs_and_timeline_reachable(cx: &mut TestAppContext) {
    let (handle, preview) = opened(cx);
    handle
        .update(cx, |_, window, cx| {
            preview.update(cx, |this, cx| {
                this.name = "Long preview script name with many outputs.vpy".into();
                this.outputs = (0..8).map(|i| info(100 + i)).collect();
                this.zoom = 3;
                this.session = None;
                cx.notify();
            });
            window.render_frame(cx);
            let menu = window.find("output-menu").bounds();
            let gap = window.find("preview-titlebar-gap").bounds();
            assert!(menu.right() <= gap.left());
            assert!(window.find("snapshot").bounds().right() <= px(600.));
            window.click("output-menu", cx);
        })
        .unwrap();
    cx.run_until_parked();
    handle
        .update(cx, |_, window, cx| {
            for _ in 0..8 {
                window.press("down", cx);
            }
            window.press("enter", cx);
            assert_eq!(preview.read(cx).output, 7);
            window.click("display-settings", cx);
            window.render_frame(cx);
            assert!(window.find("preview-canvas").bounds().size.width >= px(300.));
            let timeline = window.find("slider-bar-container").bounds();
            window.click_at(
                "slider-bar-container",
                gpui_kit::point(timeline.size.width * 0.8, timeline.size.height / 2.),
                cx,
            );
        })
        .unwrap();
    cx.run_until_parked();
    cx.update(|cx| {
        assert!(preview.read(cx).desired > 4);
        assert!(preview.read(cx).show_display);
    });
}

#[gpui_kit::test]
fn preview_title_grows_with_window_without_crowding_controls(cx: &mut TestAppContext) {
    let (handle, preview) = opened(cx);
    cx.update(|cx| {
        preview.update(cx, |this, cx| {
            this.name = "A long script name that deserves space in the preview.vpy".into();
            this.zoom = 3;
            cx.notify();
        });
    });
    for (width, min_title) in [(600., 44.), (719., 135.), (720., 136.), (1100., 280.)] {
        cx.simulate_window_resize(handle, gpui_kit::size(px(width), px(500.)));
        handle
            .update(cx, |_, window, cx| {
                window.render_frame(cx);
                let title = window.find("preview-window-title").bounds();
                let gap = window.find("preview-titlebar-gap").bounds();
                let snapshot = window.find("snapshot").bounds();
                assert!(
                    title.size.width >= px(min_title),
                    "title too narrow at {width}: {title:?}"
                );
                assert!(gap.size.width >= px(8.));
                assert!(
                    snapshot.right() <= px(width),
                    "snapshot outside window at {width}: {snapshot:?}"
                );
            })
            .unwrap();
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[gpui_kit::test]
fn wide_preview_centers_transport_in_windowed_and_fullscreen_modes(cx: &mut TestAppContext) {
    let (handle, _) = opened(cx);
    for (width, fullscreen) in [(1100., false), (1512., false), (1100., true), (1920., true)] {
        cx.simulate_window_resize(handle, gpui_kit::size(px(width), px(500.)));
        handle
            .update(cx, |_, window, cx| {
                if window.is_fullscreen() != fullscreen {
                    window.toggle_fullscreen();
                }
                window.render_frame(cx);
                assert_eq!(window.is_fullscreen(), fullscreen);
                let title = window.find("preview-window-title").bounds();
                let left = window.find("preview-left-controls").bounds();
                let right = window.find("preview-right-controls").bounds();
                let center = left.left() + left.size.width / 2.;
                assert!(
                    (center - px(width / 2.)).abs() <= px(1.),
                    "transport not centered: {left:?}"
                );
                assert!(title.right() <= left.left() && left.right() <= right.left());
                assert!(left.left() >= px(0.) && right.right() <= px(width));
            })
            .unwrap();
    }
}

#[gpui_kit::test]
fn escape_closes_inspector_and_restores_trigger_focus(cx: &mut TestAppContext) {
    let (handle, preview) = opened(cx);
    handle
        .update(cx, |_, window, cx| {
            window.click("display-settings", cx);
            window.render_frame(cx);
            assert!(preview.read(cx).inspector_focus.is_focused(window));
            click_inspector(window, "cadence-catch-up", cx);
            window.press("escape", cx);
            assert!(!preview.read(cx).show_display);
            assert!(preview.read(cx).display_settings_focus.is_focused(window));
            assert!(!preview.read(cx).playing);

            window.click("properties", cx);
            window.render_frame(cx);
            window.press("escape", cx);
            assert!(!preview.read(cx).show_properties);
            assert!(preview.read(cx).properties_focus.is_focused(window));
            assert_eq!(preview.read(cx).shown, Some(4));
            window.render_frame(cx);
            window.press("escape", cx);
        })
        .unwrap();
    cx.run_until_parked();
    assert!(!cx.windows().contains(&handle));
}

#[gpui_kit::test]
fn cadence_controls_pause_without_granting_dv_or_replacing_source(cx: &mut TestAppContext) {
    let (handle, preview) = opened(cx);
    handle
        .update(cx, |_, window, cx| {
            window.click("display-settings", cx);
            preview.update(cx, |this, _| this.playing = true);
            click_inspector(window, "cadence-catch-up", cx);
            assert!(preview.read(cx).playback_catch_up);
            assert!(!preview.read(cx).playing);
            assert!(!preview.read(cx).dovi_playback);
        })
        .unwrap();
    // Focused switch owns Space; it must not also start preview playback.
    handle
        .update(cx, |_, window, cx| window.press("space", cx))
        .unwrap();
    cx.run_until_parked();
    cx.update(|cx| {
        let state = preview.read(cx);
        assert!(!state.playback_catch_up);
        assert!(!state.playing);
        assert_eq!(state.shown, Some(4));
        assert!(state.error.is_none());
    });
}
