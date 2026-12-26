//! Optional display settings and frame properties.
use super::*;
use gpui_kit::component::{
    group_box::{GroupBox, GroupBoxVariants},
    label::Label,
    resizable::{HandleEdge, resize_handle},
    scroll::ScrollableElement,
    switch::Switch,
    tag::Tag,
};

pub(super) const DEFAULT_WIDTH: Pixels = px(280.);

#[derive(Clone, Copy)]
pub(super) struct ResizeInspector;

impl Render for ResizeInspector {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

fn switch_row(title: &'static str, detail: &'static str, control: Switch, cx: &App) -> Div {
    div()
        .flex()
        .items_start()
        .gap_3()
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap_0p5()
                .child(Label::new(title).text_sm())
                .child(
                    Label::new(detail)
                        .text_xs()
                        .text_color(cx.theme().muted_foreground),
                ),
        )
        .child(control.accessibility_label(title))
}
impl Preview {
    pub(super) fn toggle_inspector(
        &mut self,
        display: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if (display && self.show_display) || (!display && self.show_properties) {
            self.close_inspector(window, cx);
            return;
        }
        self.show_display = display;
        self.show_properties = !display;
        self.inspector_focus.focus(window, cx);
        cx.notify();
    }

    pub(super) fn close_inspector(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.show_display {
            self.display_settings_focus.focus(window, cx);
        } else if self.show_properties {
            self.properties_focus.focus(window, cx);
        }
        self.show_display = false;
        self.show_properties = false;
        cx.notify();
    }

    fn clamp_inspector_width(width: Pixels, available: Pixels) -> Pixels {
        let max = (available - px(320.)).clamp(DEFAULT_WIDTH, px(560.));
        width.clamp(DEFAULT_WIDTH, max)
    }

    pub(super) fn resize_inspector(
        &mut self,
        event: &DragMoveEvent<ResizeInspector>,
        cx: &mut Context<Self>,
    ) {
        let width = Self::clamp_inspector_width(
            event.bounds.right() - event.event.position.x,
            event.bounds.size.width,
        );
        if self.inspector_width != width {
            self.inspector_width = width;
            cx.notify();
        }
    }

    pub(super) fn inspector_panel(
        &self,
        window: &Window,
        native_active: bool,
        native_notice: &str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let header = div()
            .flex()
            .items_center()
            .gap_2()
            .px_3()
            .py_2()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(
                div()
                    .flex_1()
                    .text_sm()
                    .font_semibold()
                    .child(if self.show_display {
                        "Display"
                    } else {
                        "Frame properties"
                    }),
            )
            .when(!self.show_display && self.precision.is_some(), |header| {
                header.child(self.copy_frame_report(cx))
            })
            .child(
                Button::new("close-inspector")
                    .ghost()
                    .small()
                    .size(px(26.))
                    .icon(assets::IconName::X)
                    .accessibility_label("Close inspector")
                    .tooltip("Close inspector")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.close_inspector(window, cx);
                    })),
            );
        let body = if self.show_display {
            self.display_panel(native_notice, cx)
        } else {
            self.frame_properties_panel(native_active, native_notice, cx)
        };
        div()
            .id("preview-inspector")
            .test_support()
            .track_focus(&self.inspector_focus)
            .flex()
            .flex_col()
            .relative()
            .flex_none()
            .w(Self::clamp_inspector_width(
                self.inspector_width,
                window.viewport_size().width,
            ))
            .h_full()
            .bg(cx.theme().background)
            .child(header)
            .child(
                div()
                    .id("preview-inspector-scroll")
                    .test_support()
                    .flex_1()
                    .min_h_0()
                    .relative()
                    .overflow_y_scroll()
                    .track_scroll(&self.inspector_scroll)
                    .p_3()
                    .child(body)
                    .vertical_scrollbar(&self.inspector_scroll),
            )
            .child(
                resize_handle("preview-inspector-divider", Axis::Horizontal)
                    .inside(HandleEdge::Leading)
                    .on_drag(ResizeInspector, |value, _, _, cx| cx.new(|_| *value)),
            )
            .into_any_element()
    }
    fn display_panel(&self, native_notice: &str, cx: &mut Context<Self>) -> AnyElement {
        let diagnostic = self.display_mode == DisplayMode::Diagnostic;
        let automatic_dovi = self.automatic_dovi();
        let reconstructed = self
            .precision
            .as_ref()
            .is_some_and(|p| p.dovi_reconstructed());
        let presentation = GroupBox::new()
            .id("display-presentation")
            .normal()
            .title("Presentation")
            .child(switch_row(
                "Diagnostic view",
                if automatic_dovi || reconstructed {
                    "Unavailable with Dolby Vision reconstruction."
                } else {
                    "Show source RGB without display color transforms."
                },
                Switch::new("display-mode")
                    .small()
                    .checked(diagnostic)
                    .disabled(!self.can_change_display_mode() || reconstructed)
                    .on_change(cx.listener(|this, checked: &bool, window, cx| {
                        if *checked != (this.display_mode == DisplayMode::Diagnostic) {
                            this.change_display_mode(window, cx);
                        }
                    })),
                cx,
            ))
            .when(
                cfg!(any(target_os = "macos", target_os = "linux")),
                |group| {
                    let requested = self.native.requested();
                    let active = self.native.active();
                    let hdr_source = self.presentation.is_some_and(Presentation::is_hdr_source)
                        || self
                            .precision
                            .as_ref()
                            .is_some_and(|frame| frame.dovi_reconstructed());
                    let detail = if active {
                        "Native HDR is active."
                    } else if requested && diagnostic {
                        "Not used in diagnostic view."
                    } else if requested && hdr_source {
                        "Showing this HDR frame in SDR."
                    } else {
                        "Use HDR for supported frames and displays."
                    };
                    group.child(switch_row(
                        "Native HDR",
                        detail,
                        Switch::new("native-edr")
                            .small()
                            .checked(requested)
                            .disabled(!self.can_toggle_native_edr())
                            .tooltip(native_notice.to_owned())
                            .on_change(cx.listener(|this, checked: &bool, _, cx| {
                                if *checked != this.native.requested() {
                                    this.toggle_native_edr(cx);
                                }
                            })),
                        cx,
                    ))
                },
            )
            .when(automatic_dovi, |group| {
                let approximate = self
                    .precision
                    .as_ref()
                    .and_then(|p| p.dovi_fidelity())
                    .is_some_and(|f| f.warning().is_some());
                group.footer(Tag::secondary().small().child(if approximate {
                    "Automatic Dolby Vision · approximate"
                } else {
                    "Automatic Dolby Vision"
                }))
            });
        let playback = GroupBox::new()
            .id("display-playback")
            .normal()
            .title("Playback")
            .child(switch_row(
                "Catch-up playback",
                if self.playback_catch_up {
                    "Skip late frames to stay on time."
                } else {
                    "Show every frame, even if playback slows."
                },
                Switch::new("cadence-catch-up")
                    .small()
                    .checked(self.playback_catch_up)
                    .disabled(!self.can_toggle_catch_up())
                    .tooltip("Changing this pauses playback")
                    .on_change(cx.listener(|this, checked: &bool, _, cx| {
                        if *checked != this.playback_catch_up {
                            this.toggle_catch_up(cx);
                        }
                    })),
                cx,
            ));
        div()
            .flex()
            .flex_col()
            .gap_5()
            .child(presentation)
            .child(playback)
            .child(self.color_override_controls(cx))
            .into_any_element()
    }
}
