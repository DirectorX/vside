//! Script reload lifecycle, refresh errors and display-mode changes that re-evaluate.
use super::*;

impl Preview {
    pub fn reload(
        &mut self,
        snapshot: ScriptSnapshot,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.closed {
            return;
        }
        let snapshot = Arc::new(snapshot);
        let generation = self.begin_reload(snapshot.clone(), cx);
        let preferred = self.info().map(|info| info.index);
        let desired = self.desired;
        let mode = self.display_mode;
        let overrides = self.color_overrides.clone();
        let previous_outputs = self.outputs.clone();
        let approximate_dovi = crate::settings::Preferences::current(cx).approximate_dovi;
        self.focus.focus(window, cx);
        self.load_task = Some(cx.spawn_in(window, async move |this, cx| {
            let result = async {
                let (session, outputs) =
                    RuntimeSession::open((*snapshot).clone(), approximate_dovi).await?;
                let output = outputs
                    .iter()
                    .position(|info| Some(info.index) == preferred)
                    .unwrap_or(0);
                let info = outputs.get(output).context("Script has no video outputs")?;
                let number = desired.min(info.frames.saturating_sub(1));
                let frame = session
                    .frame_with_overrides(
                        info.index,
                        number,
                        mode,
                        overrides
                            .get(&info.index)
                            .filter(|_| previous_outputs.iter().any(|previous| previous == info))
                            .copied()
                            .unwrap_or_default(),
                    )
                    .await
                    .and_then(ReadyFrame::decode);
                anyhow::Ok(LoadedPreview {
                    session,
                    outputs,
                    output,
                    number,
                    frame,
                    snapshot,
                })
            }
            .await;
            _ = this.update_in(cx, |this, window, cx| {
                this.finish_reload(generation, result, window, cx)
            });
        }));
    }

    pub(super) fn begin_reload(
        &mut self,
        snapshot: Arc<ScriptSnapshot>,
        cx: &mut Context<Self>,
    ) -> u64 {
        self.native.cancel_pending_frames();
        self.stop();
        self.generation += 1;
        self.load_task = None;
        self.frame_task = None;
        self.loading = true;
        self.session_current = false;
        self.busy = false;
        self.dovi_playback = false;
        self.error = None;
        self.script_error_line = None;
        self.refresh_failed = false;
        self.set_owner_source(snapshot, cx);
        cx.notify();
        self.generation
    }

    pub(super) fn finish_reload(
        &mut self,
        generation: u64,
        result: anyhow::Result<LoadedPreview>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.generation != generation {
            return;
        }
        self.loading = false;
        match result {
            Ok(loaded) => {
                if self.owner_source.as_ref() == Some(&loaded.snapshot)
                    && let Some(facts) = loaded.session.completion.clone()
                {
                    cx.emit(PreviewCompletionReady {
                        snapshot: loaded.snapshot.clone(),
                        facts,
                    });
                }
                self.session = Some(loaded.session);
                self.session_current = true;
                self.color_overrides.retain(|index, _| {
                    loaded.outputs.iter().any(|next| {
                        next.index == *index && self.outputs.iter().any(|previous| previous == next)
                    })
                });
                self.outputs = loaded.outputs;
                self.output = loaded.output;
                self.desired = loaded.number;
                self.session_source = Some(loaded.snapshot.clone());
                match loaded.frame {
                    Ok(frame) => {
                        self.crop = None;
                        self.crop_enabled = false;
                        let info = self.outputs[self.output].clone();
                        self.accept_frame(loaded.snapshot, info, loaded.number, frame, window, cx);
                        self.refresh_failed = false;
                        self.error = None;
                    }
                    Err(error) => {
                        // Keep successful evaluation/output discovery for metadata
                        // correction without re-running the script. Last-good
                        // displayed pixels and their snapshot ownership stay intact.
                        self.refresh_failed = true;
                        self.set_refresh_error(format!("{error:#}"));
                        self.update_script_error_location(&error);
                    }
                }
                self.sync_timeline(window, cx);
            }
            Err(error) => {
                self.session_current = false;
                self.refresh_failed = true;
                self.set_refresh_error(format!("{error:#}"));
                self.update_script_error_location(&error);
            }
        }
        cx.notify();
    }

    pub fn source_changed(&mut self, snapshot: ScriptSnapshot, cx: &mut Context<Self>) {
        self.set_owner_source(Arc::new(snapshot), cx);
    }

