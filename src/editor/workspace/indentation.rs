use super::*;
use crate::settings::Preferences;

#[derive(Default)]
pub(super) struct Indentation {
    pub(super) detected: Option<usize>,
    override_width: Option<usize>,
}

impl Indentation {
    pub(super) fn tab_size(&self, prefs: Preferences) -> TabSize {
        TabSize {
            tab_size: self
                .override_width
                .or(self.detected)
                .unwrap_or(prefs.indent_width),
            hard_tabs: false,
        }
    }
}

impl Workspace {
    pub(super) fn indentation_status(&self, cx: &Context<Self>) -> impl IntoElement {
        let id = self.current_id();
        let indentation = &self.buffers[self.active].indentation;
        let width = indentation.tab_size(Preferences::current(cx)).tab_size;
        let owner = cx.weak_entity();
        Button::new("editor-indentation")
            .ghost()
            .xsmall()
            .h(px(20.))
            .label(format!("Spaces: {width}"))
            .tooltip("Change indentation width for this tab")
            .dropdown_menu(move |mut menu, _, cx| {
                let Some(view) = owner.upgrade() else {
                    return menu;
                };
                let this = view.read(cx);
                let Some(index) = this.index(id) else {
                    return menu;
                };
                let style = &this.buffers[index].indentation;
                let automatic = style.detected.map_or_else(
                    || {
                        format!(
                            "Use Default ({} spaces)",
                            Preferences::current(cx).indent_width
                        )
                    },
                    |width| format!("Use Detected ({width} spaces)"),
                );
                for (label, width) in [
                    (automatic, None),
                    ("2 Spaces".into(), Some(2)),
                    ("4 Spaces".into(), Some(4)),
                ] {
                    let owner = owner.clone();
                    menu = menu.item(
                        PopupMenuItem::new(label)
                            .checked(style.override_width == width)
                            .on_click(move |_, _, cx| {
                                _ = owner.update(cx, |this, cx| {
                                    let Some(index) = this.index(id) else { return };
                                    let buffer = &mut this.buffers[index];
                                    buffer.indentation.override_width = width;
                                    let tab_size =
                                        buffer.indentation.tab_size(Preferences::current(cx));
                                    buffer
                                        .editor
                                        .update(cx, |editor, cx| editor.set_tab_size(tab_size, cx));
                                    cx.notify();
                                });
                            }),
                    );
                }
                menu
            })
    }
}
