//! Still/streaming HDR controller. Worker jobs never capture native windows.
use super::{
    geometry::{Geometry, Rect},
    policy::{Gate, Ticket},
};
#[cfg(target_os = "linux")]
use super::{
    linux_surface::Surface,
    wgpu_renderer::{PreparedTexture, Renderer},
};
#[cfg(target_os = "macos")]
use super::{
    metal::{PreparedTexture, Renderer},
    surface::Surface,
};
use crate::video::{DisplayMode, HdrTransform, VideoFrame};
use gpui_kit::*;
use std::{
    cell::RefCell,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

pub(crate) struct FramePlan {
    pub id: u64,
    epoch: u64,
    mode: DisplayMode,
    headroom: f64,
    renderer: Option<Arc<Renderer>>,
    slot: Arc<AtomicBool>,
}
struct PreparationSlot(Arc<AtomicBool>);
impl PreparationSlot {
    fn acquire(slot: Arc<AtomicBool>) -> Option<Self> {
        if slot
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            Some(Self(slot))
        } else {
            None
        }
    }
}
impl Drop for PreparationSlot {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}
pub(crate) struct FrameCandidate {
    id: u64,
    epoch: u64,
    mode: DisplayMode,
    headroom: f64,
    source: usize,
    renderer: Arc<Renderer>,
    texture: PreparedTexture,
}
impl FramePlan {
    pub(crate) fn prepare(self, source: Arc<VideoFrame>) -> anyhow::Result<Option<FrameCandidate>> {
        if HdrTransform::for_mode(&source, self.mode, self.headroom).is_err() {
            return Ok(None);
        }
        // Shared across generations: refresh cannot accumulate GPU workers
        // while an older, non-cancellable driver call has not returned.
        let Some(_slot) = PreparationSlot::acquire(self.slot) else {
            return Ok(None);
        };
        let renderer = match self.renderer {
            Some(r) => r,
            None => Arc::new(Renderer::new()?),
        };
        let texture = renderer.prepare_texture(&source, self.mode, self.headroom)?;
        Ok(Some(FrameCandidate {
            id: self.id,
            epoch: self.epoch,
            mode: self.mode,
            headroom: self.headroom,
            source: Arc::as_ptr(&source) as usize,
            renderer,
            texture,
        }))
    }
}

/// First line of the native HDR notice. Only the frame itself can say what was
/// applied, never the requested mode.
pub(crate) fn active_label(source: Option<&VideoFrame>) -> String {
    let fidelity = source.and_then(|frame| frame.dovi_fidelity());
    let label = fidelity.map_or("HDR", |f| f.badge(true));
    match fidelity.and_then(|f| f.warning()) {
        Some(warning) => format!("{label}\n{warning}\nDisplay"),
        None => label.into(),
    }
}

#[derive(Default)]
struct State {
    requested: bool,
    mode: DisplayMode,
    mode_epoch: u64,
    frame_serial: u64,
    frame_slot: Arc<AtomicBool>,
    changing: Option<u64>,
    blocked: Option<String>,
    gate: Gate,
    pending: bool,
    prepared: Option<Ticket>,
    failed: Option<Ticket>,
    headroom: f64,
    visible_headroom: f64,
    renderer: Option<Arc<Renderer>>,
    surface: Option<Surface>,
    source: Option<Arc<VideoFrame>>,
    reason: String,
}
fn render_headroom(current: f64) -> f64 {
    let current = current.clamp(1., 64.);
    #[cfg(target_os = "linux")]
    // Wayland reports a stable integer peak; EDR quantization would just
    // lower the target (e.g. 300 nits becomes 298.16 nits).
    return current;
    #[cfg(target_os = "macos")]
    return (current * 32.).floor() / 32.;
}

impl State {
    fn output_headroom(&self, window: &Window) -> Option<crate::video::DisplayHeadroom> {
        #[cfg(target_os = "linux")]
        return super::headroom(
            window,
            self.surface.as_ref().and_then(Surface::output_luminance),
        );
        #[cfg(target_os = "macos")]
        super::headroom(window)
    }

