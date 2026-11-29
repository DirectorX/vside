//! Recent file-backed tab closes, kept only for this app session.
use super::*;
use gpui_kit::base::input::Position;

const LIMIT: usize = 32;

pub(super) struct ClosedTab {
    path: PathBuf,
    position: Position,
    index: usize,
}

#[derive(Default)]
struct ClosedTabs(Vec<ClosedTab>);
impl Global for ClosedTabs {}

impl Workspace {
    pub(crate) fn can_reopen_tab(cx: &App) -> bool {
        cx.try_global::<ClosedTabs>()
            .is_some_and(|tabs| !tabs.0.is_empty())
    }

    pub(super) fn remember_closed_tab(&self, index: usize, cx: &mut App) {
        let buffer = &self.buffers[index];
        let Some(path) = buffer.document.path.clone() else {
            return;
        };
        let position = buffer.editor.read(cx).cursor_position();
        cx.default_global::<ClosedTabs>();
        let entries = &mut cx.global_mut::<ClosedTabs>().0;
        entries.retain(|tab| tab.path != path);
        if entries.len() == LIMIT {
            entries.remove(0);
        }
        entries.push(ClosedTab {
            path,
            position,
            index,
        });
    }

    pub(crate) fn reopen_closed_tab(
        &mut self,
        _: &ReopenClosedTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.closing.is_some() || !Self::can_reopen_tab(cx) {
            return;
        }
        let Some(tab) = cx.global_mut::<ClosedTabs>().0.pop() else {
            return;
        };
        if let Some(index) = self.buffers.iter().position(|buffer| {
            buffer.document.path.as_ref() == Some(&tab.path)
                || self.save_paths.get(&buffer.document.id) == Some(&tab.path)
        }) {
            // A tab opened by another route may already have a new cursor or unsaved edits.
            self.activate(index, window, cx);
            return;
        }
        self.queue_open(tab.path.clone(), Some(tab));
        self.start_open(window, cx);
    }

    pub(super) fn restore_closed_tab(&mut self, tab: ClosedTab, cx: &mut Context<Self>) {
        let id = self.current_id();
        self.move_tab(id, tab.index, cx);
        self.tab_scroll.scroll_to_item(self.active);
        self.buffers[self.active].editor.update(cx, |editor, cx| {
            let text = editor.text();
            let mut position = tab.position;
            position.line = position.line.min((text.lines_len() - 1) as u32);
            let offset = text
                .position_to_offset(&position)
                .min(text.line_end_offset(position.line as usize));
            editor.set_selected_range(offset..offset, cx);
        });
    }
}
