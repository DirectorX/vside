//! Inline Preview failure feedback, separate from the displayed frame.
use super::*;
use gpui_kit::component::{accordion::Accordion, alert::Alert, clipboard::Clipboard};

impl Preview {
    pub(super) fn error_panel(
        &self,
        error: &str,
        window: &Window,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let frame_failed = self.refresh_failed || self.script_error_line.is_some();
        let summary = match (frame_failed, self.pixels.is_some()) {
            (true, true) => "Preview failed · showing last good frame",
            (true, false) => "Preview failed · no frame to show",
            (false, _) => "Preview error",
        };
        let open = self.error_details_open;
        let owner = cx.weak_entity();
        let details = Accordion::new("preview-error-details")
            .small()
            .flex_1()
            .min_w_0()
            .item(|item| {
                item.title("Details").open(open).child(
                    div()
                        .id("preview-error-traceback")
                        .test_support()
                        .max_h((window.viewport_size().height / 4.).min(px(128.)))
                        .overflow_y_scroll()
                        .font_family(cx.theme().mono_font_family.clone())
                        .text_xs()
                        .child(error.to_owned()),
                )
            })
            .on_toggle_click(move |sections, _, cx| {
                _ = owner.update(cx, |this, cx| {
                    this.error_details_open = !sections.is_empty();
                    cx.notify();
                });
            });
        div()
            .id("preview-error")
            .test_support()
            .flex_none()
            .bg(cx.theme().background)
            .child(
                Alert::error("preview-error-summary", summary)
                    .xsmall()
                    .banner(),
            )
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap_1()
                    .px_2()
                    .py_1()
                    .child(details)
                    .when_some(
                        self.script_error_line.zip(self.owner_source.clone()),
                        |row, (line, snapshot)| {
                            row.child(
                                Button::new("preview-script-error")
                                    .ghost()
                                    .small()
                                    .label(format!("Go to line {line}"))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if this.script_error_line == Some(line)
                                            && this.owner_source.as_ref() == Some(&snapshot)
                                        {
                                            cx.emit(GoToScriptError {
                                                snapshot: snapshot.clone(),
                                                line,
                                            });
                                        }
                                    })),
                            )
                        },
                    )
                    .child(
                        Clipboard::new("preview-copy-error")
                            .small()
                            .label("Copy error")
                            .value(error.to_owned()),
                    ),
            )
    }
}
