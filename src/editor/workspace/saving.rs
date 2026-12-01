//! Save, Save As and Save All flows, including conflict checks before writing.
use super::*;

impl Workspace {
    pub fn save_document(&mut self, _: &SaveDocument, window: &mut Window, cx: &mut Context<Self>) {
        self.save(self.current_id(), false, window, cx);
    }
    pub fn save_as(&mut self, _: &SaveDocumentAs, window: &mut Window, cx: &mut Context<Self>) {
        self.save(self.current_id(), true, window, cx);
    }

    pub fn save_all_documents(
        &mut self,
        _: &SaveAllDocuments,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.save_all.is_some()
            || self.closing.is_some()
            || !self.saving.is_empty()
            || !self.reloading.is_empty()
        {
            return;
        }
        let queue: VecDeque<_> = self
            .buffers
            .iter()
            .enumerate()
            .filter(|(index, _)| self.dirty(*index, cx))
            .map(|(_, buffer)| buffer.document.id)
            .collect();
        if !queue.is_empty() {
            self.save_all = Some(queue);
            self.advance_save_all(window, cx);
        }
    }

    pub(super) fn advance_save_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        while let Some(id) = self.save_all.as_mut().and_then(VecDeque::pop_front) {
            if self.index(id).is_some_and(|index| self.dirty(index, cx)) {
                if self.reloading.contains(&id) {
                    self.save_all = None;
                    self.error = Some("Save All stopped: a tab is reloading".into());
                    cx.notify();
                    return;
                }
                self.start_save(id, false, window, cx);
                return;
            }
        }
        self.save_all = None;
    }

    pub(super) fn stop_save_flow(&mut self) -> bool {
        self.closing = None;
        self.save_all.take().is_some()
    }

    pub(super) fn save(
        &mut self,
        id: DocumentId,
        save_as: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.save_all.is_none() {
            self.start_save(id, save_as, window, cx);
        }
    }

    fn start_save(
        &mut self,
        id: DocumentId,
        save_as: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.saving.contains(&id) || self.reloading.contains(&id) {
            return;
        }
        let Some(index) = self.index(id) else {
            return;
        };
        if !save_as && let Some(path) = self.buffers[index].document.path.clone() {
            self.write(id, path, window, cx);
            return;
        }
        let document = &self.buffers[index].document;
        let directory = document
            .path
            .as_ref()
            .and_then(|path| path.parent())
            .unwrap_or(&self.directory);
        let picker = cx.prompt_for_new_path(directory, Some(&document.name()));
        self.saving.insert(id);
        cx.spawn_in(window, async move |this, cx| {
            let result = picker.await;
            _ = this.update_in(cx, |this, window, cx| {
                this.saving.remove(&id);
                match result {
                    Ok(Ok(Some(path))) => this.write(id, path, window, cx),
                    Ok(Ok(None)) => {
                        this.stop_save_flow();
                    }
                    _ => {
                        this.error = Some("Save dialog failed".into());
                        this.stop_save_flow();
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn write(
        &mut self,
        id: DocumentId,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.index(id) else {
            return;
        };
        let path = if path.is_absolute() {
            path
        } else {
            self.directory.join(path)
        };
        // Resolve the directory, never a newly swapped-in leaf symlink.
        let path = if self.buffers[index].document.path.as_ref() == Some(&path) {
            path
        } else {
            path.parent()
                .and_then(|parent| parent.canonicalize().ok())
                .zip(path.file_name())
                .map(|(parent, name)| parent.join(name))
                .unwrap_or(path)
        };
        if self.buffers.iter().any(|buffer| {
            buffer.document.id != id
                && (buffer.document.path.as_ref() == Some(&path)
                    || self.save_paths.get(&buffer.document.id) == Some(&path))
        }) {
            self.error = Some("That file is already open in another tab".into());
            self.stop_save_flow();
            cx.notify();
            return;
        }
        let source = self.source(index, cx);
        let own_path = self.buffers[index].document.path.as_ref() == Some(&path);
        let expected = if own_path {
            self.buffers[index]
                .document
                .disk
                .clone()
                .unwrap_or(document::DiskState::Missing)
        } else {
            document::DiskState::Missing
        };
        self.saving.insert(id);
        self.save_paths.insert(id, path.clone());
        self.checked_write(
            external::WriteRequest {
                id,
                path,
                source,
                expected,
                own_path,
            },
            window,
            cx,
        );
    }
}
