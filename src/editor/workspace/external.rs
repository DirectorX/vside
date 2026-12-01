use super::*;
use crate::editor::document::{DiskState, SaveOutcome};

#[cfg(test)]
mod tests;

pub(super) struct WriteRequest {
    pub id: DocumentId,
    pub path: PathBuf,
    pub source: String,
    pub expected: DiskState,
    pub own_path: bool,
}

#[derive(Clone)]
struct Watch {
    id: DocumentId,
    path: PathBuf,
    revision: u64,
    limit: u64,
}
impl Watch {
    fn read(self) -> (Self, DiskState) {
        let state = if self.limit <= 32 * 1024 * 1024 {
            DiskState::read(&self.path)
        } else {
            DiskState::read_limited(&self.path, self.limit)
        };
        (self, state)
    }
}

fn remap_offset(old: &str, new: &str, offset: usize) -> usize {
    let mut offset = offset.min(old.len());
    while !old.is_char_boundary(offset) {
        offset -= 1;
    }
    let prefix = &old[..offset];
    let row = prefix.bytes().filter(|b| *b == b'\n').count();
    let column = prefix.rsplit('\n').next().unwrap_or("").chars().count();
    let mut start = 0;
    for (index, line) in new.split_inclusive('\n').enumerate() {
        if index == row {
            let line = line.trim_end_matches(['\r', '\n']);
            return start
                + line
                    .char_indices()
                    .nth(column)
                    .map_or(line.len(), |(n, _)| n);
        }
        start += line.len();
    }
    new.len()
}

