//! Preview layout and canvas; controls live in toolbar and inspector modules.
use super::*;
use gpui_kit::component::empty::{Empty, EmptyDescription, EmptyHeader, EmptyTitle};

impl Preview {
    fn empty_canvas(&self, cx: &Context<Self>) -> impl IntoElement {
        let failed = self.error.is_some();
        div()
            .id("preview-empty")
            .test_support()
            .flex()
            .size_full()
            .child(
                Empty::new()
                    .header(
                        EmptyHeader::new()
                            .title(EmptyTitle::new().child(if failed {
                                "No frame to display"
                            } else {
                                "No frame yet"
                            }))
                            .description(EmptyDescription::new().child(if failed {
                                "Check the error below, fix the script, then refresh Preview."
                            } else {
                                "Refresh Preview to evaluate the script and render a frame."
                            })),
                    )
                    .child(
                        Button::new("refresh-empty-preview")
                            .small()
                            .label("Refresh Preview")
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(RefreshPreview))),
                    ),
            )
    }
}

impl Render for Preview {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let playback = self.playback_policy();
        self.native.sync(
            self.precision.as_ref(),
            self.display_mode,
            !self.loading
                && self
                    .presentation
                    .is_some_and(|p| p.mode == self.display_mode),
            playback,
            window,
            cx,
        );
        self.restore_native_fallback(window, cx);
        let native_active = self.native.active();
        let native_notice = self.native.notice(window);
        if self.error.is_none() {
            self.error_details_open = false;
        }
        let ready = self.info().is_some() && !self.loading;
        let title = format!("Preview · {}", self.name);
        window.set_window_title(&title);
        let title_bar = gpui_kit::component::TitleBar::new().bg(cx.theme().background);
        #[cfg(target_os = "linux")]
        let title_bar = {
            let preview = cx.weak_entity();
            title_bar.on_close_window(move |_, window, cx| {
                _ = preview.update(cx, |preview, _| preview.shutdown());
                window.remove_window();
            })
        };
        let title_bar = if cfg!(target_os = "macos") && window.is_fullscreen() {
            // The component adds 12 px inside its fullscreen content on the left.
            title_bar.pl_0().pr_3()
        } else if self.center_preview_transport(window) {
            // Wide layout reserves traffic-light space inside the left wing.
            title_bar.pl_0()
        } else {
            title_bar
        };
        let title_bar = crate::window::inset_window_controls(title_bar, window, cx);
        div()
            .key_context("Preview")
            .track_focus(&self.focus)
            .on_action(
                cx.listener(|_, _: &crate::app_menus::PreviewDocument, _, cx| {
                    cx.emit(RefreshPreview);
                }),
            )
            .on_action(
                cx.listener(|this, _: &crate::app_menus::CloseDocument, window, _| {
                    if !crate::about::close_if_active() {
                        this.shutdown();
                        window.remove_window();
                    }
                }),
            )
            .when(self.can_toggle_catch_up(), |view| {
                view.on_action(cx.listener(
                    |this, _: &crate::app_menus::TogglePlaybackCatchUp, _, cx| {
                        this.toggle_catch_up(cx)
                    },
                ))
            })
            .when(self.can_play(), |view| {
                view.on_action(cx.listener(
                    |this, _: &crate::app_menus::TogglePreviewPlayback, window, cx| {
                        this.play(window, cx)
                    },
                ))
            })
            .when(self.can_toggle_dovi_playback(), |view| {
                view.on_action(cx.listener(
                    |this, _: &crate::app_menus::ToggleDoviPlayback, _, cx| {
                        this.toggle_dovi_playback(cx)
                    },
                ))
            })
            .when(self.can_change_dovi_mode(), |view| {
                view.on_action(cx.listener(
                    |this, _: &crate::app_menus::ToggleDoviCore, window, cx| {
                        this.change_dovi_mode(window, cx)
                    },
                ))
            })
            .when(self.can_change_display_mode(), |view| {
                view.on_action(cx.listener(
                    |this, _: &crate::app_menus::TogglePreviewDisplayMode, window, cx| {
                        this.change_display_mode(window, cx)
                    },
                ))
            })
            .when(self.can_toggle_native_edr(), |view| {
                view.on_action(
                    cx.listener(|this, _: &crate::app_menus::ToggleNativeEdr, _, cx| {
                        this.toggle_native_edr(cx)
                    }),
                )
            })
            .flex()
            .flex_col()
            .size_full()
            .when(!native_active, |view| view.bg(cx.theme().background))
            .map(|view| crate::window::round_window_surface(view, window, cx))
            .text_color(cx.theme().foreground)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape"
                    && event.keystroke.modifiers == Modifiers::default()
                {
                    cx.stop_propagation();
                    if !event.is_held {
                        if this.show_display || this.show_properties {
                            this.close_inspector(window, cx);
                        } else {
                            this.shutdown();
                            window.remove_window();
                        }
                    }
                    return;
                }
                // Focused inputs/switches own their keys; player shortcuts
                // apply only while the preview itself has focus.
                if !this.focus.is_focused(window)
                    || this.preview_input_focused(window, cx)
                    || event.keystroke.modifiers != Modifiers::default()
                {
                    return;
                }
                match event.keystroke.key.as_str() {
                    "left" => {
                        this.stop();
                        this.seek(this.desired.saturating_sub(1), window, cx);
                    }
                    "right" => {
                        this.stop();
                        this.seek(this.desired.saturating_add(1), window, cx);
                    }
                    "space" => this.play(window, cx),
                    "c" => {
                        this.toggle_crop(window, cx);
                        cx.stop_propagation();
                    }
                    _ => {}
                }
            }))
            .child(title_bar.child(self.view_titlebar_controls(title, window, cx)))
            .when(self.crop_enabled, |view| {
                view.child(div().bg(cx.theme().background).child(self.crop_panel(cx)))
            })
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .on_drag_move(
                        cx.listener(|this, event, _, cx| this.resize_inspector(event, cx)),
                    )
                    .child(
                        div()
                            .id("preview-canvas")
                            .test_support()
                            .flex()
                            .flex_1()
                            .min_w_0()
                            .min_h_0()
                            .overflow_scroll()
                            .when(!native_active && self.image.is_some(), |canvas| {
                                canvas.bg(rgb(0x101010))
                            })
                            .when_some(self.image.clone(), |canvas, image| {
                                let (natural, uv) = if self.crop_enabled {
                                    self.crop
                                        .map(|r| {
                                            (
                                                size(px(r.width as f32), px(r.height as f32)),
                                                [
                                                    r.left as f64 / r.frame_width as f64,
                                                    r.top as f64 / r.frame_height as f64,
                                                    r.width as f64 / r.frame_width as f64,
                                                    r.height as f64 / r.frame_height as f64,
                                                ],
                                            )
                                        })
                                        .unwrap_or((size(px(1.), px(1.)), [0., 0., 1., 1.]))
                                } else {
                                    self.pixels
                                        .as_ref()
                                        .map(|p| {
                                            (
                                                size(px(p.width() as f32), px(p.height() as f32)),
                                                [0., 0., 1., 1.],
                                            )
                                        })
                                        .unwrap_or((size(px(1.), px(1.)), [0., 0., 1., 1.]))
                                };
                                let image = native_hdr::image(&self.native, image, natural, uv, cx);
                                let dimensions = if self.crop_enabled {
                                    self.crop.map(|rect| {
                                        size(
                                            px(rect.width as f32 * self.crop_zoom as f32),
                                            px(rect.height as f32 * self.crop_zoom as f32),
                                        )
                                    })
                                } else if self.zoom != 0 {
                                    let scale = [0., 0.5, 1., 2.][self.zoom];
                                    self.pixels.as_ref().map(|pixels| {
                                        size(
                                            px(pixels.width() as f32 * scale),
                                            px(pixels.height() as f32 * scale),
                                        )
                                    })
                                } else {
                                    None
                                };
                                if let Some(dimensions) = dimensions {
                                    // Center within content at least as large as both
                                    // viewport and image, never across negative overflow.
                                    canvas.child(
                                        div()
                                            .flex()
                                            .flex_none()
                                            .w(dimensions.width)
                                            .h(dimensions.height)
                                            .min_w_full()
                                            .min_h_full()
                                            .items_center()
                                            .justify_center()
                                            .child(
                                                image
                                                    .w(dimensions.width)
                                                    .h(dimensions.height)
                                                    .id("preview-frame")
                                                    .test_support(),
                                            ),
                                    )
                                } else {
                                    canvas
                                        .child(image.size_full().id("preview-frame").test_support())
                                }
                            })
                            .when(self.loading && self.image.is_none(), |canvas| {
                                canvas.child(
                                    div()
                                        .size_full()
                                        .flex_shrink_0()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .gap_2()
                                        .child(Spinner::new().icon(IconName::LoaderCircle).large())
                                        .child("Evaluating script…"),
                                )
                            })
                            .when(!self.loading && self.image.is_none(), |canvas| {
                                canvas.child(self.empty_canvas(cx))
                            }),
                    )
                    .when(self.show_properties || self.show_display, |row| {
                        row.child(self.inspector_panel(window, native_active, &native_notice, cx))
                    }),
            )
            .when_some(self.error.as_deref(), |view, error| {
                view.child(self.error_panel(error, window, cx))
            })
            .child(
                div()
                    .id("preview-timeline")
                    .test_support()
                    .px_3()
                    .h(px(28.))
                    .bg(cx.theme().background)
                    .flex()
                    .items_center()
                    .flex_shrink_0()
                    .gap_3()
                    .child(
                        div().flex_1().child(
                            Slider::new(&self.slider)
                                .disabled(!ready)
                                .accessibility_label("Frame timeline"),
                        ),
                    ),
            )
            .child(self.status_bar(native_active, &native_notice, window, cx))
    }
}
