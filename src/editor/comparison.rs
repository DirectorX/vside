//! Read-only snapshots; resolving a conflict remains an explicit editor action.
use gpui_kit::{
    component::{
        ActiveTheme, TitleBar,
        input::{Editor, EditorState},
    },
    prelude::FluentBuilder,
    *,
};

#[cfg(test)]
mod tests;

struct Comparison {
    name: String,
    mine: Entity<EditorState>,
    disk: Entity<EditorState>,
    focus: FocusHandle,
}

fn snapshot_editor(source: String, window: &mut Window, cx: &mut App) -> Entity<EditorState> {
    cx.new(|cx| {
        let mut editor = EditorState::new(window, cx)
            .searchable(true)
            .language("python")
            .line_number(true)
            .default_value(source);
        editor.set_readonly(true, cx);
        editor
    })
}

pub fn open(
    name: String,
    mine: String,
    disk: String,
    cx: &mut App,
) -> anyhow::Result<AnyWindowHandle> {
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            None,
            size(px(1100.), px(700.)),
            cx,
        ))),
        window_min_size: Some(size(px(640.), px(350.))),
        ..crate::window::title_bar_options()
    };
    let (handle, view) = open_window(options, cx, |window, cx| {
        crate::settings::observe_appearance(window, cx);
        cx.new(|cx| Comparison {
            name,
            mine: snapshot_editor(mine, window, cx),
            disk: snapshot_editor(disk, window, cx),
            focus: cx.focus_handle(),
        })
    })?;
    handle.update(cx, |_, window, cx| {
        // Finish source button dispatch before changing native key windows.
        window.defer(cx, move |window, cx| {
            window.activate_window();
            view.update(cx, |view, cx| view.focus.focus(window, cx));
        });
    })?;
    Ok(handle)
}
impl Render for Comparison {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let pane = |label: &'static str, state: &Entity<EditorState>| {
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .child(div().px_3().py_1().text_sm().child(label))
                .child(
                    Editor::new(state)
                        .readonly(true)
                        .bordered(false)
                        .aria_label(label)
                        .size_full()
                        .when_some(
                            crate::settings::custom_editor_foreground(cx),
                            |editor, color| editor.text_color(color),
                        ),
                )
        };
        div()
            .key_context("Comparison")
            .track_focus(&self.focus)
            .flex()
            .flex_col()
            .size_full()
            .bg(cx.theme().background)
            .map(|view| crate::window::round_window_surface(view, window, cx))
            .text_color(cx.theme().foreground)
            .on_action(
                cx.listener(|_, _: &crate::app_menus::CloseDocument, window, cx| {
                    cx.stop_propagation();
                    if !crate::about::close_if_active() {
                        window.defer(cx, |window, _| window.remove_window());
                    }
                }),
            )
            // A read-only comparison must not forward Save to an unrelated tab.
            .on_action(cx.listener(|_, _: &crate::app_menus::SaveDocument, _, _| {}))
            .on_action(cx.listener(|_, _: &crate::app_menus::SaveDocumentAs, _, _| {}))
            .child(
                crate::window::inset_window_controls(TitleBar::new(), window, cx)
                    .child(format!("Compare · {}", self.name)),
            )
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .child(pane("Editor snapshot", &self.mine))
                    .child(div().w(px(1.)).bg(cx.theme().border))
                    .child(pane("Disk snapshot", &self.disk)),
            )
            .child(
                div()
                    .h(px(24.))
                    .px_3()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child("Read-only snapshots · Return to editor to Reload or Keep Mine"),
            )
    }
}
