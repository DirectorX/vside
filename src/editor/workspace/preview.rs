//! Editor-to-preview bridge. Every event keeps the owning document's identity.
use super::*;
use crate::preview::{GoToScriptError, PreviewCompletionReady, RefreshPreview};

impl Workspace {
    fn preview_snapshot(&self, index: usize, cx: &App) -> ScriptSnapshot {
        let document = &self.buffers[index].document;
        ScriptSnapshot {
            source: self.source(index, cx),
            path: document
                .script_path()
                .map(std::path::Path::to_path_buf)
                .unwrap_or_else(|| self.directory.join(document.name())),
        }
    }

    pub(super) fn notify_preview_source(&self, id: DocumentId, cx: &mut Context<Self>) {
        let Some(index) = self.index(id) else {
            return;
        };
        let buffer = &self.buffers[index];
        let path = buffer
            .document
            .script_path()
            .map(std::path::Path::to_path_buf)
            .unwrap_or_else(|| self.directory.join(buffer.document.name()));
        buffer
            .script_editor
            .update(cx, |editor, cx| editor.forget_moved_source(&path, cx));
        let Some((handle, weak)) = &buffer.preview else {
            return;
        };
        if !cx.windows().contains(handle) {
            return;
        }
        if let Some(preview) = weak.upgrade() {
            let snapshot = self.preview_snapshot(index, cx);
            preview.update(cx, |preview, cx| preview.source_changed(snapshot, cx));
        }
    }

    pub fn preview(&mut self, _: &PreviewDocument, window: &mut Window, cx: &mut Context<Self>) {
        self.refresh_preview(self.current_id(), window, cx);
    }

    pub(super) fn refresh_preview(
        &mut self,
        id: DocumentId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.index(id) else {
            return;
        };
        let snapshot = self.preview_snapshot(index, cx);
        self.notify_preview_source(id, cx);
        self.update_diagnostics(index, &snapshot.source, cx);
        if !self.buffers[index].diagnostics.is_empty() {
            let error = format!(
                "Fix Python syntax errors before previewing {}",
                self.buffers[index].document.name()
            );
            if let Some((handle, weak)) = &self.buffers[index].preview
                && cx.windows().contains(handle)
                && let Some(preview) = weak.upgrade()
            {
                preview.update(cx, |preview, cx| preview.reject_refresh(error.clone(), cx));
            }
            self.error = Some(error);
            cx.notify();
            return;
        }
        self.error = None;
        cx.notify();
        if let Some((handle, weak)) = &self.buffers[index].preview
            && let Some(preview) = weak.upgrade()
            && handle
                .update(cx, |_, window, cx| {
                    window.activate_window();
                    preview.update(cx, |preview, cx| {
                        preview.reload(snapshot.clone(), window, cx)
                    });
                })
                .is_ok()
        {
            return;
        }
        match Preview::open(snapshot, cx) {
            Ok((handle, preview)) => self.connect_preview(id, handle, &preview, window, cx),
            Err(error) => self.error = Some(format!("Could not open preview: {error:#}")),
        }
        cx.notify();
    }

    pub(super) fn connect_preview(
        &mut self,
        id: DocumentId,
        handle: AnyWindowHandle,
        preview: &Entity<Preview>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.index(id) else {
            return;
        };
        let crop = cx.subscribe_in(
            preview,
            window,
            move |this, _, event: &InsertCropSnippet, window, cx| {
                this.insert_crop_snippet(id, &event.0, window, cx)
            },
        );
        let refresh = cx.subscribe_in(
            preview,
            window,
            move |_, _, _: &RefreshPreview, window, cx| {
                // A native key/menu callback may still borrow the preview window.
                // Finish dispatch before re-entering it from the editor window.
                let weak = cx.weak_entity();
                window.defer(cx, move |window, cx| {
                    _ = weak.update(cx, |this, cx| this.refresh_preview(id, window, cx));
                });
            },
        );
        let navigate = cx.subscribe_in(
            preview,
            window,
            move |this, _, event: &GoToScriptError, window, cx| {
                let Some(index) = this.index(id) else { return };
                let live = this.preview_snapshot(index, cx);
                if event.line == 0 || live != *event.snapshot {
                    return;
                }
                let Some(offset) = live
                    .source
                    .split('\n')
                    .scan(0, |offset, line| {
                        let start = *offset;
                        *offset += line.len() + 1;
                        Some(start)
                    })
                    .nth(event.line - 1)
                else {
                    return;
                };
                window.activate_window();
                this.activate(index, window, cx);
                this.buffers[index].editor.update(cx, |editor, cx| {
                    editor.set_selected_range(offset..offset, cx);
                    editor.focus(window, cx);
                });
            },
        );
        let completion = cx.subscribe(
            preview,
            move |this, _, event: &PreviewCompletionReady, cx| {
                let Some(index) = this.index(id) else { return };
                if this.preview_snapshot(index, cx) == *event.snapshot {
                    this.buffers[index]
                        .script_editor
                        .update(cx, |editor, cx| editor.learn_preview(event.clone(), cx));
                }
            },
        );
        preview.update(cx, |preview, cx| preview.allow_crop_insertion(cx));
        self.buffers[index].preview_subscriptions = vec![crop, refresh, navigate, completion];
        self.buffers[index].preview = Some((handle, preview.downgrade()));
        self.notify_preview_source(id, cx);
    }
}

#[cfg(test)]
mod tests;