impl Workspace {
    pub(super) fn start_disk_monitor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self._disk_activation = Some(cx.observe_window_activation(window, |this, window, cx| {
            if window.is_window_active() {
                this.check_disk(window, cx);
            }
        }));
        self._disk_poll = Some(cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(2)).await;
                if this
                    .update_in(cx, |this, window, cx| this.check_disk(window, cx))
                    .is_err()
                {
                    break;
                }
            }
        }));
    }

    pub(super) fn check_clean_before_close(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(request) = &self.closing else {
            return false;
        };
        let serial = request.serial;
        let watches: Vec<_> = self
            .buffers
            .iter()
            .enumerate()
            .filter_map(|(index, buffer)| {
                let doc = &buffer.document;
                if matches!(request.goal, CloseGoal::Tab(id) if id != doc.id)
                    || self.dirty(index, cx)
                    || request.checked_disk.get(&doc.id) == Some(&doc.revision)
                {
                    return None;
                }
                Some(Watch {
                    id: doc.id,
                    path: doc.path.clone()?,
                    revision: doc.revision,
                    limit: doc
                        .disk
                        .as_ref()
                        .map(DiskState::read_limit)
                        .unwrap_or(32 * 1024 * 1024),
                })
            })
            .collect();
        if watches.is_empty() {
            return false;
        }
        let task = cx
            .background_executor()
            .spawn(async move { watches.into_iter().map(Watch::read).collect::<Vec<_>>() });
        cx.spawn_in(window, async move |this, cx| {
            let results = task.await;
            _ = this.update_in(cx, |this, window, cx| {
                if this
                    .closing
                    .as_ref()
                    .is_none_or(|request| request.serial != serial)
                {
                    return;
                }
                for (watch, state) in results {
                    let Some(index) = this.index(watch.id) else {
                        continue;
                    };
                    let doc = &this.buffers[index].document;
                    if doc.path.as_ref() != Some(&watch.path)
                        || doc.revision != watch.revision
                        || this.saving.contains(&watch.id)
                    {
                        continue;
                    }
                    if state.text().is_none() {
                        this.observe_disk(watch.id, state, false, window, cx);
                    }
                    let revision = this.buffers[index].document.revision;
                    if let Some(request) = &mut this.closing {
                        request.checked_disk.insert(watch.id, revision);
                    }
                }
                this.advance_close(window, cx);
            });
        })
        .detach();
        true
    }

    pub(super) fn check_disk(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.disk_scanning || self.closing.is_some() {
            return;
        }
        let watches: Vec<_> = self
            .buffers
            .iter()
            .filter_map(|buffer| {
                let id = buffer.document.id;
                if self.saving.contains(&id) || self.reloading.contains(&id) {
                    return None;
                }
                Some(Watch {
                    id,
                    path: buffer.document.path.clone()?,
                    revision: buffer.document.revision,
                    limit: buffer
                        .document
                        .disk
                        .as_ref()
                        .map(DiskState::read_limit)
                        .unwrap_or(32 * 1024 * 1024),
                })
            })
            .collect();
        if watches.is_empty() {
            return;
        }
        self.disk_scanning = true;
        let task = cx
            .background_executor()
            .spawn(async move { watches.into_iter().map(Watch::read).collect::<Vec<_>>() });
        cx.spawn_in(window, async move |this, cx| {
            let results = task.await;
            _ = this.update_in(cx, |this, window, cx| {
                this.apply_disk_scan(results, window, cx);
            });
        })
        .detach();
    }

    fn apply_disk_scan(
        &mut self,
        results: Vec<(Watch, DiskState)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.disk_scanning = false;
        if self.closing.is_some() {
            return;
        }
        for (watch, state) in results {
            let Some(index) = self.index(watch.id) else {
                continue;
            };
            let doc = &self.buffers[index].document;
            if doc.path.as_ref() != Some(&watch.path)
                || doc.revision != watch.revision
                || self.saving.contains(&watch.id)
                || self.reloading.contains(&watch.id)
            {
                continue;
            }
            self.observe_disk(watch.id, state, true, window, cx);
        }
    }

    pub(super) fn observe_disk(
        &mut self,
        id: DocumentId,
        state: DiskState,
        auto_reload: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.index(id) else {
            return;
        };
        let unchanged = self.buffers[index].document.disk.as_ref() == Some(&state);
        if unchanged
            && self.buffers[index].external.is_none()
            && self.buffers[index].document.disk_unavailable == state.text().is_none()
        {
            return;
        }
        // Also invalidate reads started before a save conflict or missing-file
        // observation, even when the accepted byte baseline did not change.
        self.buffers[index].document.revision += 1;
        if unchanged {
            self.buffers[index].external = None;
            self.buffers[index].document.disk_unavailable = state.text().is_none();
        } else if let Some(text) = state.text() {
            let source = self.source(index, cx);
            if source == text || (auto_reload && !self.buffers[index].document.dirty(&source)) {
                self.install_disk_text(id, state, window, cx);
                return;
            }
            self.buffers[index].external = Some(state);
        } else {
            // A clean buffer may now be the only surviving readable copy.
            self.buffers[index].document.disk_unavailable = true;
            self.buffers[index].external = Some(state);
        }
        cx.notify();
    }

    fn install_disk_text(
        &mut self,
        id: DocumentId,
        state: DiskState,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(text) = state.text() else {
            return;
        };
        let Some(index) = self.index(id) else {
            return;
        };
        self.buffers[index].editor.update(cx, |editor, cx| {
            let old = editor.value().to_string();
            if old == text {
                return;
            }
            let selection = editor.selected_range();
            let reversed = editor.is_selection_reversed();
            let scroll = editor.scroll_offset();
            let mapped =
                remap_offset(&old, text, selection.start)..remap_offset(&old, text, selection.end);
            editor.set_selected_range_with_direction(selection, reversed, cx);
            editor.replace_text_in_range(Some(0..old.encode_utf16().count()), text, window, cx);
            editor.set_selected_range_with_direction(mapped, reversed, cx);
            editor.set_scroll_offset(scroll, cx);
        });
        self.buffers[index].document.accept_disk(state);
        self.buffers[index].external = None;
        cx.notify();
    }

    pub(super) fn keep_mine(&mut self, id: DocumentId, cx: &mut Context<Self>) {
        let Some(index) = self.index(id) else {
            return;
        };
        if self.saving.contains(&id) || self.reloading.contains(&id) || self.closing.is_some() {
            return;
        }
        if let Some(state) = self.buffers[index].external.take() {
            // Acknowledge exactly this version. Save must still re-check it.
            self.buffers[index].document.accept_disk(state);
            self.error = None;
            cx.notify();
        }
    }

    pub(super) fn reload_disk(
        &mut self,
        id: DocumentId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.index(id) else {
            return;
        };
        if self.saving.contains(&id) || self.reloading.contains(&id) || self.closing.is_some() {
            return;
        }
        let Some(path) = self.buffers[index].document.path.clone() else {
            return;
        };
        let source = self.source(index, cx);
        let revision = self.buffers[index].document.revision;
        self.reloading.insert(id);
        if self.buffers[index].document.dirty(&source) {
            let prompt = window.prompt(
                PromptLevel::Warning,
                "Reload from disk?",
                Some("Editor changes will be replaced. Reload can be undone."),
                &["Cancel", "Reload"],
                cx,
            );
            cx.spawn_in(window, async move |this, cx| {
                let answer = prompt.await;
                _ = this.update_in(cx, |this, window, cx| {
                    if matches!(answer, Ok(1)) {
                        this.read_for_reload(id, path, revision, source, window, cx);
                    } else {
                        this.reloading.remove(&id);
                        cx.notify();
                    }
                });
            })
            .detach();
        } else {
            self.read_for_reload(id, path, revision, source, window, cx);
        }
    }

    fn read_for_reload(
        &mut self,
        id: DocumentId,
        path: PathBuf,
        revision: u64,
        source: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let requested_path = path.clone();
        let limit = self
            .index(id)
            .and_then(|index| self.buffers[index].document.disk.as_ref())
            .map(DiskState::read_limit)
            .unwrap_or(32 * 1024 * 1024);
        let task = cx
            .background_executor()
            .spawn(async move { DiskState::read_limited(&path, limit) });
        cx.spawn_in(window, async move |this, cx| {
            let state = task.await;
            _ = this.update_in(cx, |this, window, cx| {
                this.reloading.remove(&id);
                let Some(index) = this.index(id) else {
                    return;
                };
                if this.buffers[index].document.path.as_ref() != Some(&requested_path)
                    || this.buffers[index].document.revision != revision
                    || this.source(index, cx) != source
                {
                    this.error = Some("Reload cancelled: editor changed while reading disk".into());
                } else if state.text().is_some() {
                    this.install_disk_text(id, state, window, cx);
                    this.error = None;
                } else {
                    this.observe_disk(id, state, false, window, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn compare_disk(&mut self, id: DocumentId, cx: &mut Context<Self>) {
        let Some(index) = self.index(id) else {
            return;
        };
        let Some(disk) = self.buffers[index]
            .external
            .as_ref()
            .and_then(DiskState::text)
            .map(str::to_owned)
        else {
            return;
        };
        let mine = self.source(index, cx);
        if let Some(handle) = self.buffers[index].comparison.take() {
            _ = handle.update(cx, |_, window, _| window.remove_window());
        }
        match crate::editor::comparison::open(self.buffers[index].document.name(), mine, disk, cx) {
            Ok(handle) => self.buffers[index].comparison = Some(handle),
            Err(error) => self.error = Some(format!("Could not open comparison: {error:#}")),
        }
        cx.notify();
    }

    pub(super) fn disk_banner(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let buffer = &self.buffers[self.active];
        let state = buffer.external.as_ref().or_else(|| {
            buffer
                .document
                .disk
                .as_ref()
                .filter(|state| state.text().is_none())
        })?;
        let pending = buffer.external.is_some();
        let message = match state {
            DiskState::Unavailable(reason) => format!("Cannot read file: {reason}"),
            _ => state.description().to_owned(),
        };
        let id = buffer.document.id;
        let disabled =
            self.saving.contains(&id) || self.reloading.contains(&id) || self.closing.is_some();
        Some(
            div()
                .id("external-change")
                .flex()
                .items_center()
                .gap_2()
                .px_2()
                .py_1()
                .text_xs()
                .border_b_1()
                .border_color(cx.theme().border)
                .child(div().flex_1().min_w_0().child(message))
                .when(pending, |row| {
                    row.child(
                        Button::new("external-compare")
                            .ghost()
                            .small()
                            .label("Compare")
                            .disabled(state.text().is_none() || disabled)
                            .on_click(cx.listener(move |this, _, _, cx| this.compare_disk(id, cx))),
                    )
                    .child(
                        Button::new("external-reload")
                            .ghost()
                            .small()
                            .label("Reload")
                            .disabled(state.text().is_none() || disabled)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.reload_disk(id, window, cx)
                            })),
                    )
                    .child(
                        Button::new("external-keep")
                            .ghost()
                            .small()
                            .label("Keep Mine")
                            .disabled(disabled)
                            .tooltip(
                                "Keep editor text; next Save may replace exactly this disk version",
                            )
                            .on_click(cx.listener(move |this, _, _, cx| this.keep_mine(id, cx))),
                    )
                })
                .when(!pending && matches!(state, DiskState::Missing), |row| {
                    row.child(
                        Button::new("external-recreate")
                            .ghost()
                            .small()
                            .label("Recreate")
                            .disabled(disabled)
                            .tooltip("Create file only if its path is still absent")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.save(id, false, window, cx)
                            })),
                    )
                })
                .when(state.text().is_none(), |row| {
                    row.child(
                        Button::new("external-save-as")
                            .ghost()
                            .small()
                            .label("Save As")
                            .disabled(disabled)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.save(id, true, window, cx)
                            })),
                    )
                })
                .into_any_element(),
        )
    }

    pub(super) fn checked_write(
        &mut self,
        request: WriteRequest,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let WriteRequest {
            id,
            path,
            source,
            expected,
            own_path,
        } = request;
        let target = path.clone();
        let saved_source = source.clone();
        let task = cx
            .background_executor()
            .spawn(async move { document::save_atomic(&target, &source, &expected) });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            _ = this.update_in(cx, |this, window, cx| {
                match result {
                    Ok(SaveOutcome::Written) => {
                        this.saving.remove(&id);
                        this.save_paths.remove(&id);
                        if let Some(index) = this.index(id) {
                            let document = &mut this.buffers[index].document;
                            document.did_save(path, saved_source);
                            if let Some(path) = document.script_path() {
                                crate::recent::record(path, cx);
                            }
                            this.buffers[index].external = None;
                            this.notify_preview_source(id, cx);
                        }
                        this.error = None;
                        if this.save_all.is_some() {
                            this.advance_save_all(window, cx);
                        } else {
                            this.advance_close(window, cx);
                        }
                    }
                    Ok(SaveOutcome::Conflict(state))
                        if this.save_all.is_none()
                            && !own_path
                            && !matches!(state, DiskState::Unavailable(_)) =>
                    {
                        this.confirm_replace(id, path, saved_source, state, window, cx);
                    }
                    Ok(SaveOutcome::Conflict(state)) => {
                        this.saving.remove(&id);
                        this.save_paths.remove(&id);
                        let batch = this.stop_save_flow();
                        if batch && let Some(index) = this.index(id) {
                            this.activate(index, window, cx);
                        }
                        if batch || !own_path {
                            let action = if batch { "Save All" } else { "Save" };
                            this.error = Some(format!(
                                "{action} stopped: {} — {}",
                                path.display(),
                                state.description()
                            ));
                        }
                        if own_path {
                            this.observe_disk(id, state, false, window, cx);
                        }
                    }
                    Err(error) => {
                        this.saving.remove(&id);
                        this.save_paths.remove(&id);
                        let action = if this.stop_save_flow() {
                            "Save All"
                        } else {
                            "Save"
                        };
                        this.error = Some(format!("{action} failed: {error:#}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn confirm_replace(
        &mut self,
        id: DocumentId,
        path: PathBuf,
        source: String,
        state: DiskState,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let prompt = window.prompt(
            PromptLevel::Warning,
            "Replace destination file?",
            Some(&format!(
                "{} already exists or changed. Replace only the version just observed?",
                path.display()
            )),
            &["Cancel", "Replace"],
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            let answer = prompt.await;
            _ = this.update_in(cx, |this, window, cx| {
                if matches!(answer, Ok(1)) && this.index(id).is_some() {
                    this.checked_write(
                        WriteRequest {
                            id,
                            path,
                            source,
                            expected: state,
                            own_path: false,
                        },
                        window,
                        cx,
                    );
                } else {
                    this.saving.remove(&id);
                    this.save_paths.remove(&id);
                    this.closing = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }
}
