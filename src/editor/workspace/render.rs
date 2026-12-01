//! Workspace window layout: title bar, tab strip, editor and status areas.
use super::*;

impl Workspace {
    fn title_bar_left(&self, cx: &App) -> impl IntoElement {
        #[cfg(target_os = "linux")]
        {
            let _ = cx;
            div().flex_1().min_w_0().h_full().child(self.menu.clone())
        }
        #[cfg(not(target_os = "linux"))]
        div()
            .flex_1()
            .text_size(px(12.))
            .text_color(cx.theme().muted_foreground)
            .id("editor-window-title")
            .test_support()
            .child("vside")
    }
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let title_bar = TitleBar::new();
        #[cfg(target_os = "linux")]
        let title_bar = {
            let workspace = cx.weak_entity();
            title_bar.on_close_window(move |_, window, cx| {
                _ = workspace.update(cx, |workspace, cx| {
                    workspace.request_close(CloseGoal::Window, window, cx);
                });
            })
        };
        let title_bar = if cfg!(target_os = "macos") && window.is_fullscreen() {
            title_bar.pl_0()
        } else {
            title_bar
        };
        let title_bar = crate::window::inset_window_controls(title_bar, window, cx);
        let dirty = self.dirty(self.active, cx);
        let buffer = &self.buffers[self.active];
        let script_editor = buffer.script_editor.clone();
        let disk_banner = self.disk_banner(cx);
        let diagnostics = buffer.diagnostics.clone();
        let id = buffer.document.id;
        window.set_window_edited(dirty);
        window.set_document_path(buffer.document.path.as_deref());
        let tabs: Vec<_> = self
            .buffers
            .iter()
            .enumerate()
            .map(|(index, buffer)| {
                let id = buffer.document.id;
                let dirty = self.dirty(index, cx);
                let active = index == self.active;
                let tab_owner = cx.weak_entity();
                let name = buffer.document.name();
                let tab_tip = buffer
                    .document
                    .path
                    .as_ref()
                    .map_or_else(|| name.clone(), |path| path.display().to_string());
                let tab_tip = if dirty {
                    format!("{tab_tip} · Unsaved")
                } else {
                    tab_tip
                };
                div()
                    .id(("tab", id as usize))
                    .test_support()
                    .flex()
                    .items_center()
                    .flex_shrink_0()
                    .gap_2()
                    .px_3()
                    .h(px(32.))
                    .min_w(px(140.))
                    .max_w(px(240.))
                    .border_r_1()
                    .border_color(cx.theme().border)
                    .tooltip(move |window, cx| Tooltip::new(tab_tip.clone()).build(window, cx))
                    .relative()
                    .bg(if active {
                        cx.theme().background
                    } else {
                        cx.theme().title_bar
                    })
                    .text_color(if active {
                        cx.theme().foreground
                    } else {
                        cx.theme().muted_foreground
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(12.))
                            .when(active, |label| label.font_weight(FontWeight::MEDIUM))
                            .truncate()
                            .child(name.clone()),
                    )
                    .when(dirty, |tab| {
                        tab.child(
                            div()
                                .size(px(6.))
                                .flex_shrink_0()
                                .rounded_full()
                                .bg(cx.theme().foreground),
                        )
                    })
                    .child(
                        Button::new(("close-tab", id as usize))
                            .icon(Icon::new(assets::IconName::X).size(px(12.)))
                            .ghost()
                            .tooltip(if dirty {
                                "Unsaved · Close tab"
                            } else {
                                "Close tab"
                            })
                            .xsmall()
                            .size(px(20.))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.request_close(CloseGoal::Tab(id), window, cx);
                            })),
                    )
                    .when(
                        cx.has_active_drag()
                            && (self.tab_drop_gap == Some(index)
                                || (index + 1 == self.buffers.len()
                                    && self.tab_drop_gap == Some(index + 1))),
                        |tab| {
                            let marker = div()
                                .absolute()
                                .top_0()
                                .bottom_0()
                                .w(px(2.))
                                .bg(cx.theme().drag_border);
                            tab.child(if self.tab_drop_gap == Some(index) {
                                marker.left_0()
                            } else {
                                marker.right_0()
                            })
                        },
                    )
                    .on_mouse_up(
                        MouseButton::Middle,
                        cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.request_close(CloseGoal::Tab(id), window, cx);
                        }),
                    )
                    .on_drag(
                        DragTab {
                            workspace: cx.entity_id(),
                            id,
                            name,
                        },
                        |tab, _, _, cx| {
                            cx.stop_propagation();
                            cx.new(|_| tab.clone())
                        },
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if let Some(index) = this.index(id) {
                            this.activate(index, window, cx);
                        }
                    }))
                    .context_menu(move |menu, _, cx| tab_menu::build(menu, &tab_owner, id, cx))
            })
            .collect();
        let diagnostic_owner = cx.weak_entity();
        let syntax_status = Button::new("syntax-status")
            .ghost()
            .small()
            .h(px(20.))
            .icon(if diagnostics.is_empty() {
                assets::IconName::CircleCheck
            } else {
                assets::IconName::CircleAlert
            })
            .label(match diagnostics.len() {
                0 => "No syntax errors".into(),
                1 => "1 syntax error".into(),
                count => format!("{count} syntax errors"),
            })
            .accessibility_label("Python syntax diagnostics")
            .tooltip(if diagnostics.is_empty() {
                "No Python syntax errors"
            } else {
                "Show Python syntax errors"
            })
            .dropdown_menu(move |menu, _, cx| {
                let Some(owner) = diagnostic_owner.upgrade() else {
                    return menu;
                };
                let Some(index) = owner.read(cx).index(id) else {
                    return menu;
                };
                let source = std::sync::Arc::new(owner.read(cx).source(index, cx));
                let issues = PythonAnalyzer::new().diagnostics(&source);
                if issues.is_empty() {
                    return menu.item(PopupMenuItem::new("No Python syntax errors").disabled(true));
                }
                issues.into_iter().fold(menu, |menu, issue| {
                    let weak = diagnostic_owner.clone();
                    let source = source.clone();
                    menu.item(
                        PopupMenuItem::new(format!("Line {} · {}", issue.line, issue.message))
                            .on_click(move |_, window, cx| {
                                _ = weak.update(cx, |this, cx| {
                                    if this.current_id() != id
                                        || this.source(this.active, cx) != *source
                                    {
                                        return;
                                    }
                                    let offset = issue.offset;
                                    this.buffers[this.active].editor.update(cx, |editor, cx| {
                                        editor.set_selected_range(offset..offset, cx);
                                        editor.focus(window, cx);
                                    });
                                });
                            }),
                    )
                })
            });
        div()
            .key_context("Workspace")
            .track_focus(&self.focus)
            .flex()
            .flex_col()
            .size_full()
            .bg(cx.theme().background)
            .map(|view| crate::window::round_window_surface(view, window, cx))
            .text_color(cx.theme().foreground)
            .on_action(cx.listener(Self::new_document))
            .on_action(cx.listener(Self::open_document))
            .on_action(cx.listener(Self::save_document))
            .on_action(cx.listener(|this, action: &SaveAllDocuments, window, cx| {
                cx.stop_propagation();
                this.save_all_documents(action, window, cx);
            }))
            .on_action(cx.listener(Self::save_as))
            .on_action(cx.listener(Self::close_document))
            .on_action(cx.listener(|this, action: &ReopenClosedTab, window, cx| {
                cx.stop_propagation();
                this.reopen_closed_tab(action, window, cx);
            }))
            .on_action(cx.listener(Self::switch_tab))
            .on_action(cx.listener(Self::next_document))
            .on_action(cx.listener(Self::previous_document))
            .on_action(cx.listener(Self::preview))
            .on_action(cx.listener(Self::toggle_comment))
            .on_action(cx.listener(|this, _: &DuplicateLines, window, cx| {
                this.edit_lines(line_edits::LineCommand::Duplicate, window, cx)
            }))
            .on_action(cx.listener(|this, _: &MoveLinesUp, window, cx| {
                this.edit_lines(line_edits::LineCommand::Up, window, cx)
            }))
            .on_action(cx.listener(|this, _: &MoveLinesDown, window, cx| {
                this.edit_lines(line_edits::LineCommand::Down, window, cx)
            }))
            .on_action(cx.listener(|this, _: &DeleteLines, window, cx| {
                this.edit_lines(line_edits::LineCommand::Delete, window, cx)
            }))
            .on_action(cx.listener(Self::go_to_line))
            .on_action(cx.listener(Self::go_to_symbol))
            .on_action(cx.listener(Self::toggle_word_wrap))
            .on_action(
                cx.listener(|_, _: &IncreaseEditorFont, _, cx| Self::change_font_zoom(cx, 1)),
            )
            .on_action(
                cx.listener(|_, _: &DecreaseEditorFont, _, cx| Self::change_font_zoom(cx, -1)),
            )
            .on_action(cx.listener(|_, _: &ResetEditorZoom, _, cx| {
                cx.set_global(crate::settings::EditorZoom::default())
            }))
            .child(
                title_bar.child(
                    div()
                        .flex()
                        .items_center()
                        .flex_1()
                        .h_full()
                        .gap_1()
                        .pr_2()
                        .child(self.title_bar_left(cx))
                        .child(
                            crate::ui::icon_button(
                                "preview",
                                assets::IconName::Play,
                                if cfg!(target_os = "macos") {
                                    "Preview · ⌘R"
                                } else {
                                    "Preview · Ctrl+R"
                                },
                            )
                            .on_click(cx.listener(
                                |this, _, window, cx| this.preview(&PreviewDocument, window, cx),
                            )),
                        ),
                ),
            )
            .child(
                div()
                    .id("document-tabs")
                    .flex()
                    .h(px(32.))
                    .bg(cx.theme().title_bar)
                    .flex_shrink_0()
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .child(
                        div()
                            .id("document-tab-list")
                            .flex()
                            .flex_1()
                            .min_w_0()
                            .overflow_x_scroll()
                            .track_scroll(&self.tab_scroll)
                            .on_drag_move(cx.listener(
                                |this, event: &DragMoveEvent<DragTab>, _, cx| {
                                    let gap = (event.drag(cx).workspace == cx.entity_id()
                                        && event.bounds.contains(&event.event.position))
                                    .then(|| this.tab_gap_at(event.event.position.x));
                                    if this.tab_drop_gap != gap {
                                        this.tab_drop_gap = gap;
                                        cx.notify();
                                    }
                                },
                            ))
                            .on_drop(cx.listener(|this, tab: &DragTab, window, cx| {
                                if tab.workspace == cx.entity_id() {
                                    this.tab_drop_gap = None;
                                    this.move_tab(
                                        tab.id,
                                        this.tab_gap_at(window.mouse_position().x),
                                        cx,
                                    );
                                    cx.notify();
                                }
                            }))
                            .children(tabs)
                            .child(div().id("new-tab-space").flex_1().h_full().on_double_click(
                                cx.listener(|this, _, window, cx| {
                                    this.new_document(&NewDocument, window, cx);
                                }),
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_shrink_0()
                            .items_center()
                            .px_1()
                            .border_l_1()
                            .border_color(cx.theme().border)
                            .child(
                                crate::ui::icon_button(
                                    "new-tab",
                                    assets::IconName::Plus,
                                    if cfg!(target_os = "macos") {
                                        "New tab · ⌘N"
                                    } else {
                                        "New tab · Ctrl+N"
                                    },
                                )
                                .accessibility_label("New tab")
                                .on_click(cx.listener(
                                    |this, _, window, cx| {
                                        this.new_document(&NewDocument, window, cx);
                                    },
                                )),
                            ),
                    ),
            )
            .when_some(disk_banner, |view, banner| view.child(banner))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .p_2()
                    .font_family(cx.theme().mono_font_family.clone())
                    .text_size(px(14.))
                    .line_height(px(21.))
                    .child(
                        div()
                            .id("editor-drop-target")
                            .size_full()
                            .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                                match drop_paths::quoted_paths(paths.paths()) {
                                    Ok(text) if !text.is_empty() => {
                                        let editor = this.buffers[this.active].editor.clone();
                                        drop_paths::insert_at_drop(
                                            editor,
                                            text,
                                            window.mouse_position(),
                                            window,
                                            cx,
                                        );
                                    }
                                    Ok(_) => {}
                                    Err(error) => {
                                        this.error = Some(error.into());
                                        cx.notify();
                                    }
                                }
                                cx.stop_propagation();
                            }))
                            .child(script_editor),
                    ),
            )
            .when_some(self.error.clone(), |view, error| {
                view.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .p_2()
                        .text_sm()
                        .child(error)
                        .child(
                            Button::new("dismiss-error")
                                .icon(assets::IconName::X)
                                .ghost()
                                .xsmall()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.error = None;
                                    cx.notify();
                                })),
                        ),
                )
            })
            .child(
                div()
                    .id("status-bar")
                    .flex()
                    .items_center()
                    .flex_shrink_0()
                    .h(px(24.))
                    .px_3()
                    .gap_3()
                    .overflow_hidden()
                    .border_t_1()
                    .border_color(cx.theme().border)
                    .text_color(cx.theme().muted_foreground)
                    .text_size(px(11.))
                    .child(syntax_status)
                    .child(if dirty {
                        "Unsaved"
                    } else if buffer.document.path.is_some() {
                        "Saved"
                    } else {
                        "Untitled"
                    })
                    .child(div().flex_1())
                    .child(buffer.cursor_status.clone())
                    .child("Python")
                    .child(self.indentation_status(cx)),
            )
            .children(self.picker_overlay(window, cx))
    }
}
