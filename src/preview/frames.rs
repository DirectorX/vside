//! Frame request pipeline and acceptance of decoded CPU and native HDR frames.
use super::*;

impl Preview {
    pub(super) fn request_frame(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.closed || self.busy || self.loading {
            return;
        }
        let (Some(session), Some(info)) = (self.session.clone(), self.info()) else {
            return;
        };
        let info = info.clone();
        let output = info.index;
        let snapshot = self.session_source.clone();
        let mode = self.display_mode;
        let number = self.desired;
        let generation = self.generation;
        let overrides = self.current_color_overrides();
        let playback = self.playback_policy();
        // Keep the raster for layout and recovery, but don't rebuild it for
        // each frame when native HDR is already visible during playback.
        let native_only_dimensions = (self.playing
            && self.native.active()
            && self.presentation.is_some_and(|p| p.mode == mode))
        .then(|| self.pixels.as_ref().map(image::RgbaImage::dimensions))
        .flatten();
        let plan = self.native.frame_plan(mode, playback, window);
        let native_id = plan.as_ref().map(|p| p.id);
        self.busy = true;
        self.frame_task = Some(cx.spawn_in(window, async move |this, cx| {
            let (result, prepared) = if let Some(plan) = plan {
                match session
                    .source_frame_with_overrides(output, number, mode, overrides)
                    .await
                {
                    Ok(source) => {
                        let precision = source.precision.clone();
                        if native_only_dimensions == Some(precision.dimensions()) {
                            let prepared = cx
                                .background_executor()
                                .spawn(async move { plan.prepare(precision) })
                                .await;
                            match prepared {
                                Ok(Some(candidate)) => {
                                    (Ok(PreparedDisplay::Native(source)), Ok(Some(candidate)))
                                }
                                other => (
                                    cx.background_executor()
                                        .spawn(async move { ReadyFrame::from_source(source, mode) })
                                        .await
                                        .map(PreparedDisplay::Sdr),
                                    other,
                                ),
                            }
                        } else {
                            let (result, prepared) = preparation::parallel(
                                cx.background_executor(),
                                async move { ReadyFrame::from_source(source, mode) },
                                async move { plan.prepare(precision) },
                            )
                            .await;
                            (result.map(PreparedDisplay::Sdr), prepared)
                        }
                    }
                    Err(error) => (Err(error), Ok(None)),
                }
            } else {
                (
                    session
                        .frame_with_overrides(output, number, mode, overrides)
                        .await
                        .and_then(ReadyFrame::decode)
                        .map(PreparedDisplay::Sdr),
                    Ok(None),
                )
            };
            let mut result = Some(result);
            let (mut candidate, mut native_error) = match prepared {
                Ok(c) => (c, None),
                Err(e) => (None, Some(format!("{e:#}"))),
            };
            let mut waits = 0;
            loop {
                let mut recovery = None;
                let done = this
                    .update_in(cx, |this, window, cx| {
                        if this.generation != generation {
                            if let Some(id) = native_id {
                                this.native.cancel_frame(id);
                            }
                            return true;
                        }
                        if this.info().map(|info| info.index) != Some(output)
                            || this.desired != number
                            || this.display_mode != mode
                        {
                            if let Some(id) = native_id {
                                this.native.cancel_frame(id);
                            }
                            this.busy = false;
                            this.request_frame(window, cx);
                            return true;
                        }
                        if let Some(error) = native_error.take() {
                            if let Some(id) = native_id {
                                this.native.fail_frame(id, error);
                            }
                            candidate = None;
                        }
                        let mut progress = native_hdr::FrameProgress::Fallback;
                        if let Some(frame) = candidate.as_mut() {
                            let same_dimensions = result
                                .as_ref()
                                .and_then(|r| r.as_ref().ok())
                                .is_some_and(|r| {
                                    let dimensions = match r {
                                        PreparedDisplay::Sdr(frame) => frame.precision.dimensions(),
                                        PreparedDisplay::Native(frame) => {
                                            frame.precision.dimensions()
                                        }
                                    };
                                    this.pixels
                                        .as_ref()
                                        .is_some_and(|p| p.dimensions() == dimensions)
                                });
                            // Seeding mutates the surface and must not precede an
                            // await for the CPU fallback. Only seed with a raster ready.
                            let can_seed = matches!(result, Some(Ok(PreparedDisplay::Sdr(_))));
                            let advanced = this.native.progress_frame(
                                frame,
                                same_dimensions,
                                can_seed,
                                window,
                            );
                            match advanced {
                                Ok(native_hdr::FrameProgress::Wait) => {
                                    if waits < 500 {
                                        // No visible state changed. Completion is
                                        // polled below; repainting here can block
                                        // the foreground executor on GUI vsync.
                                        return false;
                                    }
                                    if let Some(id) = native_id {
                                        this.native.fail_frame(
                                            id,
                                            "Native drawable deadline exceeded".into(),
                                        );
                                    }
                                    candidate = None;
                                }
                                Ok(p) => progress = p,
                                Err(e) => {
                                    if let Some(id) = native_id {
                                        this.native.fail_frame(id, format!("{e:#}"));
                                    }
                                    candidate = None;
                                }
                            }
                        }
                        if progress != native_hdr::FrameProgress::Ready
                            && matches!(result, Some(Ok(PreparedDisplay::Native(_))))
                        {
                            if let Some(Ok(PreparedDisplay::Native(source))) = result.take() {
                                recovery = Some(source);
                            }
                            if let Some(id) = native_id {
                                this.native.cancel_frame(id);
                            }
                            candidate = None;
                            return false;
                        }
                        this.busy = false;
                        if let Some(result) = result.take() {
                            match result {
                                Ok(frame) => {
                                    if let Some(snapshot) = snapshot.clone() {
                                        match frame {
                                            PreparedDisplay::Sdr(frame) => this.accept_frame(
                                                snapshot,
                                                info.clone(),
                                                number,
                                                frame,
                                                window,
                                                cx,
                                            ),
                                            PreparedDisplay::Native(source) => {
                                                this.accept_native_frame(
                                                    snapshot,
                                                    info.clone(),
                                                    number,
                                                    source,
                                                    cx,
                                                );
                                            }
                                        }
                                        if matches!(
                                            progress,
                                            native_hdr::FrameProgress::Ready
                                                | native_hdr::FrameProgress::Seed
                                        ) {
                                            if let (Some(candidate), Some(source)) =
                                                (candidate.take(), this.precision.as_ref())
                                                && let Err(e) = this
                                                    .native
                                                    .commit_frame(candidate, source, progress)
                                                && let Some(id) = native_id
                                            {
                                                this.native.fail_frame(id, format!("{e:#}"));
                                            }
                                        } else if let Some(id) = native_id {
                                            this.native.cancel_frame(id);
                                        }
                                        if !this.refresh_failed {
                                            this.error = None;
                                            this.script_error_line = None;
                                        }
                                    } else if let Some(id) = native_id {
                                        this.native.cancel_frame(id);
                                    }
                                }
                                Err(error) => {
                                    if let Some(id) = native_id {
                                        this.native.cancel_frame(id);
                                    }
                                    this.error = Some(format!("{error:#}"));
                                    this.update_script_error_location(&error);
                                    this.dovi_playback = false;
                                    this.stop();
                                }
                            }
                        }
                        if this.playback_due {
                            this.advance_playback(window, cx);
                        }
                        cx.notify();
                        true
                    })
                    .unwrap_or(true);
                if done {
                    break;
                }
                if let Some(source) = recovery {
                    result = Some(
                        cx.background_executor()
                            .spawn(async move { ReadyFrame::from_source(source, mode) })
                            .await
                            .map(PreparedDisplay::Sdr),
                    );
                    // Re-check the request after conversion before accepting pixels.
                    continue;
                }
                waits += 1;
                cx.background_executor()
                    .timer(Duration::from_millis(1))
                    .await;
            }
        }));
    }

