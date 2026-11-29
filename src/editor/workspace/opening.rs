//! Serialized background opens keep request order without blocking UI dispatch.
use super::*;

pub(super) struct Request {
    path: PathBuf,
    reopen: Option<closed_tabs::ClosedTab>,
}

impl Workspace {
    pub(super) fn queue_open(&mut self, path: PathBuf, reopen: Option<closed_tabs::ClosedTab>) {
        let path = if path.is_absolute() {
            path
        } else {
            self.directory.join(path)
        };
        self.open_queue.push_back(Request { path, reopen });
    }

    pub(super) fn start_open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.opening || self.restoring {
            return;
        }
        let Some(Request { path, reopen }) = self.open_queue.pop_front() else {
            self.advance_close(window, cx);
            return;
        };
        self.opening = true;
        let requested = path.clone();
        let known: HashSet<_> = self
            .buffers
            .iter()
            .filter_map(|buffer| buffer.document.path.clone())
            .chain(self.save_paths.values().cloned())
            .collect();
        let task = cx.background_executor().spawn(async move {
            let path = path.canonicalize()?;
            // Activating an existing buffer must not depend on its disk contents
            // still being readable or valid UTF-8.
            let source = if known.contains(&path) {
                None
            } else {
                Some(document::read_source(&path)?)
            };
            anyhow::Ok((path, source))
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            _ = this.update_in(cx, |this, window, cx| {
                this.opening = false;
                match result {
                    Ok((path, source)) => {
                        if let Some(index) = this.buffers.iter().position(|buffer| {
                            buffer.document.path.as_ref() == Some(&path)
                                || this.save_paths.get(&buffer.document.id) == Some(&path)
                        }) {
                            this.activate(index, window, cx);
                            crate::recent::record(&path, cx);
                        } else if let Some(source) = source {
                            this.open_loaded_script(path, source, window, cx);
                            if let Some(tab) = reopen {
                                this.restore_closed_tab(tab, cx);
                            }
                        } else {
                            // Save As may have moved the known buffer while we
                            // canonicalized its old name. Read it on the next pass.
                            this.open_queue.push_front(Request { path, reopen });
                        }
                    }
                    Err(error) => this.error = Some(format!("{}: {error:#}", requested.display())),
                }
                this.start_open(window, cx);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}
