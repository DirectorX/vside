use super::*;
use gpui_kit::component::{
    WindowExt,
    command::{Command, CommandGroup, CommandItem, CommandState},
    dialog::DialogButtonProps,
    input::{Input, InputState},
};

pub(super) struct CursorStatus {
    position: (u32, u32),
    workspace: WeakEntity<Workspace>,
    _observer: Subscription,
}

impl CursorStatus {
    pub(super) fn new(
        editor: &Entity<EditorState>,
        workspace: WeakEntity<Workspace>,
        cx: &mut Context<Self>,
    ) -> Self {
        let position = Self::position(editor.read(cx));
        let observer = cx.observe(editor, |this, editor, cx| {
            let position = Self::position(editor.read(cx));
            // Caret blink and scrolling also notify the editor. Keep those
            // updates from repainting the status control.
            if this.position != position {
                this.position = position;
                cx.notify();
            }
        });
        Self {
            position,
            workspace,
            _observer: observer,
        }
    }

    fn position(editor: &EditorState) -> (u32, u32) {
        let position = editor.cursor_position();
        (
            position.line.saturating_add(1),
            position.character.saturating_add(1),
        )
    }

    fn label(&self) -> String {
        format!("{}:{}", self.position.0, self.position.1)
    }
}

impl Render for CursorStatus {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let label = self.label();
        let workspace = self.workspace.clone();
        Button::new("editor-cursor-position")
            .ghost()
            .xsmall()
            .h(px(20.))
            .label(label.clone())
            .tooltip("Go to Line")
            .accessibility_label(format!("{label}. Go to Line"))
            .on_click(move |_, window, cx| {
                _ = workspace.update(cx, |this, cx| this.go_to_line(&GoToLine, window, cx));
            })
    }
}

struct LinePrompt {
    input: Entity<InputState>,
    lines: usize,
    invalid: bool,
}

impl Render for LinePrompt {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(Input::new(&self.input).aria_label("Line number"))
            .child(
                div()
                    .text_sm()
                    .text_color(if self.invalid {
                        cx.theme().danger
                    } else {
                        cx.theme().muted_foreground
                    })
                    .child(format!("Enter a line number from 1 to {}.", self.lines)),
            )
    }
}

fn parse_line(value: &str, lines: usize) -> Option<usize> {
    let number = value.trim().parse::<usize>().ok()?;
    (1..=lines)
        .contains(&number)
        .then_some(number.saturating_sub(1))
}

pub(super) struct ActivePicker {
    view: AnyView,
    id: EntityId,
    previous_focus: Option<FocusHandle>,
}

impl Workspace {
    pub(super) fn picker_overlay(&self, window: &Window, cx: &Context<Self>) -> Option<AnyElement> {
        let picker = self.picker.as_ref()?;
        let id = picker.id;
        let width = (window.viewport_size().width - px(32.)).clamp(px(1.), px(510.));
        let left = (window.viewport_size().width - width) / 2.;
        Some(
            deferred(
                div()
                    .id("workspace-command-picker")
                    .absolute()
                    .top(px(72.))
                    .left(left)
                    .w(width)
                    .rounded_lg()
                    .shadow_lg()
                    .overflow_hidden()
                    .occlude()
                    .on_mouse_down_out(cx.listener(move |this, _, window, cx| {
                        this.close_picker(id, window, cx);
                    }))
                    .child(picker.view.clone()),
            )
            .into_any_element(),
        )
    }

    fn close_picker(&mut self, id: EntityId, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.picker.as_ref().is_none_or(|picker| picker.id != id) {
            return false;
        }
        let picker = self.picker.take().expect("checked active picker");
        if let Some(previous) = picker.previous_focus {
            previous.focus(window, cx);
        }
        cx.notify();
        true
    }

