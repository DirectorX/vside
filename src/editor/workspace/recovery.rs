use super::*;
use crate::editor::recovery::{Recovery, Snapshot, Tab};

impl Workspace {
    fn session_tab(&self, index: usize, cx: &App) -> Tab {
        let buffer = &self.buffers[index];
        let editor = buffer.editor.read(cx);
        let scroll = editor.scroll_offset();
        Tab {
            path: buffer.document.path.clone(),
            alias: buffer.document.alias.clone(),
            untitled: buffer.document.untitled,
            source: Some(editor.value().to_string()),
            saved: buffer.document.saved_source.clone(),
            disk: buffer.document.disk.clone(),
            unavailable: buffer.document.disk_unavailable,
            selection: editor.selected_range(),
            reversed: editor.is_selection_reversed(),
            scroll: [f32::from(scroll.x), f32::from(scroll.y)],
        }
    }

    fn session_snapshot(&self, cx: &App) -> Snapshot {
        let mut snapshot = Snapshot::default();
        for (index, buffer) in self.buffers.iter().enumerate() {
            if buffer.initial_placeholder && !self.dirty(index, cx) {
                continue;
            }
            if index == self.active {
                snapshot.active = snapshot.tabs.len();
            }
            snapshot.tabs.push(self.session_tab(index, cx));
        }
        snapshot
    }

    fn session_after_close(&self, goal: CloseGoal, cx: &App) -> Snapshot {
        if matches!(goal, CloseGoal::Window) {
            return Snapshot::default();
        }
        let mut snapshot = Snapshot::default();
        let mut before_active = 0;
        for (index, buffer) in self.buffers.iter().enumerate() {
            if matches!(goal, CloseGoal::Tab(id) if id == buffer.document.id)
                || (buffer.initial_placeholder && !self.dirty(index, cx))
            {
                continue;
            }
            let mut tab = self.session_tab(index, cx);
            if matches!(goal, CloseGoal::Quit) {
                if tab.path.is_some() {
                    // A normal Quit remembers filenames, never discarded text.
                    tab.source = None;
                    tab.saved.clear();
                    tab.disk = None;
                    tab.unavailable = false;
                } else if self
                    .closing
                    .as_ref()
                    .is_some_and(|request| request.discarded.contains_key(&buffer.document.id))
                {
                    continue;
                }
            }
            if index < self.active {
                before_active += 1;
            }
            snapshot.tabs.push(tab);
        }
        snapshot.active = before_active.min(snapshot.tabs.len().saturating_sub(1));
        snapshot
    }

