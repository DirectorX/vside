use super::*;
use gpui_kit::component::{
    Disableable, Icon, StyledExt, WindowExt,
    accordion::Accordion,
    alert::Alert,
    clipboard::Clipboard,
    dialog::DialogButtonProps,
    input::{Input, InputState, Textarea, TextareaState},
};

struct SetupReport {
    summary: String,
    full_report: SharedString,
    details: Entity<TextareaState>,
    expanded: bool,
}

impl Render for SetupReport {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .gap_3()
            .text_sm()
            .child(self.summary.clone())
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(
                        Button::new("setup-details-toggle")
                            .small()
                            .ghost()
                            .label(if self.expanded {
                                "Hide Details"
                            } else {
                                "Show Details"
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.expanded = !this.expanded;
                                cx.notify();
                            })),
                    )
                    .child(
                        Clipboard::new("copy-setup-report")
                            .label("Copy Report")
                            .accessibility_label("Copy VapourSynth setup report")
                            .value(self.full_report.clone()),
                    ),
            )
            .when(self.expanded, |body| {
                body.child(
                    Textarea::new(&self.details)
                        .readonly(true)
                        .aria_label("VapourSynth setup details")
                        .h(px(154.))
                        .w_full(),
                )
            })
    }
}

pub(super) fn show_setup_report(result: Result<String>, window: &mut Window, cx: &mut App) {
    let passed = result.is_ok();
    let full_report = result.unwrap_or_else(|error| format!("{error:#}"));
    let full_report = format!("{full_report}\nArchitecture: {}", std::env::consts::ARCH);
    let (summary, details) = if passed {
        let python = full_report
            .lines()
            .find(|line| line.starts_with("Python ") && !line.starts_with("Python module:"));
        let plugins = full_report
            .lines()
            .find_map(|line| line.strip_prefix("Plugins: "));
        let summary = match (python, plugins) {
            (Some(python), Some(plugins)) => {
                let count = plugins
                    .split(',')
                    .filter(|plugin| !plugin.trim().is_empty())
                    .count();
                format!(
                    "{python} · {count} plugin{} detected",
                    if count == 1 { "" } else { "s" }
                )
            }
            _ => "Test frame rendered successfully.".into(),
        };
        let details = full_report
            .lines()
            .filter(|line| *line != "Test frame rendered." && Some(*line) != python)
            .collect::<Vec<_>>()
            .join("\n\n");
        (summary, details)
    } else {
        (
            "Check the selected runtime and paths, then test again.".into(),
            full_report.clone(),
        )
    };
    let details = cx.new(|cx| {
        TextareaState::new(window, cx)
            .soft_wrap(true)
            .default_value(details)
    });
    let report = cx.new(|_| SetupReport {
        summary,
        full_report: full_report.into(),
        details,
        expanded: !passed,
    });
    window.open_alert_dialog(cx, move |dialog, _, _| {
        dialog
            .width(px(560.))
            .close_button(false)
            .title(if passed {
                "VapourSynth is ready"
            } else {
                "VapourSynth Setup Failed"
            })
            .description(report.clone())
    });
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum PathKind {
    Environment,
    Library,
    Modules,
    Plugins,
}

impl PathKind {
    fn title(self) -> &'static str {
        match self {
            Self::Environment => "Python environment",
            Self::Library => "VSScript library",
            Self::Modules => "Python module folders",
            Self::Plugins => "Native plugin folders",
        }
    }

    fn multiple(self) -> bool {
        matches!(self, Self::Modules | Self::Plugins)
    }

    fn description(self) -> &'static str {
        match self {
            Self::Environment => "Use packages from a virtual environment, such as .venv.",
            Self::Plugins => "Load extra compiled VapourSynth filters.",
            Self::Library => "Override automatic library discovery.",
            Self::Modules => "Import Python helpers installed outside your environment.",
        }
    }

    fn paths(self, profile: &Profile) -> &[PathBuf] {
        match self {
            Self::Environment => profile.environment.as_slice(),
            Self::Library => profile.library.as_slice(),
            Self::Modules => &profile.modules,
            Self::Plugins => &profile.plugins,
        }
    }

    fn apply(self, profile: &mut Profile, selected: Vec<PathBuf>) {
        match self {
            Self::Environment => profile.environment = selected.into_iter().next(),
            Self::Library => profile.library = selected.into_iter().next(),
            Self::Modules | Self::Plugins => {
                let folders = if matches!(self, Self::Modules) {
                    &mut profile.modules
                } else {
                    &mut profile.plugins
                };
                for path in selected {
                    if !folders.contains(&path) {
                        folders.push(path);
                    }
                }
            }
        }
    }

    fn remove(self, profile: &mut Profile, index: usize) {
        let folders = match self {
            Self::Environment => {
                profile.environment = None;
                return;
            }
            Self::Library => {
                profile.library = None;
                return;
            }
            Self::Modules => &mut profile.modules,
            Self::Plugins => &mut profile.plugins,
        };
        if index < folders.len() {
            folders.remove(index);
        }
    }
}