    pub(super) fn accept_native_frame(
        &mut self,
        snapshot: Arc<ScriptSnapshot>,
        mut info: OutputInfo,
        number: usize,
        source: crate::services::vapoursynth::SourceFrame,
        cx: &mut Context<Self>,
    ) {
        info.width = source.width as usize;
        info.height = source.height as usize;
        self.crop_alignment = source.crop_alignment;
        self.raw_properties = source.properties;
        self.precision = Some(source.precision);
        self.native_fallback_dirty = true;
        self.native.source_changed(self.precision.as_ref());
        self.shown = Some(number);
        self.displayed = Some(FrameOrigin { snapshot, info });
        cx.notify();
    }

    pub(super) fn restore_native_fallback(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.native_fallback_dirty
            || self.native.active()
            || self.native_fallback_task.is_some()
        {
            return;
        }
        let Some(source) = self.precision.clone() else {
            return;
        };
        let mode = self.display_mode;
        let generation = self.generation;
        let precision = source.clone();
        let work = cx.background_executor().spawn(async move {
            let displayed = present(&precision, mode, DisplayTarget::platform())?;
            let (width, height) = precision.dimensions();
            let pixels = image::RgbaImage::from_raw(width, height, displayed.rgba)
                .context("Invalid SDR recovery pixel buffer")?;
            anyhow::Ok((displayed.presentation, pixels))
        });
        self.native_fallback_task = Some(cx.spawn_in(window, async move |this, cx| {
            let result = work.await;
            _ = this.update_in(cx, |this, window, cx| {
                this.native_fallback_task = None;
                if this.closed
                    || !this.native_fallback_dirty
                    || this.native.active()
                    || this.generation != generation
                    || this.display_mode != mode
                    || !this
                        .precision
                        .as_ref()
                        .is_some_and(|p| Arc::ptr_eq(p, &source))
                {
                    // Repaint so a newer dirty source can schedule its own recovery.
                    cx.notify();
                    return;
                }
                if let Ok((presentation, pixels)) = result {
                    this.native_fallback_dirty = false;
                    this.presentation = Some(presentation);
                    this.accept_pixels(pixels, window, cx);
                    cx.notify();
                }
            });
        }));
    }

