//! Preview title-bar controls. Advanced settings stay in the inspector.
use super::*;
use gpui_kit::component::menu::{DropdownMenu, PopupMenuItem};

impl Preview {
    pub(super) fn center_preview_transport(&self, window: &Window) -> bool {
        cfg!(any(target_os = "macos", target_os = "linux"))
            && window.viewport_size().width >= px(1000.)
    }

    #[cfg(target_os = "linux")]
    fn linux_caption_width(window: &Window) -> Pixels {
        if !matches!(
            window.window_decorations(),
            gpui_kit::Decorations::Client { .. }
        ) {
            return px(0.);
        }
        let supported = window.window_controls();
        // GPUI Kit TitleBar uses one square cell per supported caption button.
        gpui_kit::component::TITLE_BAR_HEIGHT
            * (1 + u8::from(supported.minimize) + u8::from(supported.maximize)) as f32
    }

    pub(super) fn view_titlebar_controls(
        &self,
        title: String,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let width = window.viewport_size().width;
        let compact = width < px(720.);
        let center_transport = self.center_preview_transport(window);
        let centered = !center_transport && cfg!(target_os = "macos") && window.is_fullscreen();
        // Give the title extra room from the spacer, not from the controls.
        let title_width = if center_transport {
            ((width - px(360.)) / 2. - px(90.)).min(px(300.))
        } else {
            (width - px(if centered { 560. } else { 584. })).clamp(px(44.), px(300.))
        };
        let full_title = title.clone();
        let label = title
            .strip_prefix("Preview · ")
            .filter(|name| !name.is_empty())
            .unwrap_or(&title)
            .to_owned();
        let zoom = self.zoom_control(cx);
        let frame_controls = self.frame_controls(compact, cx);
        let outputs = self.output_controls(cx);
        let right_controls = div()
            .id("preview-right-controls")
            .test_support()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap_1()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(|_, _, cx| cx.stop_propagation())
            .child(zoom)
            .child(
                Button::new("crop")
                    .ghost()
                    .small()
                    .size(px(26.))
                    .icon(assets::IconName::Crop)
                    .accessibility_label("Crop assistant")
                    .selected(self.crop_enabled)
                    .disabled(self.pixels.is_none() || self.loading)
                    .tooltip("Crop assistant · C")
                    .on_click(cx.listener(|this, _, window, cx| this.toggle_crop(window, cx))),
            )
            .child(
                Button::new("properties")
                    .ghost()
                    .small()
                    .size(px(26.))
                    .icon(assets::IconName::List)
                    .accessibility_label("Frame properties")
                    .selected(self.show_properties)
                    .track_focus(&self.properties_focus)
                    .tooltip("Frame properties")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.toggle_inspector(false, window, cx);
                    })),
            )
            .child(
                Button::new("display-settings")
                    .ghost()
                    .small()
                    .size(px(26.))
                    .icon(assets::IconName::SlidersHorizontal)
                    .accessibility_label("Display settings")
                    .selected(self.show_display)
                    .track_focus(&self.display_settings_focus)
                    .tooltip("Display settings")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.toggle_inspector(true, window, cx);
                    })),
            )
            .child(
                Button::new("snapshot")
                    .ghost()
                    .small()
                    .size(px(26.))
                    .icon(assets::IconName::Camera)
                    .accessibility_label("Save image")
                    .tooltip("Save image")
                    .disabled(self.pixels.is_none())
                    .on_click(cx.listener(Self::export)),
            );
        let left_controls = div()
            .id("preview-left-controls")
            .test_support()
            .flex()
            .min_w_0()
            .items_center()
            .gap_1()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(|_, _, cx| cx.stop_propagation())
            .child(frame_controls)
            .child(outputs);
        let title = div()
            .id("preview-window-title")
            .test_support()
            .w(title_width)
            .flex_shrink_0()
            .h_full()
            .flex()
            .items_center()
            .when(centered, |this| this.justify_center())
            .text_sm()
            .tooltip(move |window, cx| Tooltip::new(full_title.clone()).build(window, cx))
            .child(div().min_w_0().truncate().child(label));
        let controls = div()
            .id("preview-view-tools")
            .test_support()
            .flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .items_center()
            .gap_1();
        if center_transport {
            let left_wing = div().flex().flex_1().min_w_0().h_full().relative();
            let right_wing = div().flex().flex_1().min_w_0().h_full().items_center();
            #[cfg(target_os = "linux")]
            let (left_wing, right_wing) = {
                // Balance the caption buttons outside this row on the right.
                // TitleBar also adds start padding internally in fullscreen.
                let fullscreen_inset = if window.is_fullscreen() {
                    window.rem_size() * 0.75
                } else {
                    px(0.)
                };
                let trailing =
                    Self::linux_caption_width(window) + crate::window::caption_inset(window, cx);
                let balance = if gpui_kit::base::LayoutDirection::global(cx).is_rtl() {
                    fullscreen_inset - trailing
                } else {
                    trailing - fullscreen_inset
                };
                (
                    left_wing.pl(balance.max(px(0.))),
                    right_wing.pr((-balance).max(px(0.))),
                )
            };
            let title_inset = if cfg!(target_os = "macos") && !window.is_fullscreen() {
                px(80.)
            } else {
                px(0.)
            };
            return controls
                .px_2()
                .child(
                    left_wing.child(
                        div()
                            .absolute()
                            .top_0()
                            .h_full()
                            .left(title_inset)
                            .child(title),
                    ),
                )
                .child(left_controls.flex_shrink_0())
                .child(
                    right_wing
                        .child(
                            div()
                                .id("preview-titlebar-gap")
                                .test_support()
                                .flex_1()
                                .h_full(),
                        )
                        .child(right_controls),
                )
                .into_any_element();
        }
        if centered {
            return controls
                .px_2()
                .child(div().flex().flex_1().min_w_0().child(left_controls))
                .child(title)
                .child(
                    div()
                        .flex()
                        .flex_1()
                        .min_w_0()
                        .justify_end()
                        .child(right_controls),
                )
                .into_any_element();
        }
        let controls = controls
            .child(left_controls)
            // Leave the spacer unhandled so TitleBar owns dragging and double-clicks.
            .child(
                div()
                    .id("preview-titlebar-gap")
                    .test_support()
                    .flex_1()
                    .min_w(px(8.))
                    .h_full(),
            )
            .child(right_controls);
        div()
            .flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .items_center()
            .gap_2()
            .px_2()
            .child(title)
            .child(controls)
            .into_any_element()
    }

    fn output_controls(&self, cx: &mut Context<Self>) -> AnyElement {
        let group = div()
            .id("preview-outputs")
            .test_support()
            .flex()
            .flex_shrink_0();
        // Longer indices and larger output sets need one predictable-width target.
        if self.outputs.len() > 2
            || self
                .outputs
                .iter()
                .any(|info| !(0..10).contains(&info.index))
        {
            let outputs: Vec<_> = self.outputs.iter().map(|info| info.index).collect();
            let selected = self.output;
            let current = outputs.get(selected).map_or_else(
                || "Choose video output".into(),
                |index| format!("Video output {index} · choose output"),
            );
            let weak = cx.weak_entity();
            return group
                .child(
                    Button::new("output-menu")
                        .ghost()
                        .small()
                        .size(px(26.))
                        .icon(assets::IconName::Layers)
                        .accessibility_label(current.clone())
                        .tooltip(current)
                        .disabled(self.loading)
                        .dropdown_menu(move |menu, _, _| {
                            outputs
                                .iter()
                                .enumerate()
                                .fold(menu, |menu, (position, index)| {
                                    let weak = weak.clone();
                                    menu.item(
                                        PopupMenuItem::new(format!("Output {index}"))
                                            .checked(position == selected)
                                            .on_click(move |_, window, cx| {
                                                _ = weak.update(cx, |this, cx| {
                                                    this.change_output(position, window, cx);
                                                });
                                            }),
                                    )
                                })
                        }),
                )
                .into_any_element();
        }
        group
            .children(self.outputs.iter().enumerate().map(|(position, info)| {
                Button::new(("output", position))
                    .ghost()
                    .small()
                    .label(info.index.to_string())
                    .selected(position == self.output)
                    .disabled(self.loading)
                    .tooltip(format!("Video output {}", info.index))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.change_output(position, window, cx);
                    }))
            }))
            .into_any_element()
    }

    fn frame_controls(&self, compact: bool, cx: &mut Context<Self>) -> AnyElement {
        let ready = self.info().is_some() && !self.loading;
        div()
            .id("preview-transport")
            .test_support()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(if compact { 1. } else { 4. }))
            .child(
                Button::new("first")
                    .ghost()
                    .small()
                    .icon(assets::IconName::SkipBack)
                    .accessibility_label("First frame")
                    .tooltip("First frame")
                    .disabled(!ready)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.stop();
                        this.seek(0, window, cx);
                    })),
            )
            .child(
                Button::new("previous")
                    .ghost()
                    .small()
                    .icon(assets::IconName::ChevronLeft)
                    .accessibility_label("Previous frame")
                    .tooltip("Previous frame · ←")
                    .disabled(!ready)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.stop();
                        this.seek(this.desired.saturating_sub(1), window, cx);
                    })),
            )
            .child(
                Button::new("play")
                    .ghost()
                    .small()
                    .icon(if self.playing {
                        assets::IconName::Pause
                    } else {
                        assets::IconName::Play
                    })
                    .accessibility_label(if self.playing { "Pause" } else { "Play" })
                    .tooltip(
                        if self.display_mode == DisplayMode::DoviCore && !self.dovi_playback {
                            "Playback unavailable · refresh preview"
                        } else {
                            "Play / pause · Space"
                        },
                    )
                    .disabled(!self.can_play())
                    .on_click(cx.listener(|this, _, window, cx| this.play(window, cx))),
            )
            .child(
                Button::new("next")
                    .ghost()
                    .small()
                    .icon(assets::IconName::ChevronRight)
                    .accessibility_label("Next frame")
                    .tooltip("Next frame · →")
                    .disabled(!ready)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.stop();
                        this.seek(this.desired.saturating_add(1), window, cx);
                    })),
            )
            .child(
                Button::new("last")
                    .ghost()
                    .small()
                    .icon(assets::IconName::SkipForward)
                    .accessibility_label("Last frame")
                    .tooltip("Last frame")
                    .disabled(!ready)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.stop();
                        if let Some(info) = this.info() {
                            this.seek(info.frames.saturating_sub(1), window, cx);
                        }
                    })),
            )
            .child(
                div()
                    .id("preview-frame-jump")
                    .relative()
                    .flex_none()
                    .tooltip({
                        let hint = self.jump_last_frame().map_or_else(
                            || "Frame jump unavailable".into(),
                            |last| format!("Jump to frame (0–{last}) · Enter"),
                        );
                        move |window, cx| Tooltip::new(hint.clone()).build(window, cx)
                    })
                    .child(
                        Input::new(&self.jump)
                            .w(px(if compact { 72. } else { 80. }))
                            .disabled(self.jump_last_frame().is_none())
                            .small(),
                    )
                    .when_some(
                        self.jump_last_frame().filter(|_| self.jump_invalid),
                        |field, last| {
                            field.child(gpui_kit::deferred(
                                div()
                                    .id("preview-frame-jump-error")
                                    .test_support()
                                    .absolute()
                                    .top_full()
                                    .left_0()
                                    .mt_2()
                                    .px_2()
                                    .py_1()
                                    .rounded_sm()
                                    .border_1()
                                    .border_color(cx.theme().danger)
                                    .bg(cx.theme().background)
                                    .text_color(cx.theme().foreground)
                                    .text_xs()
                                    .whitespace_nowrap()
                                    .child(format!("Enter a frame from 0 to {last}")),
                            ))
                        },
                    ),
            )
            .into_any_element()
    }

    pub(super) fn frame_counter(&self) -> AnyElement {
        div()
            .id("preview-frame-counter")
            .test_support()
            .w(px(128.))
            .flex_shrink_0()
            .font_family("monospace")
            .text_right()
            .tooltip(|window, cx| {
                Tooltip::new("Displayed / last frame index (zero-based)").build(window, cx)
            })
            .child(format!(
                "{} / {}",
                self.shown
                    .map(|n| n.to_string())
                    .unwrap_or_else(|| "—".into()),
                self.display_info()
                    .map(|info| info.frames.saturating_sub(1))
                    .unwrap_or(0)
            ))
            .into_any_element()
    }
}