    pub(super) fn go_to_line(&mut self, _: &GoToLine, window: &mut Window, cx: &mut Context<Self>) {
        if self.picker.is_some() || window.has_active_dialog(cx) {
            return;
        }
        let editor = self.buffers[self.active].editor.clone();
        let lines = editor.read(cx).text().lines_len();
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Line number"));
        let prompt = cx.new(|_| LinePrompt {
            input: input.clone(),
            lines,
            invalid: false,
        });
        let focus = input.focus_handle(cx);
        window.open_alert_dialog(cx, move |dialog, _, _| {
            let input = input.clone();
            let editor = editor.clone();
            let prompt = prompt.clone();
            dialog
                .width(px(370.))
                .title("Go to Line")
                .description(prompt.clone())
                .confirm()
                .button_props(DialogButtonProps::default().ok_text("Go"))
                .on_ok(move |_, _, cx| {
                    let Some(line) = parse_line(
                        input.read(cx).value().as_ref(),
                        editor.read(cx).text().lines_len(),
                    ) else {
                        prompt.update(cx, |prompt, cx| {
                            prompt.invalid = true;
                            cx.notify();
                        });
                        return false;
                    };
                    let offset = editor.read(cx).text().line_start_offset(line);
                    jump(&editor, offset, cx);
                    true
                })
        });
        window.defer(cx, move |window, cx| focus.focus(window, cx));
    }

    pub(super) fn go_to_symbol(
        &mut self,
        _: &GoToSymbol,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.picker.is_some() || window.has_active_dialog(cx) {
            return;
        }
        let editor = self.buffers[self.active].editor.clone();
        let source = editor.read(cx).text().clone();
        let rows = self
            .analyzer
            .symbols(&source.to_string())
            .into_iter()
            .map(|symbol| PickerRow {
                title: format!("{} · Line {}", symbol.name, symbol.line),
                icon: if symbol.kind == "Class" {
                    assets::IconName::Box
                } else {
                    assets::IconName::Code
                },
                checked: false,
                search: String::new(),
                target: symbol.offset,
            })
            .collect();
        self.picker = Some(show_picker(
            rows,
            SYMBOL_PICKER,
            window,
            cx,
            move |offset, _, cx| {
                if editor.read(cx).text() == &source {
                    jump(&editor, offset, cx);
                }
            },
        ));
    }

    pub(super) fn switch_tab(
        &mut self,
        _: &SwitchTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.picker.is_some() || window.has_active_dialog(cx) {
            return;
        }
        let names: Vec<_> = self
            .buffers
            .iter()
            .map(|buffer| buffer.document.name())
            .collect();
        let mut counts = HashMap::new();
        for name in &names {
            *counts.entry(name.as_str()).or_insert(0) += 1;
        }
        let rows = std::iter::once(self.active)
            .chain((0..self.buffers.len()).filter(|&index| index != self.active))
            .map(|index| {
                let doc = &self.buffers[index].document;
                let name = &names[index];
                let search = format!(
                    "{name} {}",
                    doc.path
                        .as_ref()
                        .map_or_else(String::new, |path| path.display().to_string())
                )
                .to_lowercase();
                let mut title = name.clone();
                if counts[name.as_str()] > 1
                    && let Some(folder) = doc.path.as_deref().and_then(std::path::Path::parent)
                {
                    title.push_str(&format!(" — {}", folder.display()));
                }
                if self.dirty(index, cx) {
                    title.push_str(" · Unsaved");
                }
                PickerRow {
                    title,
                    icon: assets::IconName::File,
                    checked: index == self.active,
                    search,
                    target: doc.id,
                }
            })
            .collect();
        let workspace = cx.weak_entity();
        self.picker = Some(show_picker(
            rows,
            TAB_PICKER,
            window,
            cx,
            move |id, window, cx| {
                _ = workspace.update(cx, |this, cx| {
                    if let Some(index) = this.index(id) {
                        this.activate(index, window, cx);
                    }
                });
            },
        ));
    }
}

#[derive(Clone, Copy)]
struct PickerOptions {
    group: &'static str,
    placeholder: &'static str,
    no_matches: &'static str,
    match_terms: bool,
}

const SYMBOL_PICKER: PickerOptions = PickerOptions {
    group: "Python Symbols",
    placeholder: "Search functions and classes…",
    no_matches: "No matching symbols.",
    match_terms: false,
};
const TAB_PICKER: PickerOptions = PickerOptions {
    group: "Open Tabs",
    placeholder: "Search open tabs by name or path…",
    no_matches: "No matching open tabs.",
    match_terms: true,
};