    pub(super) fn accept_frame(
        &mut self,
        snapshot: Arc<ScriptSnapshot>,
        mut info: OutputInfo,
        number: usize,
        frame: ReadyFrame,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .displayed
            .as_ref()
            .is_some_and(|shown| shown.info.index != info.index)
        {
            self.crop = None;
        }
        if frame.precision.dovi_reconstructed() {
            self.color_overrides.remove(&info.index);
        }
        info.width = frame.pixels.width() as usize;
        info.height = frame.pixels.height() as usize;
        self.crop_alignment = frame.alignment;
        self.native_fallback_dirty = false;
        self.accept_pixels(frame.pixels, window, cx);
        self.raw_properties = frame.properties;
        self.precision = Some(frame.precision);
        self.presentation = Some(frame.presentation);
        self.sync_auto_native(cx);
        self.native.source_changed(self.precision.as_ref());
        self.shown = Some(number);
        self.displayed = Some(FrameOrigin { snapshot, info });
    }

    pub(super) fn accept_pixels(
        &mut self,
        pixels: image::RgbaImage,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.crop.map(|r| (r.frame_width, r.frame_height)) != Some(pixels.dimensions()) {
            self.crop = crop::Rect::full(pixels.width(), pixels.height());
            self.sync_crop_controls(window, cx);
        }
        self.pixels = Some(pixels);
        self.rebuild_image(window);
    }

    pub(super) fn rebuild_image(&mut self, window: &mut Window) {
        let next = self.pixels.as_ref().map(|pixels| {
            if self.crop_enabled
                && let Some(rect) = self.crop
            {
                render_crop_image(pixels, rect)
            } else {
                render_image(pixels)
            }
        });
        if let Some(previous) = std::mem::replace(&mut self.image, next) {
            // RenderImage's Rust lifetime does not retire its sprite-atlas tile.
            // Use GPUI's stock cache-eviction API on every frame/crop replacement.
            _ = window.drop_image(previous);
        }
    }
}
