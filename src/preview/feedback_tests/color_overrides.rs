use super::*;
use crate::video::ColorOverrides;

#[gpui_kit::test]
fn output_overrides_are_isolated_and_script_changes_clear_them(cx: &mut TestAppContext) {
    let (handle, preview) = opened(cx);
    handle
        .update(cx, |_, window, cx| {
            preview.update(cx, |this, cx| {
                assert!(this.can_edit_colors());
                this.color_overrides.insert(
                    3,
                    ColorOverrides {
                        transfer: Some(13),
                        ..Default::default()
                    },
                );
                assert_eq!(this.current_color_overrides().transfer, Some(13));
                this.output = 1;
                assert!(this.current_color_overrides().is_default());
                this.color_overrides.insert(
                    9,
                    ColorOverrides {
                        primaries: Some(9),
                        ..Default::default()
                    },
                );
                this.output = 0;
                assert_eq!(this.current_color_overrides().transfer, Some(13));
                assert!(
                    !this.frame_matches_output(),
                    "Old interpretation must not claim a matching frame"
                );
                let generation = this.generation;
                this.set_color_overrides(
                    ColorOverrides {
                        transfer: Some(16),
                        ..Default::default()
                    },
                    window,
                    cx,
                );
                assert!(this.generation > generation);
                assert!(this.busy);
            })
        })
        .unwrap();
    cx.run_until_parked();
    handle
        .update(cx, |_, window, cx| {
            preview.update(cx, |this, cx| {
                // Same script refresh retains choices; script edit invalidates them.
                this.begin_reload(snapshot("old"), cx);
                assert_eq!(this.current_color_overrides().transfer, Some(16));
                this.source_changed((*snapshot("changed script")).clone(), cx);
                assert!(this.color_overrides.is_empty());
                assert!(!this.can_edit_colors());
                assert_eq!(this.pixels.as_ref().unwrap().get_pixel(0, 0)[0], 10);
                this.loading = false;
                this.busy = false;
                this.set_color_overrides(
                    ColorOverrides {
                        transfer: Some(13),
                        ..Default::default()
                    },
                    window,
                    cx,
                );
                assert!(
                    this.color_overrides.is_empty(),
                    "No edits against stale evaluation"
                );
            })
        })
        .unwrap();
}

#[gpui_kit::test]
fn failed_first_conversion_keeps_evaluated_session_for_correction_not_last_good_relabel(
    cx: &mut TestAppContext,
) {
    let (handle, preview) = opened(cx);
    handle
        .update(cx, |_, window, cx| {
            preview.update(cx, |this, cx| {
                let source = snapshot("new graph");
                let generation = this.begin_reload(source.clone(), cx);
                this.finish_reload(
                    generation,
                    Ok(LoadedPreview {
                        session: RuntimeSession::disconnected(),
                        outputs: vec![info(9)],
                        output: 0,
                        number: 0,
                        frame: Err(anyhow::anyhow!("Invalid matrix")),
                        snapshot: source,
                    }),
                    window,
                    cx,
                );
                assert!(this.session.is_some() && this.can_edit_colors());
                assert!(this.refresh_failed);
                assert!(this.error.as_ref().unwrap().contains("Invalid matrix"));
                assert_eq!(this.shown, Some(4));
                assert_eq!(this.display_info().unwrap().index, 3);
                assert_eq!(this.info().unwrap().index, 9);
                assert!(this.is_stale());
                this.set_color_overrides(
                    ColorOverrides {
                        matrix: Some(0),
                        ..Default::default()
                    },
                    window,
                    cx,
                );
                assert_eq!(this.current_color_overrides().matrix, Some(0));
                assert!(this.busy);
                assert_eq!(this.shown, Some(4));
            })
        })
        .unwrap();
}

#[gpui_kit::test]
fn changed_output_signature_clears_old_color_choices(cx: &mut TestAppContext) {
    let (handle, preview) = opened(cx);
    handle
        .update(cx, |_, window, cx| {
            preview.update(cx, |this, cx| {
                this.color_overrides.insert(
                    3,
                    ColorOverrides {
                        primaries: Some(9),
                        ..Default::default()
                    },
                );
                this.color_overrides.insert(
                    9,
                    ColorOverrides {
                        transfer: Some(16),
                        ..Default::default()
                    },
                );
                let source = snapshot("old");
                let generation = this.begin_reload(source.clone(), cx);
                let mut changed = info(3);
                changed.width = 64;
                this.finish_reload(
                    generation,
                    Ok(LoadedPreview {
                        session: RuntimeSession::disconnected(),
                        outputs: vec![changed],
                        output: 0,
                        number: 0,
                        frame: Err(anyhow::anyhow!("conversion failed")),
                        snapshot: source,
                    }),
                    window,
                    cx,
                );
                assert!(
                    this.color_overrides.is_empty(),
                    "Changed/disappeared output must not inherit choices"
                );
            })
        })
        .unwrap();
}

#[gpui_kit::test]
fn color_dropdowns_choose_directly_and_reset_current_output(cx: &mut TestAppContext) {
    let (handle, preview) = opened(cx);
    cx.simulate_window_resize(
        handle,
        gpui_kit::size(gpui_kit::px(900.), gpui_kit::px(700.)),
    );
    handle
        .update(cx, |_, window, cx| {
            window.click("display-settings", cx);
            click_inspector(window, ("trigger", 0_usize), cx);
            window.render_frame(cx);
        })
        .unwrap();
    for _ in 0..30 {
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(16));
        handle
            .update(cx, |_, window, cx| window.render_frame(cx))
            .unwrap();
    }
    handle
        .update(cx, |_, window, cx| {
            click_inspector(window, "color-transfer", cx)
        })
        .unwrap();
    cx.run_until_parked();
    handle
        .update(cx, |_, window, cx| {
            window.render_frame(cx);
            window.within("popup-menu").click(2usize, cx); // sRGB
        })
        .unwrap();
    cx.run_until_parked();
    cx.update(|cx| {
        assert_eq!(
            preview.read(cx).current_color_overrides().transfer,
            Some(13)
        )
    });
    handle
        .update(cx, |_, window, cx| {
            click_inspector(window, "reset-color", cx);
        })
        .unwrap();
    cx.run_until_parked();
    cx.update(|cx| assert!(preview.read(cx).current_color_overrides().is_default()));
}
