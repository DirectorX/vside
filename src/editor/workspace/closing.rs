//! Closing tabs and windows: unsaved-change prompts, then teardown of previews.
use super::*;

impl Workspace {
    pub fn close_document(
        &mut self,
        _: &CloseDocument,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if crate::about::close_if_active() {
            return;
        }
        self.request_close(CloseGoal::Tab(self.current_id()), window, cx);
    }

    pub fn request_close(&mut self, goal: CloseGoal, window: &mut Window, cx: &mut Context<Self>) {
        if self.closing.is_some() {
            return;
        }
        if self.save_all.is_some() || !self.saving.is_empty() || !self.reloading.is_empty() {
            self.error = Some("Wait for saving or reloading to finish before closing".into());
            cx.notify();
            return;
        }
        self.close_serial += 1;
        self.closing = Some(CloseRequest {
            serial: self.close_serial,
            goal,
            discarded: HashMap::new(),
            checked_disk: HashMap::new(),
        });
        self.advance_close(window, cx);
    }

    pub(super) fn advance_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.recovery_finishing || self.opening || self.restoring {
            return;
        }
        if !self.saving.is_empty() || !self.reloading.is_empty() {
            return;
        }
        if self.check_clean_before_close(window, cx) {
            return;
        }
        let Some(request) = &self.closing else {
            return;
        };
        let goal = request.goal;
        let serial = request.serial;
        let next = self
            .buffers
            .iter()
            .enumerate()
            .find(|(index, buffer)| {
                let relevant = match goal {
                    CloseGoal::Tab(id) => buffer.document.id == id,
                    _ => true,
                };
                let source = self.source(*index, cx);
                relevant
                    && buffer.document.dirty(&source)
                    && request.discarded.get(&buffer.document.id) != Some(&source)
            })
            .map(|(_, buffer)| buffer.document.id);
        if let Some(id) = next {
            let index = self.index(id).unwrap();
            let source = self.source(index, cx);
            let prompt = window.prompt(
                PromptLevel::Warning,
                &format!("Save changes to {}?", self.buffers[index].document.name()),
                Some("Unsaved changes will be lost if you discard them."),
                &["Save", "Cancel", "Discard"],
                cx,
            );
            cx.spawn_in(window, async move |this, cx| {
                let answer = prompt.await;
                _ = this.update_in(cx, |this, window, cx| {
                    if this
                        .closing
                        .as_ref()
                        .is_none_or(|request| request.serial != serial)
                    {
                        return;
                    }
                    match answer {
                        Ok(0) => this.save(id, false, window, cx),
                        Ok(2) => {
                            if let Some(request) = &mut this.closing {
                                request.discarded.insert(id, source);
                            }
                            this.advance_close(window, cx);
                        }
                        _ => this.closing = None,
                    }
                    cx.notify();
                });
            })
            .detach();
            return;
        }
        if self.finish_recovery_before_close(goal, serial, window, cx) {
            return;
        }
        self.complete_close(goal, window, cx);
    }

    pub(super) fn complete_close(
        &mut self,
        goal: CloseGoal,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !matches!(goal, CloseGoal::Tab(_)) || self.buffers.len() == 1 {
            self._recovery_poll = None;
        }
        self.closing = None;
        match goal {
            CloseGoal::Tab(id) => {
                if let Some(index) = self.index(id) {
                    self.remember_closed_tab(index, cx);
                    if let Some((handle, _)) = &self.buffers[index].preview {
                        _ = handle.update(cx, |_, window, _| window.remove_window());
                    }
                    if let Some(handle) = self.buffers[index].comparison {
                        _ = handle.update(cx, |_, window, _| window.remove_window());
                    }
                    self.buffers.remove(index);
                    if self.buffers.is_empty() {
                        window.remove_window();
                        return;
                    } else {
                        let active = if index < self.active {
                            self.active - 1
                        } else {
                            self.active.min(self.buffers.len() - 1)
                        };
                        self.activate(active, window, cx);
                    }
                }
            }
            CloseGoal::Window => {
                self.close_previews(cx);
                window.remove_window();
            }
            CloseGoal::Quit => cx.quit(),
        }
        cx.notify();
    }

    pub(super) fn close_previews(&self, cx: &mut App) {
        for buffer in &self.buffers {
            if let Some(handle) = buffer.comparison {
                _ = handle.update(cx, |_, window, _| window.remove_window());
            }
            if let Some((handle, _)) = &buffer.preview {
                _ = handle.update(cx, |_, window, _| window.remove_window());
            }
        }
    }
}
