//! Compact status rail: clip metadata, presentation/state, then frame position.
use super::*;
use gpui_kit::component::Icon;

fn divider(cx: &App) -> Div {
    div()
        .flex_shrink_0()
        .w(px(1.))
        .h(px(12.))
        .bg(cx.theme().border)
}

fn activity_spinner(notice: &'static str) -> AnyElement {
    div()
        .id("preview-status-state")
        .test_support()
        .flex()
        .items_center()
        .justify_center()
        .size(px(20.))
        .child(Spinner::new().icon(IconName::LoaderCircle).small())
        .tooltip(move |window, cx| Tooltip::new(notice).build(window, cx))
        .into_any_element()
}

impl Preview {
    /// Badge text and hover explanation for the displayed frame.
    pub(super) fn color_status(
        &self,
        native_active: bool,
        native_notice: &str,
    ) -> Option<(&'static str, String)> {
        let frame = self.precision.as_ref()?;
        if native_active {
            let label = frame.dovi_fidelity().map_or("HDR", |f| f.badge(true));
            return Some((label, native_notice.to_owned()));
        }
        let Some(presentation) = self.presentation else {
            return Some(("Diagnostic", frame.color.display_notice().into()));
        };
        let mut notice = presentation.describe(&frame.color);
        if presentation.is_diagnostic() {
            return Some(("Diagnostic", notice));
        }
        if self.native.requested() && presentation.is_hdr_source() {
            notice = format!(
                "Showing HDR source in SDR.\n{notice}\n{native_notice}\nSee Display settings for Native HDR."
            );
        }
        let label = presentation.badge(&frame.color);
        Some((label.strip_suffix(" · Display P3").unwrap_or(label), notice))
    }

    pub(super) fn status_bar(
        &self,
        native_active: bool,
        native_notice: &str,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let info = self.display_info();
        let wide = window.bounds().size.width >= px(760.);
        let show_rate = window.bounds().size.width >= px(560.);
        let provenance = self
            .displayed
            .as_ref()
            .map(|shown| {
                format!(
                    "Output {} · {} × {} · {} · {:.3} fps\n{}",
                    shown.info.index,
                    shown.info.width,
                    shown.info.height,
                    shown.info.format,
                    shown.info.fps(),
                    shown.snapshot.path.display()
                )
            })
            .unwrap_or_else(|| "No frame rendered yet".into());
        let metadata = div()
            .id("frame-provenance")
            .test_support()
            .flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .gap_2()
            .overflow_hidden()
            .when_some(info, |row, info| {
                row.child(div().flex_shrink_0().child(format!("Out {}", info.index)))
                    .child(divider(cx))
                    .child(
                        div()
                            .id("preview-dimensions")
                            .test_support()
                            .flex_shrink_0()
                            .text_color(cx.theme().foreground)
                            .child(format!("{} × {}", info.width, info.height)),
                    )
                    .when(wide, |row| {
                        row.child(
                            div()
                                .id("preview-format")
                                .test_support()
                                .min_w_0()
                                .max_w(px(160.))
                                .text_ellipsis()
                                .child(info.format.clone()),
                        )
                    })
                    .when(show_rate, |row| {
                        row.child(
                            div()
                                .id("preview-rate")
                                .test_support()
                                .flex_shrink_0()
                                .child(format!("{:.3} fps", info.fps())),
                        )
                    })
            })
            .when(info.is_none(), |row| row.child("No frame"))
            .tooltip(move |window, cx| Tooltip::new(provenance.clone()).build(window, cx));

        let fallback = !native_active
            && self.native.requested()
            && self.presentation.is_some_and(Presentation::is_hdr_source);
        let color = self.color_status(native_active, native_notice);
        let color = color.map(|(label, notice)| {
            div()
                .id("preview-color-mode")
                .test_support()
                .flex_shrink_0()
                .font_medium()
                .text_color(cx.theme().foreground)
                .child(
                    div()
                        .id(if fallback {
                            "preview-sdr-fallback"
                        } else {
                            "preview-color-label"
                        })
                        .test_support()
                        .child(label),
                )
                .tooltip(move |window, cx| Tooltip::new(notice.clone()).build(window, cx))
        });

        let state = if self.loading {
            Some(activity_spinner("Evaluating script"))
        } else if self.refresh_failed || self.is_stale() {
            let failed = self.refresh_failed;
            Some(
                Button::new("preview-status-refresh")
                    .ghost()
                    .small()
                    .h(px(20.))
                    .px_1()
                    .icon(if failed {
                        IconName::CircleAlert
                    } else {
                        IconName::RotateCw
                    })
                    .label(if failed {
                        "Failed · Retry"
                    } else {
                        "Outdated · Refresh"
                    })
                    .accessibility_label(if failed {
                        "Retry preview"
                    } else {
                        "Refresh outdated preview"
                    })
                    .when(failed, |button| button.text_color(cx.theme().danger))
                    .tooltip(if failed {
                        "Preview refresh failed. Retry after resolving the error above."
                    } else {
                        "Showing an earlier script snapshot. Refresh to preview your edits."
                    })
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(RefreshPreview)))
                    .into_any_element(),
            )
        } else if self.playing {
            let notice = if self.playback_catch_up {
                "Catch-up playback · source frames may be skipped"
            } else {
                "Playing"
            };
            Some(
                div()
                    .id("preview-status-state")
                    .test_support()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(Icon::new(IconName::Play).size(px(12.)))
                    .child("Playing")
                    .tooltip(move |window, cx| Tooltip::new(notice).build(window, cx))
                    .into_any_element(),
            )
        } else if self.busy {
            Some(activity_spinner("Rendering frame"))
        } else {
            None
        };

        div()
            .id("preview-status")
            .test_support()
            .flex()
            .items_center()
            .flex_shrink_0()
            .h(px(28.))
            .px_3()
            .gap_3()
            .border_t_1()
            .border_color(cx.theme().border)
            .bg(cx.theme().background)
            .map(|bar| crate::window::round_window_bottom(bar, window, cx))
            .text_size(px(12.))
            .text_color(cx.theme().muted_foreground)
            .child(metadata)
            .child(
                div()
                    .id("preview-status-details")
                    .test_support()
                    .flex()
                    .items_center()
                    .flex_shrink_0()
                    .gap_3()
                    .when_some(color, |row, color| row.child(color))
                    .when_some(state, |row, state| row.child(state))
                    .child(divider(cx))
                    .child(self.frame_counter()),
            )
            .into_any_element()
    }
}