    fn set_owner_source(&mut self, snapshot: Arc<ScriptSnapshot>, cx: &mut Context<Self>) {
        if self.owner_source.as_ref() == Some(&snapshot) {
            return;
        }
        self.name = snapshot
            .path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        self.color_overrides.clear();
        self.session_current = false;
        self.owner_source = Some(snapshot);
        self.script_error_line = None;
        if self.is_stale() {
            self.stop();
            self.dovi_playback = false;
        }
        cx.notify();
    }

    pub fn reject_refresh(&mut self, error: String, cx: &mut Context<Self>) {
        self.session_current = false;
        self.dovi_playback = false;
        self.native.cancel_pending_frames();
        self.stop();
        self.generation += 1;
        self.load_task = None;
        self.loading = false;
        self.busy = false;
        self.refresh_failed = true;
        self.set_refresh_error(error);
        cx.notify();
    }

    pub(super) fn update_script_error_location(&mut self, error: &anyhow::Error) {
        self.script_error_line = error
            .downcast_ref::<crate::services::vapoursynth::ScriptErrorLocation>()
            .filter(|location| self.owner_source.as_deref() == Some(&location.snapshot))
            .map(|location| location.line);
    }

    fn set_refresh_error(&mut self, error: String) {
        self.script_error_line = None;
        self.error_details_open = false;
        self.error = Some(error);
    }

    pub(super) fn reload_display_mode(
        &mut self,
        mode: DisplayMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.loading || self.busy {
            return;
        }
        let Some(snapshot) = self.owner_source.clone() else {
            return;
        };
        // Legacy forced-mode transitions clear staged HDR requests. Auto
        // derives its request from the newly adopted frame and user preference.
        if self.display_mode != mode
            && (self.display_mode == DisplayMode::DoviCore || mode == DisplayMode::DoviCore)
            && self.native.requested()
        {
            self.native.toggle(cx);
        }
        self.display_mode = mode;
        // Explicit refresh of current owner snapshot, including unsaved edits.
        // Never reconstruct from, or reinterpret, a prior RGBS/linear raster.
        self.reload((*snapshot).clone(), window, cx);
    }
    pub(super) fn change_dovi_mode(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_change_dovi_mode() {
            return;
        }
        let mode = if self.display_mode == DisplayMode::DoviCore {
            DisplayMode::Auto
        } else {
            DisplayMode::DoviCore
        };
        self.reload_display_mode(mode, window, cx);
    }
    pub(super) fn change_display_mode(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.display_mode == DisplayMode::DoviCore
            || self
                .precision
                .as_ref()
                .is_some_and(|p| p.dovi_reconstructed())
        {
            self.reload_display_mode(DisplayMode::Auto, window, cx);
            return;
        }
        if self.loading || self.busy {
            return;
        }
        let (Some(precision), Some((snapshot, info)), Some(number)) = (
            self.precision.clone(),
            self.displayed
                .as_ref()
                .map(|origin| (origin.snapshot.clone(), origin.info.clone())),
            self.shown,
        ) else {
            return;
        };
        self.stop();
        self.display_mode = match self.display_mode {
            DisplayMode::Auto => DisplayMode::Diagnostic,
            DisplayMode::Diagnostic | DisplayMode::DoviCore => DisplayMode::Auto,
        };
        self.native.cancel_pending_frames();
        self.generation += 1;
        let generation = self.generation;
        let mode = self.display_mode;
        let output = info.index;
        let alignment = self.crop_alignment;
        let properties = self.raw_properties.clone();
        self.busy = true;
        let task = cx.background_executor().spawn(async move {
            let displayed = present(&precision, mode, DisplayTarget::platform())?;
            let (width, height) = precision.dimensions();
            let pixels = image::RgbaImage::from_raw(width, height, displayed.rgba)
                .context("Invalid display pixel buffer")?;
            anyhow::Ok(ReadyFrame {
                pixels,
                precision,
                presentation: displayed.presentation,
                alignment,
                properties,
            })
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            _ = this.update_in(cx, |this, window, cx| {
                if this.generation != generation {
                    return;
                }
                this.busy = false;
                match result {
                    Ok(frame) => {
                        this.accept_frame(snapshot, info, number, frame, window, cx);
                        if !this.refresh_failed {
                            this.error = None;
                            this.script_error_line = None;
                        }
                        if this.info().map(|info| info.index) != Some(output)
                            || this.desired != number
                        {
                            this.request_frame(window, cx);
                        }
                    }
                    Err(error) => {
                        this.error = Some(format!("Display transform failed: {error:#}"));
                        this.script_error_line = None;
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}