fn entered_path(text: &str) -> Result<PathBuf> {
    let text = text.trim();
    if let Some(tail) = text.strip_prefix("~/") {
        return Ok(std::env::home_dir()
            .context("Home folder unavailable")?
            .join(tail));
    }
    let path = PathBuf::from(text);
    anyhow::ensure!(
        path.is_absolute(),
        "Enter an absolute path or a path starting with ~/."
    );
    Ok(path)
}

struct RuntimePathInput {
    input: Entity<InputState>,
    error: Option<String>,
}

impl Render for RuntimePathInput {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child("Paste an absolute path or a path starting with ~/.")
            .child(Input::new(&self.input).aria_label("Runtime path"))
            .when_some(self.error.clone(), |body, error| {
                body.child(Alert::error("invalid-path", error))
            })
    }
}

impl Settings {
    pub(super) fn apply_runtime_paths(
        &mut self,
        kind: PathKind,
        paths: Vec<PathBuf>,
    ) -> Result<()> {
        let mut selection = Profile::default();
        kind.apply(&mut selection, paths.clone());
        selection.validate()?;
        let previous = self.runtime.clone();
        kind.apply(&mut self.runtime, paths);
        if self.runtime != previous {
            self.runtime_test_passed = None;
            self.runtime_report = None;
        }
        self.runtime_path_error = None;
        Ok(())
    }

