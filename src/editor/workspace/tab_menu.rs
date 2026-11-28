use super::*;
use gpui_kit::component::menu::PopupMenu;

pub(super) fn build(
    mut menu: PopupMenu,
    owner: &WeakEntity<Workspace>,
    id: DocumentId,
    cx: &App,
) -> PopupMenu {
    let Some(view) = owner.upgrade() else {
        return menu;
    };
    let workspace = view.read(cx);
    let Some(index) = workspace.index(id) else {
        return menu;
    };
    let count = workspace.buffers.len();
    if let Some(path) = &workspace.buffers[index].document.path {
        let path_text = path.to_string_lossy().into_owned();
        let path = path.clone();
        menu = menu
            .item(
                PopupMenuItem::new("Copy File Path").on_click(move |_, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(path_text.clone()));
                }),
            )
            .item(
                PopupMenuItem::new(if cfg!(target_os = "macos") {
                    "Reveal in Finder"
                } else {
                    "Reveal in File Manager"
                })
                .on_click(move |_, _, cx| cx.reveal_path(&path)),
            )
            .separator();
    }
    let left = owner.clone();
    let right = owner.clone();
    let close = owner.clone();
    menu.item(
        PopupMenuItem::new("Move Tab Left")
            .disabled(index == 0)
            .on_click(move |_, _, cx| {
                _ = left.update(cx, |this, cx| {
                    if let Some(index) = this.index(id).filter(|&index| index > 0) {
                        this.move_tab(id, index - 1, cx);
                    }
                });
            }),
    )
    .item(
        PopupMenuItem::new("Move Tab Right")
            .disabled(index + 1 == count)
            .on_click(move |_, _, cx| {
                _ = right.update(cx, |this, cx| {
                    if let Some(index) = this
                        .index(id)
                        .filter(|&index| index + 1 < this.buffers.len())
                    {
                        this.move_tab(id, index + 2, cx);
                    }
                });
            }),
    )
    .separator()
    .item(
        PopupMenuItem::new("Close Tab").on_click(move |_, window, cx| {
            _ = close.update(cx, |this, cx| {
                this.request_close(CloseGoal::Tab(id), window, cx)
            });
        }),
    )
}