struct PickerRow<T> {
    title: String,
    icon: assets::IconName,
    checked: bool,
    search: String,
    target: T,
}

type Pick<T> = std::rc::Rc<dyn Fn(T, &mut Window, &mut App)>;

struct Picker<T> {
    state: Entity<CommandState>,
    workspace: WeakEntity<Workspace>,
    rows: Vec<PickerRow<T>>,
    options: PickerOptions,
    query: String,
    on_pick: Pick<T>,
}

impl<T: Copy + 'static> Render for Picker<T> {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let terms = self.query.split_whitespace().collect::<Vec<_>>();
        let mut targets = Vec::new();
        let items = self
            .rows
            .iter()
            .filter(|row| terms.iter().all(|term| row.search.contains(term)))
            .map(|row| {
                targets.push(row.target);
                CommandItem::new()
                    .label(row.title.clone())
                    .icon(row.icon)
                    .checked(row.checked)
            })
            .collect::<Vec<_>>();
        let message = if self.rows.is_empty() && !self.options.match_terms {
            "No functions or classes in this tab."
        } else {
            self.options.no_matches
        };
        let on_pick = self.on_pick.clone();
        let view = cx.weak_entity();
        let id = cx.entity_id();
        let confirm_workspace = self.workspace.clone();
        let cancel_workspace = self.workspace.clone();
        Command::new(&self.state)
            .w_full()
            .max_h((window.viewport_size().height - px(126.)).clamp(px(60.), px(220.)))
            .placeholder(self.options.placeholder)
            .filterable(!self.options.match_terms)
            .group(CommandGroup::new().label(self.options.group).items(items))
            .empty(move |_, _, cx| {
                div()
                    .px_3()
                    .py_2()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(message)
            })
            .when(self.options.match_terms, |command| {
                command.on_query(move |query, _, cx| {
                    _ = view.update(cx, |this, cx| {
                        this.query = query.to_lowercase();
                        cx.notify();
                    });
                })
            })
            .on_confirm(move |index, window, cx| {
                if let Some(&target) = targets.get(index.row)
                    && confirm_workspace
                        .update(cx, |this, cx| this.close_picker(id, window, cx))
                        .unwrap_or(false)
                {
                    on_pick(target, window, cx);
                }
            })
            .on_cancel(move |window, cx| {
                _ = cancel_workspace.update(cx, |this, cx| this.close_picker(id, window, cx));
            })
    }
}

fn show_picker<T: Copy + 'static>(
    rows: Vec<PickerRow<T>>,
    options: PickerOptions,
    window: &mut Window,
    cx: &mut Context<Workspace>,
    on_pick: impl Fn(T, &mut Window, &mut App) + 'static,
) -> ActivePicker {
    let workspace = cx.weak_entity();
    let previous_focus = window.focused(cx);
    let focus_owner = workspace.clone();
    let state = cx.new(|cx| CommandState::new(window, cx));
    let focus = state.clone();
    let view = cx.new(|_| Picker {
        state,
        workspace,
        rows,
        options,
        query: String::new(),
        on_pick: std::rc::Rc::new(on_pick),
    });
    let id = view.entity_id();
    window.defer(cx, move |window, cx| {
        if focus_owner.upgrade().is_some_and(|owner| {
            owner
                .read(cx)
                .picker
                .as_ref()
                .is_some_and(|picker| picker.id == id)
        }) {
            focus.update(cx, |state, cx| state.focus(window, cx));
        }
    });
    cx.notify();
    ActivePicker {
        id,
        view: view.into(),
        previous_focus,
    }
}

fn jump(editor: &Entity<EditorState>, offset: usize, cx: &mut App) {
    editor.update(cx, |editor, cx| {
        let position = editor.text().offset_to_position(offset);
        editor.unfold_at(position, cx);
        editor.set_selected_range(offset..offset, cx);
    });
}

#[cfg(test)]
mod tests {
    use super::parse_line;

    #[test]
    fn line_numbers_are_one_based_and_checked() {
        assert_eq!(parse_line(" 4 ", 4), Some(3));
        for invalid in ["", "0", "5", "-1", "1.5"] {
            assert_eq!(parse_line(invalid, 4), None);
        }
    }
}