    fn enter_runtime_path(&mut self, kind: PathKind, window: &mut Window, cx: &mut Context<Self>) {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("/path/to/runtime"));
        let form = cx.new(|_| RuntimePathInput {
            input: input.clone(),
            error: None,
        });
        let settings = cx.weak_entity();
        window.open_alert_dialog(cx, move |dialog, _, _| {
            let form_for_submit = form.clone();
            let input = input.clone();
            let settings = settings.clone();
            dialog
                .width(px(500.))
                .title(kind.title())
                .description(form.clone())
                .confirm()
                .button_props(DialogButtonProps::default().ok_text("Use Path"))
                .on_ok(move |_, _, cx| {
                    let path = entered_path(input.read(cx).value().as_ref());
                    let result = path.and_then(|path| {
                        settings.update(cx, |this, cx| {
                            let result = this.apply_runtime_paths(kind, vec![path]);
                            cx.notify();
                            result
                        })?
                    });
                    match result {
                        Ok(()) => true,
                        Err(error) => {
                            form_for_submit.update(cx, |form, cx| {
                                form.error = Some(format!("{error:#}"));
                                cx.notify();
                            });
                            false
                        }
                    }
                })
        });
    }

    fn save_runtime(&mut self, cx: &mut Context<Self>) -> bool {
        match self.runtime.save() {
            Ok(()) => {
                self.saved_runtime = self.runtime.clone();
                self.runtime_restart_needed = true;
                self.runtime_report = None;
            }
            Err(error) => self.runtime_report = Some(format!("Could not save setup: {error:#}")),
        }
        cx.notify();
        self.runtime_report.is_none()
    }

    pub(super) fn confirm_runtime_close(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if window.has_active_dialog(cx) {
            return true;
        }
        if self.runtime == self.saved_runtime {
            return false;
        }
        let settings = cx.weak_entity();
        window.open_dialog(cx, move |dialog, _, _| {
            let settings = settings.clone();
            dialog
                .width(px(470.))
                .title("Save VapourSynth setup?")
                .overlay_closable(false)
                .child(
                    "Your changes haven’t been saved. Saved changes apply after reopening vside.",
                )
                .footer(
                    div()
                        .flex()
                        .justify_end()
                        .gap_2()
                        .child(
                            Button::new("cancel-runtime-close")
                                .label("Cancel")
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(
                            Button::new("discard-runtime-close")
                                .label("Discard")
                                .on_click(|_, window, _| window.remove_window()),
                        )
                        .child(
                            Button::new("save-runtime-close")
                                .primary()
                                .label("Save")
                                .on_click(move |_, window, cx| {
                                    if let Ok(saved) =
                                        settings.update(cx, |this, cx| this.save_runtime(cx))
                                    {
                                        if saved {
                                            window.remove_window();
                                        } else {
                                            window.close_dialog(cx);
                                        }
                                    }
                                }),
                        ),
                )
        });
        true
    }

    fn pick_runtime_path(&mut self, kind: PathKind, cx: &mut Context<Self>) {
        let files = matches!(kind, PathKind::Library);
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files,
            directories: !files,
            multiple: kind.multiple(),
            prompt: Some(kind.title().into()),
        });
        cx.spawn(async move |this, cx| {
            let result = picker.await;
            _ = this.update(cx, |this, cx| {
                match result {
                    Ok(Ok(Some(paths))) if !paths.is_empty() => {
                        if let Err(error) = this.apply_runtime_paths(kind, paths) {
                            this.runtime_path_error = Some((kind, format!("{error:#}")));
                        }
                    }
                    Ok(Err(error)) => {
                        this.runtime_report = Some(format!("Could not choose a path: {error:#}"))
                    }
                    _ => {}
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn test_runtime(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.testing_runtime {
            return;
        }
        self.testing_runtime = true;
        self.runtime_test_passed = None;
        self.runtime_report = None;
        let profile = self.runtime.clone();
        let tested = profile.clone();
        let task = cx.background_executor().spawn(async move { tested.test() });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            _ = this.update_in(cx, |this, window, cx| {
                this.testing_runtime = false;
                if this.runtime == profile {
                    this.runtime_test_passed = Some(result.is_ok());
                    show_setup_report(result, window, cx);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn runtime_page(&self, cx: &mut Context<Self>) -> SettingPage {
        let view = cx.entity();
        let advanced_view = view.clone();
        let footer_view = view.clone();
        SettingPage::new("VapourSynth")
            .icon(assets::IconName::Terminal)
            .resettable(false)
            .description("Set up the runtime used by Preview and editor completions.")
            .group(
                SettingGroup::new()
                    .variant(GroupBoxVariant::Outline)
                    .items([PathKind::Environment, PathKind::Plugins].map(|kind| {
                        let view = view.clone();
                        SettingItem::render(move |_, _, cx| path_row(kind, &view, cx))
                            .keywords([kind.title(), kind.description()])
                    }))
                    .item(
                        SettingItem::render(move |_, _, cx| {
                            let open = advanced_view.read(cx).runtime_advanced;
                            let view = advanced_view.clone();
                            Accordion::new("runtime-advanced")
                                .bordered(true)
                                .item(|item| {
                                    item.title("Advanced runtime options").open(open).child(
                                        div()
                                            .flex()
                                            .flex_col()
                                            .gap_4()
                                            .child(path_row(PathKind::Library, &view, cx))
                                            .child(path_row(PathKind::Modules, &view, cx))
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .text_color(cx.theme().muted_foreground),
                                            ),
                                    )
                                })
                                .on_toggle_click(move |open, _, cx| {
                                    view.update(cx, |this, cx| {
                                        this.runtime_advanced = !open.is_empty();
                                        cx.notify();
                                    });
                                })
                        })
                        .keywords([
                            "advanced",
                            "VSScript library",
                            "Python module folders",
                            "shell",
                        ]),
                    )
                    .footer(move |_, cx| setup_footer(&footer_view, cx)),
            )
    }
}

fn path_row(kind: PathKind, view: &Entity<Settings>, cx: &App) -> Div {
    let settings = view.read(cx);
    let paths = kind.paths(&settings.runtime);
    let busy = settings.testing_runtime;
    let picker = view.clone();
    let paste = view.clone();
    let title = kind.title();
    let action = match (kind.multiple(), paths.is_empty()) {
        (true, _) => "Add Folder…",
        (false, true) => "Choose…",
        (false, false) => "Change…",
    };
    div()
        .w_full()
        .min_w_0()
        .flex()
        .flex_col()
        .gap_2()
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_3()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(div().font_medium().child(title))
                        .child(
                            div()
                                .text_sm()
                                .text_color(cx.theme().muted_foreground)
                                .child(kind.description()),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .child(
                            Button::new(SharedString::from(format!("paste-{title}")))
                                .small()
                                .ghost()
                                .label("Enter Path…")
                                .disabled(busy)
                                .accessibility_label(format!("Enter {title} path"))
                                .on_click(move |_, window, cx| {
                                    paste.update(cx, |this, cx| {
                                        this.enter_runtime_path(kind, window, cx)
                                    })
                                }),
                        )
                        .child(
                            Button::new(title)
                                .label(action)
                                .small()
                                .disabled(busy)
                                .accessibility_label(format!("{action} {title}"))
                                .on_click(move |_, _, cx| {
                                    picker.update(cx, |this, cx| this.pick_runtime_path(kind, cx))
                                }),
                        ),
                ),
        )
        .when_some(
            settings
                .runtime_path_error
                .as_ref()
                .filter(|(field, _)| *field == kind),
            |row, (_, error)| row.child(Alert::error("runtime-path-error", error.clone())),
        )
        .when(paths.is_empty() && !kind.multiple(), |row| {
            row.child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child("Automatic"),
            )
        })
        .children(paths.iter().enumerate().map(|(index, path)| {
            let view = view.clone();
            let full = path.display().to_string();
            let short = std::env::home_dir()
                .and_then(|home| {
                    path.strip_prefix(home)
                        .ok()
                        .map(|tail| format!("~/{}", tail.display()))
                })
                .unwrap_or_else(|| full.clone());
            div()
                .flex()
                .items_center()
                .gap_1()
                .min_w_0()
                .rounded_md()
                .bg(cx.theme().muted)
                .pl_2()
                .pr_1()
                .py_1()
                .child(div().flex_1().min_w_0().truncate().text_sm().child(short))
                .child(
                    Clipboard::new(SharedString::from(format!("copy-{title}-{index}")))
                        .value(full)
                        .tooltip("Copy full path")
                        .accessibility_label(format!("Copy {title} path")),
                )
                .child(
                    Button::new((title, index))
                        .small()
                        .ghost()
                        .label("Remove")
                        .disabled(busy)
                        .accessibility_label(format!("Remove {title} path {}", index + 1))
                        .on_click(move |_, _, cx| {
                            view.update(cx, |this, cx| {
                                kind.remove(&mut this.runtime, index);
                                this.runtime_test_passed = None;
                                this.runtime_report = None;
                                this.runtime_path_error = None;
                                cx.notify();
                            })
                        }),
                )
        }))
}

fn setup_footer(view: &Entity<Settings>, cx: &App) -> Div {
    let settings = view.read(cx);
    let busy = settings.testing_runtime;
    let changed = settings.runtime != settings.saved_runtime;
    let test = view.clone();
    let save = view.clone();
    let status = settings.runtime_test_passed.map(|passed| {
        let (icon, label) = if passed {
            (assets::IconName::Check, "Test passed")
        } else {
            (assets::IconName::CircleAlert, "Test failed")
        };
        div()
            .flex()
            .items_center()
            .gap_1()
            .text_sm()
            .text_color(if passed {
                cx.theme().foreground
            } else {
                cx.theme().danger
            })
            .child(Icon::new(icon).size(px(14.)))
            .child(label)
    });
    let hint = if busy {
        Some("Rendering a test frame…")
    } else if changed {
        Some("Unsaved changes")
    } else if settings.runtime_restart_needed {
        Some("Saved. Quit and reopen vside to apply.")
    } else if status.is_some() {
        None
    } else {
        Some("No unsaved changes")
    };
    div()
        .flex()
        .flex_col()
        .gap_2()
        .when_some(settings.runtime_report.clone(), |footer, error| {
            footer.child(Alert::error("runtime-error", error))
        })
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .flex_wrap()
                        .gap_2()
                        .children(status)
                        .when_some(hint, |row, hint| {
                            row.child(
                                div()
                                    .text_sm()
                                    .text_color(cx.theme().muted_foreground)
                                    .child(hint),
                            )
                        }),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            Button::new("test-runtime")
                                .small()
                                .label(if busy { "Testing…" } else { "Test Setup" })
                                .disabled(busy)
                                .tooltip("Render a built-in clip without opening your script")
                                .on_click(move |_, window, cx| {
                                    test.update(cx, |this, cx| this.test_runtime(window, cx))
                                }),
                        )
                        .child(
                            Button::new("save-runtime")
                                .primary()
                                .small()
                                .label("Save Setup")
                                .disabled(busy || !changed)
                                .on_click(move |_, _, cx| {
                                    save.update(cx, |this, cx| {
                                        this.save_runtime(cx);
                                    });
                                }),
                        ),
                ),
        )
}