    fn set_mode(&mut self, mode: DisplayMode) {
        if self.mode == mode {
            return;
        }
        self.mode = mode;
        self.mode_epoch = self.mode_epoch.wrapping_add(1);
        self.changing = None;
        self.gate.observe(None, false);
        if let Some(surface) = self.surface.as_mut() {
            surface.cancel_stage();
        }
        self.suspend_surface();
    }
    fn suspend_surface(&mut self) {
        #[cfg(target_os = "macos")]
        if let Some(surface) = self.surface.as_ref() {
            surface.set_edr_requested(false);
        }
        // Release the Wayland swapchain when the opaque SDR canvas takes over.
        #[cfg(target_os = "linux")]
        if self.surface.take().is_some() {
            self.prepared = None;
        }
    }
    fn close(&mut self) {
        self.requested = false;
        self.mode_epoch = self.mode_epoch.wrapping_add(1);
        self.changing = None;
        self.gate.observe(None, false);
        self.source = None;
        if let Some(mut surface) = self.surface.take() {
            surface.detach();
        }
        self.renderer = None;
    }
}

#[derive(Default)]
pub(crate) struct Controller {
    state: Rc<RefCell<State>>,
    poll: Option<Task<()>>,
}
impl Drop for Controller {
    fn drop(&mut self) {
        self.poll = None;
        self.state.borrow_mut().close();
    }
}
impl Controller {
    pub(crate) fn install_close(&self, window: &Window, cx: &App) {
        let state = self.state.clone();
        window.on_window_should_close(cx, move |_, _| {
            state.borrow_mut().close();
            true
        });
    }
    pub(crate) fn close(&mut self) {
        self.poll = None;
        self.state.borrow_mut().close();
    }
    pub(crate) fn frame_plan(
        &mut self,
        mode: DisplayMode,
        playback: super::Playback,
        window: &Window,
    ) -> Option<FramePlan> {
        if !super::policy::supports_mode(mode, playback) {
            return None;
        }
        let mut s = self.state.borrow_mut();
        let screen = s.output_headroom(window)?;
        s.set_mode(mode);
        if !s.requested || s.blocked.is_some() || !window.is_visible() || screen.potential <= 1. {
            return None;
        }
        s.frame_serial = s.frame_serial.wrapping_add(1);
        let id = s.frame_serial;
        s.changing = Some(id);
        Some(FramePlan {
            id,
            epoch: s.mode_epoch,
            mode,
            headroom: render_headroom(screen.current),
            renderer: s.renderer.clone(),
            slot: s.frame_slot.clone(),
        })
    }
    pub(crate) fn cancel_pending_frames(&mut self) {
        let mut s = self.state.borrow_mut();
        s.mode_epoch = s.mode_epoch.wrapping_add(1);
        s.changing = None;
        s.gate.observe(None, false);
        if let Some(surface) = s.surface.as_mut() {
            surface.cancel_stage();
        }
    }
    pub(crate) fn cancel_frame(&mut self, id: u64) {
        let mut s = self.state.borrow_mut();
        if s.changing == Some(id) {
            s.changing = None;
            if let Some(surface) = s.surface.as_mut() {
                surface.cancel_stage();
            }
        }
    }
    pub(crate) fn fail_frame(&mut self, id: u64, reason: String) {
        let mut s = self.state.borrow_mut();
        if s.changing == Some(id) {
            s.changing = None;
            s.gate.fail();
            s.blocked = Some(format!("Native frame fallback: {reason}"));
            if let Some(surface) = s.surface.as_mut() {
                surface.cancel_stage();
            }
            s.suspend_surface();
        }
    }
    pub(crate) fn progress_frame(
        &mut self,
        frame: &mut FrameCandidate,
        same_dimensions: bool,
        can_seed: bool,
        window: &Window,
    ) -> anyhow::Result<super::FrameProgress> {
        use super::FrameProgress::*;
        let mut s = self.state.borrow_mut();
        let screen = s.output_headroom(window);
        if !s.requested
            || s.mode_epoch != frame.epoch
            || s.mode != frame.mode
            || s.changing != Some(frame.id)
            || s.blocked.is_some()
            || !window.is_visible()
            || !screen.is_some_and(|h| h.potential > 1.)
        {
            return Ok(Fallback);
        }
        if s.surface.is_none() {
            if !can_seed {
                return Ok(Fallback);
            }
            s.surface = Some(Surface::new(
                window,
                &frame.renderer.surface,
                frame.texture.retained().clone(),
            )?);
            return Ok(Seed);
        }
        let surface = s
            .surface
            .as_mut()
            .ok_or_else(|| anyhow::anyhow!("Native surface missing"))?;
        if !same_dimensions || surface.geometry.is_none() {
            if !can_seed {
                return Ok(Fallback);
            }
            surface.replace_texture(frame.texture.retained().clone())?;
            return Ok(Seed);
        }
        if surface.stage_frame(frame.texture.retained())? {
            Ok(Ready)
        } else {
            Ok(Wait)
        }
    }
    pub(crate) fn commit_frame(
        &mut self,
        frame: FrameCandidate,
        source: &Arc<VideoFrame>,
        progress: super::FrameProgress,
    ) -> anyhow::Result<()> {
        let mut s = self.state.borrow_mut();
        anyhow::ensure!(
            s.requested
                && s.mode_epoch == frame.epoch
                && s.mode == frame.mode
                && s.changing == Some(frame.id)
                && frame.source == Arc::as_ptr(source) as usize,
            "Native frame transaction superseded"
        );
        if progress == super::FrameProgress::Ready {
            let surface = s
                .surface
                .as_mut()
                .ok_or_else(|| anyhow::anyhow!("Native surface missing"))?;
            #[cfg(target_os = "linux")]
            surface.set_rendered_headroom(frame.headroom);
            surface.adopt_stage()?;
        }
        #[cfg(target_os = "linux")]
        if progress == super::FrameProgress::Seed
            && let Some(surface) = s.surface.as_mut()
        {
            surface.set_rendered_headroom(frame.headroom);
        }
        s.changing = None;
        s.source = Some(source.clone());
        s.gate.observe(Some(frame.source), true);
        let ticket = s
            .gate
            .ticket()
            .ok_or_else(|| anyhow::anyhow!("Native source ticket missing"))?;
        s.prepared = Some(ticket);
        s.headroom = frame.headroom;
        s.renderer = Some(frame.renderer);
        if progress == super::FrameProgress::Ready {
            s.gate.present(ticket);
            s.visible_headroom = frame.headroom;
        }
        Ok(())
    }
    pub(crate) fn requested(&self) -> bool {
        self.state.borrow().requested
    }
    pub(crate) fn active(&self) -> bool {
        self.state.borrow().gate.active()
    }
    pub(crate) fn snapshot_headroom(
        &self,
        source: &Arc<VideoFrame>,
        mode: DisplayMode,
    ) -> Option<f64> {
        let s = self.state.borrow();
        (s.gate.active()
            && s.mode == mode
            && s.source.as_ref().is_some_and(|v| Arc::ptr_eq(v, source)))
        .then_some(s.visible_headroom)
    }
    pub(crate) fn toggle<T: 'static>(&mut self, cx: &mut Context<T>) {
        let requested = !self.requested();
        {
            let mut s = self.state.borrow_mut();
            s.requested = requested;
            s.mode_epoch = s.mode_epoch.wrapping_add(1);
            s.changing = None;
            s.blocked = None;
            if let Some(surface) = s.surface.as_mut() {
                surface.cancel_stage();
            }
            #[cfg(target_os = "linux")]
            {
                s.suspend_surface();
                s.renderer = None;
            }
            s.failed = None;
            s.gate.observe(None, false);
        }
        self.poll = None;
        if requested {
            let state = self.state.clone();
            self.poll = Some(cx.spawn(async move |owner, cx| {
                loop {
                    cx.background_executor()
                        .timer(Duration::from_millis(250))
                        .await;
                    if !state.borrow().requested {
                        break;
                    }
                    if owner.update(cx, |_, cx| cx.notify()).is_err() {
                        break;
                    }
                }
            }));
        }
        cx.notify();
    }
    pub(crate) fn source_changed(&mut self, source: Option<&Arc<VideoFrame>>) {
        let key = source.map(|s| Arc::as_ptr(s) as usize);
        let mut s = self.state.borrow_mut();
        if s.source.as_ref().map(|s| Arc::as_ptr(s) as usize) != key {
            s.gate.observe(key, false);
        }
        // Off means no extra source ownership or GPU allocation. Requested
        // frames stay retained for pointer-key identity and background handoff.
        s.source = source.filter(|_| s.requested).cloned();
    }
    pub(crate) fn sync<T: 'static>(
        &mut self,
        source: Option<&Arc<VideoFrame>>,
        mode: DisplayMode,
        view_ready: bool,
        playback: super::Playback,
        window: &mut Window,
        cx: &mut Context<T>,
    ) {
        let can_prepare = playback == super::Playback::Paused;
        self.source_changed(source);
        self.state.borrow_mut().set_mode(mode);
        if !self.requested() {
            let mut s = self.state.borrow_mut();
            s.gate
                .observe(source.map(|f| Arc::as_ptr(f) as usize), false);
            s.reason = "Native HDR off; SDR/diagnostic presentation".into();
            s.suspend_surface();
            return;
        }
        let blocked = self.state.borrow().blocked.clone();
        if let Some(reason) = blocked {
            let mut s = self.state.borrow_mut();
            s.gate
                .observe(source.map(|f| Arc::as_ptr(f) as usize), false);
            s.reason = reason;
            s.suspend_surface();
            return;
        }
        let mut s = self.state.borrow_mut();
        #[cfg(target_os = "linux")]
        if let Some(surface) = s.surface.as_mut() {
            surface.poll_output();
        }
        let screen = s.output_headroom(window);
        #[cfg(target_os = "linux")]
        if let Some(output) = s.surface.as_ref().and_then(Surface::output_luminance)
            && !output.has_hdr_headroom()
            && window.is_visible()
            && view_ready
            && super::policy::supports_mode(mode, playback)
            && source.is_some()
        {
            s.gate.observe(None, false);
            s.prepared = None;
            s.reason = format!(
                "Wayland reports no usable HDR headroom ({}-nit peak, {}-nit reference white); using SDR. Check the desktop HDR profile.",
                output.peak, output.reference_white
            );
            // Keep feedback alive while SDR covers the child, so a display
            // move or profile change can re-enable HDR without a toggle.
            if let Some(surface) = s.surface.as_mut() {
                surface.hide();
            }
            return;
        }
        let key = source.map(|s| Arc::as_ptr(s) as usize);
        let eligible = s.requested
            && window.is_visible()
            && view_ready
            && super::policy::supports_mode(mode, playback)
            && screen.is_some_and(|h| h.potential > 1.)
            && source.is_some();
        let h = screen.map_or(1., |h| render_headroom(h.current));
        let validation = source.map(|f| HdrTransform::for_mode(f, mode, h));
        let allowed = eligible && validation.as_ref().is_some_and(|v| v.is_ok());
        s.gate.observe(key, allowed);
        if !allowed {
            s.reason = if !s.requested {
                "Native EDR off; SDR/diagnostic presentation".into()
            } else if !window.is_visible() {
                "EDR suspended while preview is hidden".into()
            } else if !view_ready || !super::policy::supports_mode(mode, playback) {
                "EDR suspended while loading, in Diagnostic, or during unsupported DV playback"
                    .into()
            } else if !screen.is_some_and(|h| h.potential > 1.) {
                super::display_status(window)
            } else if let Some(Err(error)) = validation {
                format!("EDR fallback: {error:#}")
            } else {
                "Waiting for a source frame".into()
            };
            s.suspend_surface();
            return;
        }
        let Some(ticket) = s.gate.ticket() else {
            return;
        };
        if s.failed == Some(ticket) {
            s.suspend_surface();
            return;
        }
        #[cfg(target_os = "macos")]
        if let Some(surface) = s.surface.as_ref() {
            surface.set_edr_requested(true);
        }
        // Run after the source transaction has committed: accept_frame calls
        // source_changed before commit_frame adopts any staged drawable.
        #[cfg(target_os = "linux")]
        if s.prepared != Some(ticket)
            && let Some(surface) = s.surface.as_mut()
        {
            surface.hide();
        }
        if !can_prepare
            || s.changing.is_some()
            || s.pending
            || (s.prepared == Some(ticket) && s.headroom == h)
        {
            return;
        }
        let Some(frame) = source.cloned() else {
            return;
        };
        s.pending = true;
        s.reason = "Preparing HDR frame".into();
        let cached = s.renderer.clone();
        let state = self.state.clone();
        drop(s);
        let task = cx.background_executor().spawn(async move {
            let renderer = match cached {
                Some(r) => r,
                None => Arc::new(Renderer::new()?),
            };
            let texture = renderer.prepare_texture(&frame, mode, h)?;
            anyhow::Ok((renderer, texture))
        });
        cx.spawn_in(window, async move |owner, cx| {
            let result = task.await;
            let _ = owner.update_in(cx, |_, window, cx| {
                let mut s = state.borrow_mut();
                s.pending = false;
                if s.changing.is_some() || !s.gate.accepts(ticket) {
                    cx.notify();
                    return;
                }
                let result = result.and_then(|(renderer, texture)| {
                    let texture = texture.into_inner();
                    if let Some(surface) = s.surface.as_mut() {
                        surface.replace_texture(texture)?;
                    } else {
                        s.surface = Some(Surface::new(window, &renderer.surface, texture)?);
                    }
                    #[cfg(target_os = "linux")]
                    if let Some(surface) = s.surface.as_mut() {
                        surface.set_rendered_headroom(h);
                    }
                    s.renderer = Some(renderer);
                    Ok(())
                });
                match result {
                    Ok(()) => {
                        s.prepared = Some(ticket);
                        s.headroom = h;
                        s.reason = "HDR ready; waiting for presentation".into();
                    }
                    Err(e) => {
                        s.failed = Some(ticket);
                        s.gate.fail();
                        s.reason = format!("HDR fallback: {e:#}");
                        #[cfg(target_os = "linux")]
                        {
                            s.blocked = Some(s.reason.clone());
                            s.suspend_surface();
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
    pub(crate) fn notice(&self, window: &Window) -> String {
        let s = self.state.borrow();
        if s.gate.active() {
            let label = active_label(s.source.as_deref());
            #[cfg(target_os = "linux")]
            {
                let peak = s.visible_headroom * crate::video::REFERENCE_WHITE;
                let mut notice =
                    format!("{label} · BT.2100 PQ\nRendered peak budget: {peak:.0} nits");
                if let Some(surface) = &s.surface {
                    if let Some(output) = surface.output_luminance() {
                        use std::fmt::Write as _;
                        let _ = write!(
                            notice,
                            "\nWayland: {}-nit target, {}-nit reference white (not panel measurements)",
                            output.peak, output.reference_white
                        );
                    } else {
                        notice.push_str("\nNo Wayland luminance feedback; using nominal target");
                    }
                    notice.push('\n');
                    notice.push_str(surface.presentation_details());
                }
                notice.push_str("\nFor unexpected brightness, check the desktop HDR calibration and compare on the display, not with an SDR screenshot.");
                notice
            }
            #[cfg(target_os = "macos")]
            {
                let stats = super::headroom(window)
                    .map(|h| {
                        format!(
                            "Display current {:.2}× / potential {:.2}×",
                            h.current, h.potential
                        )
                    })
                    .unwrap_or_else(|| "Display headroom unavailable".into());
                let warmup = if s.visible_headroom <= 1. {
                    "No extra highlight headroom currently available; display may be warming up or system-limited."
                } else {
                    ""
                };
                format!(
                    "{label} · headroom {:.2}×\n{stats}\n{warmup}",
                    s.visible_headroom
                )
            }
        } else {
            let status = super::display_status(window);
            if s.reason.is_empty() || s.reason == status {
                status
            } else {
                format!("{}\n{status}", s.reason)
            }
        }
    }
    pub(crate) fn paint_hook<T: 'static>(
        &self,
        natural: Size<Pixels>,
        uv: [f64; 4],
        cx: &Context<T>,
    ) -> Option<AnyElement> {
        let s = self.state.borrow();
        if !s.requested {
            return None;
        }
        let ticket = s.gate.ticket()?;
        if !s.gate.accepts(ticket) {
            return None;
        }
        let state = self.state.clone();
        let owner = cx.weak_entity();
        drop(s);
        Some(
            canvas(
                |bounds, window, _| (bounds, window.content_mask().bounds),
                move |_, (bounds, clip), window, _| {
                    let mut s = state.borrow_mut();
                    if !s.gate.accepts(ticket) || s.prepared != Some(ticket) {
                        return;
                    }
                    let rect = |b: Bounds<Pixels>| Rect {
                        x: b.origin.x.to_f64(),
                        y: b.origin.y.to_f64(),
                        width: b.size.width.to_f64(),
                        height: b.size.height.to_f64(),
                    };
                    let b = rect(bounds);
                    let viewport = rect(clip);
                    let ratio = natural.width.to_f64() / natural.height.to_f64();
                    let width = b.width.min(b.height * ratio);
                    let height = width / ratio;
                    let image = Rect {
                        x: b.x + (b.width - width) * 0.5,
                        y: b.y + (b.height - height) * 0.5,
                        width,
                        height,
                    };
                    let source = Rect {
                        x: uv[0],
                        y: uv[1],
                        width: uv[2],
                        height: uv[3],
                    };
                    let Some(g) = Geometry::new(
                        viewport,
                        viewport,
                        image,
                        source,
                        f64::from(window.scale_factor()),
                    ) else {
                        #[cfg(target_os = "linux")]
                        {
                            if let Some(surface) = s.surface.as_mut() {
                                surface.hide();
                            }
                            // A collapsed or invalid canvas must not leave a
                            // transparent hole over the last HDR frame.
                            if s.gate.unpresent() {
                                let owner = owner.clone();
                                window.on_next_frame(move |_, cx| {
                                    let _ = owner.update(cx, |_, cx| cx.notify());
                                });
                            }
                        }
                        return;
                    };
                    let Some(surface) = s.surface.as_mut() else {
                        return;
                    };
                    let completed = surface.completed();
                    match surface.paint(g, f64::from(window.scale_factor())) {
                        Ok(true) => {
                            if completed {
                                let changed = !s.gate.active();
                                s.gate.present(ticket);
                                s.visible_headroom = s.headroom;
                                if changed {
                                    let owner = owner.clone();
                                    window.on_next_frame(move |_, cx| {
                                        let _ = owner.update(cx, |_, cx| cx.notify());
                                    });
                                }
                            } else {
                                window.request_animation_frame();
                            }
                        }
                        Ok(false) => {
                            // The owning frame request polls its staged GPU
                            // work and notifies on commit. Redrawing the unchanged
                            // accepted frame here starves that poll behind vsync.
                            // Keep retries for actual geometry/drawable failures.
                            if !surface.has_staged_frame() {
                                window.request_animation_frame();
                            }
                        }
                        Err(e) => {
                            s.failed = Some(ticket);
                            s.gate.fail();
                            s.reason = format!("HDR fallback: {e:#}");
                            #[cfg(target_os = "linux")]
                            s.suspend_surface();
                            let owner = owner.clone();
                            window.on_next_frame(move |_, cx| {
                                let _ = owner.update(cx, |_, cx| cx.notify());
                            });
                        }
                    }
                },
            )
            .absolute()
            .inset_0()
            .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{Controller, Ordering, PreparationSlot};
    use core::prelude::v1::test;

    #[cfg(target_os = "linux")]
    #[test]
    fn wayland_render_headroom_keeps_the_reported_peak() {
        let target = 300. / crate::video::REFERENCE_WHITE;
        assert_eq!(super::render_headroom(target), target);
        assert_eq!(super::render_headroom(0.8), 1.);
        assert_eq!(super::render_headroom(70.), 64.);
    }

    #[test]
    fn snapshot_captures_visible_headroom_only_for_matching_source_and_mode() {
        use crate::video::{
            ColorMetadata, DisplayMode, SampleKind, SourceFamily, SourceFormat, VideoFrame,
        };
        let source = std::sync::Arc::new(
            VideoFrame::new(
                1,
                1,
                vec![[0.5; 3]],
                SourceFormat {
                    family: SourceFamily::Rgb,
                    sample: SampleKind::Float,
                    bits: 32,
                    subsampling: (0, 0),
                },
                ColorMetadata::default(),
            )
            .unwrap(),
        );
        let controller = Controller::default();
        {
            let mut s = controller.state.borrow_mut();
            s.source = Some(source.clone());
            s.visible_headroom = 4.;
            s.headroom = 8.; // Newly prepared, not yet presented.
            s.gate
                .observe(Some(std::sync::Arc::as_ptr(&source) as usize), true);
            let ticket = s.gate.ticket().unwrap();
            assert!(s.gate.present(ticket));
        }
        assert_eq!(
            controller.snapshot_headroom(&source, DisplayMode::Auto),
            Some(4.)
        );
        assert_eq!(
            controller.snapshot_headroom(&source, DisplayMode::Diagnostic),
            None
        );
        let other = std::sync::Arc::new(
            VideoFrame::new(
                1,
                1,
                source.rgb().to_vec(),
                source.source.clone(),
                source.color.clone(),
            )
            .unwrap(),
        );
        assert_eq!(
            controller.snapshot_headroom(&other, DisplayMode::Auto),
            None
        );
        controller.state.borrow_mut().gate.fail();
        assert_eq!(
            controller.snapshot_headroom(&source, DisplayMode::Auto),
            None
        );
    }
    #[test]
    fn presentation_mode_changes_invalidate_old_tickets_and_transactions() {
        let mut state = super::State::default();
        state.gate.observe(Some(7), true);
        let old = state.gate.ticket().unwrap();
        assert!(state.gate.present(old));
        state.changing = Some(99);
        let epoch = state.mode_epoch;
        state.set_mode(crate::video::DisplayMode::DoviCore);
        assert_eq!(state.mode_epoch, epoch + 1);
        assert!(state.changing.is_none());
        assert!(!state.gate.accepts(old));
        assert!(!state.gate.active());
        state.set_mode(crate::video::DisplayMode::Auto);
        assert_eq!(state.mode_epoch, epoch + 2);
        assert!(!state.gate.accepts(old));
        state.set_mode(crate::video::DisplayMode::Auto);
        assert_eq!(state.mode_epoch, epoch + 2);
    }
    #[test]
    fn dv_plan_rejects_untyped_rgb_before_gpu_allocation() {
        use crate::video::{
            ColorMetadata, ColorTag, DisplayMode, SampleKind, SourceFamily, SourceFormat,
            VideoFrame,
        };
        let frame = std::sync::Arc::new(
            VideoFrame::new(
                1,
                1,
                vec![[0.5; 3]],
                SourceFormat {
                    family: SourceFamily::Rgb,
                    sample: SampleKind::Float,
                    bits: 32,
                    subsampling: (0, 0),
                },
                ColorMetadata {
                    transfer: ColorTag::Value(16),
                    primaries: ColorTag::Value(9),
                    range: ColorTag::Value(1),
                    dolby_vision_present: true,
                    ..Default::default()
                },
            )
            .unwrap(),
        );
        let slot = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let plan = super::FramePlan {
            id: 1,
            epoch: 0,
            mode: DisplayMode::DoviCore,
            headroom: 4.,
            renderer: None,
            slot: slot.clone(),
        };
        assert!(plan.prepare(frame).unwrap().is_none());
        assert!(!slot.load(Ordering::Acquire));
    }
    #[test]
    fn refresh_cannot_release_an_older_gpu_preparation_slot() {
        let mut controller = Controller::default();
        let slot = controller.state.borrow().frame_slot.clone();
        let older = PreparationSlot::acquire(slot.clone()).expect("first reservation");
        controller.cancel_pending_frames();
        assert!(PreparationSlot::acquire(slot.clone()).is_none());
        assert!(slot.load(Ordering::Acquire));
        drop(older);
        assert!(PreparationSlot::acquire(slot).is_some());
    }
}