    pub(super) fn restore_session(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let pending = if cx.try_global::<Recovery>().is_some() {
            cx.global_mut::<Recovery>().pending.take()
        } else {
            None
        };
        let Some(snapshot) = pending else {
            return;
        };
        if snapshot.tabs.is_empty() {
            return;
        }
        if snapshot.tabs.iter().all(|tab| tab.source.is_some()) {
            let (active, tabs) = load_session(snapshot);
            self.install_session(active, tabs, window, cx);
            return;
        }
        self.restoring = true;
        let task = cx
            .background_executor()
            .spawn(async move { load_session(snapshot) });
        cx.spawn_in(window, async move |this, cx| {
            let (active, tabs) = task.await;
            _ = this.update_in(cx, |this, window, cx| {
                this.install_session(active, tabs, window, cx);
                this.restoring = false;
                this.start_open(window, cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn install_session(
        &mut self,
        requested_active: usize,
        tabs: Vec<(Tab, anyhow::Result<String>)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A user can type or create tabs while the disk read is pending. Never
        // replace that work with the restored session.
        if self.buffers.len() == 1
            && self.buffers[0].initial_placeholder
            && self.buffers[0].document.path.is_none()
            && self.buffers[0].preview.is_none()
            && !self.dirty(0, cx)
            && self.saving.is_empty()
        {
            self.buffers.clear();
            self.active = 0;
            self.untitled = 0;
        }
        // Do not scan partially reconstructed documents with temporary baselines.
        self.disk_scanning = true;
        let mut active = self.active;
        let mut failures = Vec::new();
        for (index, (tab, source)) in tabs.into_iter().enumerate() {
            let reference = tab.source.is_none();
            let source = match source {
                Ok(source) => source,
                Err(error) => {
                    failures.push(format!(
                        "{}: {error:#}",
                        tab.path.as_ref().unwrap().display()
                    ));
                    continue;
                }
            };
            self.add_buffer(tab.path, source.clone(), window, cx);
            let buffer = self.buffers.last_mut().unwrap();
            buffer.document.alias = tab.alias;
            buffer.initial_placeholder = false;
            buffer.document.untitled = tab.untitled;
            self.untitled = self.untitled.max(tab.untitled);
            if !reference {
                buffer.document.saved_source = tab.saved;
                buffer.document.disk = tab.disk;
                buffer.document.disk_unavailable = tab.unavailable;
                buffer.document.revision += 1;
            }
            let boundary = |offset: usize| {
                let mut offset = offset.min(source.len());
                while !source.is_char_boundary(offset) {
                    offset -= 1;
                }
                offset
            };
            buffer.editor.update(cx, |editor, cx| {
                editor.set_selected_range_with_direction(
                    boundary(tab.selection.start)..boundary(tab.selection.end),
                    tab.reversed,
                    cx,
                );
                editor.set_scroll_offset(point(px(tab.scroll[0]), px(tab.scroll[1])), cx);
            });
            if index <= requested_active {
                active = self.buffers.len() - 1;
            }
        }
        if self.buffers.is_empty() {
            self.add_buffer(None, STARTER.into(), window, cx);
        }
        self.disk_scanning = false;
        self.activate(active, window, cx);
        if !failures.is_empty() {
            self.error = Some(format!("Could not reopen: {}", failures.join("; ")));
        }
    }

    pub(super) fn start_recovery_monitor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.recovery_store.is_none() {
            return;
        }
        self._recovery_poll = Some(cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                if this
                    .update_in(cx, |this, window, cx| this.checkpoint_session(window, cx))
                    .is_err()
                {
                    break;
                }
            }
        }));
    }

    fn checkpoint_session(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.recovery_busy
            || self.recovery_finishing
            || self.closing.is_some()
            || self.restoring
            || self.opening
        {
            return;
        }
        let Some(store) = self.recovery_store.clone() else {
            return;
        };
        let snapshot = self.session_snapshot(cx);
        if self.recovery_last.as_ref() == Some(&snapshot) {
            return;
        }
        self.recovery_last = Some(snapshot.clone());
        self.recovery_busy = true;
        let generation = store.reserve();
        let task = cx
            .background_executor()
            .spawn(async move { store.publish(generation, &snapshot) });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            _ = this.update_in(cx, |this, _, cx| {
                this.recovery_busy = false;
                if let Err(error) = result {
                    this.recovery_last = None; // Retry on the next tick.
                    this.error = Some(format!(
                        "Session recovery failed: {error}. Save scripts to disk."
                    ));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn finish_recovery_before_close(
        &mut self,
        goal: CloseGoal,
        serial: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(store) = self.recovery_store.clone() else {
            return false;
        };
        let live = self.session_snapshot(cx);
        let snapshot = self.session_after_close(goal, cx);
        self.recovery_finishing = true;
        // The close snapshot differs from the live one. A cancelled or superseded
        // close must publish live data again, even when no text changed.
        self.recovery_last = None;
        let generation = store.reserve();
        let task = cx
            .background_executor()
            .spawn(async move { store.publish(generation, &snapshot) });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            _ = this.update_in(cx, |this, window, cx| {
                this.recovery_finishing = false;
                this.recovery_last = None;
                if this
                    .closing
                    .as_ref()
                    .is_none_or(|request| request.serial != serial)
                {
                    this.advance_close(window, cx);
                    return;
                }
                match result {
                    Err(error) => {
                        this.closing = None;
                        this.recovery_last = None;
                        this.error = Some(format!(
                            "Close cancelled: session recovery could not be updated: {error}"
                        ));
                        cx.notify();
                    }
                    Ok(())
                        if this.session_snapshot(cx) != live
                            || !this.saving.is_empty()
                            || !this.reloading.is_empty()
                            || this.opening
                            || this.restoring =>
                    {
                        // Typing while the durable close checkpoint was being
                        // written must run through Save/Cancel/Discard again.
                        this.recovery_last = None;
                        this.advance_close(window, cx);
                    }
                    Ok(()) => {
                        this.recovery_last = None;
                        this.complete_close(goal, window, cx);
                    }
                }
            });
        })
        .detach();
        true
    }
}

// Only reference tabs touch disk; crash snapshots already contain their text.
fn load_session(snapshot: Snapshot) -> (usize, Vec<(Tab, anyhow::Result<String>)>) {
    let tabs = snapshot
        .tabs
        .into_iter()
        .map(|tab| {
            let source = match &tab.source {
                Some(source) => Ok(source.clone()),
                None => tab
                    .path
                    .as_deref()
                    .ok_or_else(|| anyhow::anyhow!("Session reference has no path"))
                    .and_then(document::read_source),
            };
            (tab, source)
        })
        .collect();
    (snapshot.active, tabs)
}

#[cfg(test)]
mod tests;
