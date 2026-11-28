use crate::services::vapoursynth::{OutputInfo, PreviewFrame, RuntimeSession, ScriptSnapshot};
use crate::video::{ColorOverrides, DisplayMode, DisplayTarget, Presentation, VideoFrame, present};
use anyhow::Context as _;
use gpui_kit::assets::IconName;
use gpui_kit::base::{StyledExt, TestSupportExt};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    component::{
        ActiveTheme, Disableable, Selectable, Sizable,
        button::{Button, ButtonVariants},
        input::{Input, InputEvent, InputState},
        slider::{Slider, SliderEvent, SliderState, SliderValue},
        spinner::Spinner,
        tooltip::Tooltip,
    },
    *,
};
use std::{sync::Arc, time::Duration};

mod color_controls;
mod controls;
mod crop;
mod error_panel;
#[cfg(test)]
mod feedback_tests;
mod frame_properties;
mod inspector;
mod native_hdr;
mod playback;
mod preparation;
mod status;
#[cfg(test)]
mod tests;
mod toolbar;
mod view;
mod zoom;

pub struct RefreshPreview;
impl EventEmitter<RefreshPreview> for Preview {}

pub(crate) struct GoToScriptError {
    pub(crate) snapshot: Arc<ScriptSnapshot>,
    pub(crate) line: usize,
}
impl EventEmitter<GoToScriptError> for Preview {}

#[derive(Clone)]
pub(crate) struct PreviewCompletionReady {
    pub snapshot: Arc<ScriptSnapshot>,
    pub facts: Arc<crate::services::vapoursynth::PreviewCompletionFacts>,
}
impl EventEmitter<PreviewCompletionReady> for Preview {}

struct FrameOrigin {
    snapshot: Arc<ScriptSnapshot>,
    info: OutputInfo,
}

enum PreparedDisplay {
    Sdr(ReadyFrame),
    // Only for already-visible HDR playback with unchanged dimensions.
    // Source is retained so a failed presentation can still render SDR.
    Native(crate::services::vapoursynth::SourceFrame),
}

struct ReadyFrame {
    pixels: image::RgbaImage,
    precision: Arc<VideoFrame>,
    presentation: Presentation,
    alignment: (u32, u32),
    properties: String,
}
impl ReadyFrame {
    fn from_source(
        source: crate::services::vapoursynth::SourceFrame,
        mode: DisplayMode,
    ) -> anyhow::Result<Self> {
        Self::decode(source.present(mode)?)
    }

    fn decode(frame: PreviewFrame) -> anyhow::Result<Self> {
        anyhow::ensure!(
            frame.width > 0 && frame.height > 0,
            "Invalid preview frame dimensions"
        );
        let length = (frame.width as usize)
            .checked_mul(frame.height as usize)
            .and_then(|length| length.checked_mul(4))
            .context("Invalid preview frame dimensions")?;
        anyhow::ensure!(frame.rgba.len() == length, "Invalid preview pixel buffer");
        anyhow::ensure!(
            frame.precision.dimensions() == (frame.width, frame.height),
            "Mismatched high-precision frame dimensions"
        );
        let pixels = image::RgbaImage::from_raw(frame.width, frame.height, frame.rgba)
            .context("Invalid preview pixel buffer")?;
        Ok(Self {
            pixels,
            precision: frame.precision,
            presentation: frame.presentation,
            alignment: frame.crop_alignment,
            properties: frame.properties,
        })
    }
}

struct LoadedPreview {
    session: RuntimeSession,
    outputs: Vec<OutputInfo>,
    output: usize,
    number: usize,
    frame: anyhow::Result<ReadyFrame>,
    snapshot: Arc<ScriptSnapshot>,
}

pub struct InsertCropSnippet(pub String);
impl EventEmitter<InsertCropSnippet> for Preview {}

pub struct Preview {
    name: String,
    owner_source: Option<Arc<ScriptSnapshot>>,
    session_source: Option<Arc<ScriptSnapshot>>,
    displayed: Option<FrameOrigin>,
    refresh_failed: bool,
    script_error_line: Option<usize>,
    error_details_open: bool,
    session: Option<RuntimeSession>,
    session_current: bool,
    outputs: Vec<OutputInfo>,
    output: usize,
    desired: usize,
    shown: Option<usize>,
    image: Option<Arc<RenderImage>>,
    pixels: Option<image::RgbaImage>,
    native_fallback_dirty: bool,
    native_fallback_task: Option<Task<()>>,
    precision: Option<Arc<VideoFrame>>,
    presentation: Option<Presentation>,
    display_mode: DisplayMode,
    native: native_hdr::Controller,
    hdr_preference: Option<bool>,
    raw_properties: String,
    show_properties: bool,
    frame_properties_section: Option<usize>,
    show_display: bool,
    properties_focus: FocusHandle,
    display_settings_focus: FocusHandle,
    inspector_focus: FocusHandle,
    inspector_scroll: ScrollHandle,
    inspector_width: Pixels,
    color_overrides: std::collections::BTreeMap<i32, ColorOverrides>,
    show_color_overrides: bool,
    zoom: usize,
    crop_enabled: bool,
    crop_mode: crop::Mode,
    crop_zoom: u32,
    crop: Option<crop::Rect>,
    crop_alignment: (u32, u32),
    crop_controls: crop::Controls,
    crop_target: bool,
    loading: bool,
    load_task: Option<Task<()>>,
    frame_task: Option<Task<()>>,
    closed: bool,
    busy: bool,
    generation: u64,
    playing: bool,
    dovi_playback: bool,
    playback_catch_up: bool,
    playback_clock: Option<playback::Clock>,
    playback: Option<Task<()>>,
    playback_due: bool,
    error: Option<String>,
    slider: Entity<SliderState>,
    jump: Entity<InputState>,
    jump_invalid: bool,
    focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl Focusable for Preview {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Preview {
    pub fn open(
        snapshot: ScriptSnapshot,
        cx: &mut App,
    ) -> anyhow::Result<(AnyWindowHandle, Entity<Self>)> {
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                None,
                size(px(1100.), px(800.)),
                cx,
            ))),
            window_min_size: Some(size(px(600.), px(350.))),
            use_display_p3: cfg!(target_os = "macos"),
            window_background: if cfg!(target_os = "macos") {
                WindowBackgroundAppearance::Transparent
            } else {
                WindowBackgroundAppearance::Opaque
            },
            ..crate::window::title_bar_options()
        };
        let (handle, view) = open_window(options, cx, |window, cx| {
            #[cfg(target_os = "linux")]
            if native_hdr::uses_underlay(window) {
                // GPUI's client frame paints its shadows across the window
                // interior. Request server decorations so that black shadow
                // cannot blend over the transparent HDR canvas.
                window.request_decorations(WindowDecorations::Server);
                // Configure alpha once, rather than rebuilding the GPUI
                // swapchain during playback or HDR/SDR transitions.
                window.set_background_appearance(WindowBackgroundAppearance::Transparent);
            }
            crate::settings::observe_appearance(window, cx);
            let view = cx.new(|cx| Self::new(window, cx));
            view.update(cx, |view, cx| view.reload(snapshot, window, cx));
            view
        })?;
        // Root installation may choose an initial child focus. Restore the
        // preview context afterwards so C/Space/arrows work immediately.
        handle.update(cx, |_, window, cx| {
            #[cfg(not(target_os = "linux"))]
            let transparent_root = cfg!(target_os = "macos");
            #[cfg(target_os = "linux")]
            let transparent_root = native_hdr::uses_underlay(window);
            if transparent_root {
                base::Root::update(window, cx, |root, _, cx| {
                    root.style().background = Some(rgba(0).into());
                    cx.notify();
                });
            }
            window.activate_window();
            view.update(cx, |this, cx| this.focus.focus(window, cx));
        })?;
        Ok((handle, view))
    }

    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let slider = cx.new(|_| SliderState::new().min(0.).max(1.).step(1.));
        let jump = cx.new(|cx| InputState::new(window, cx).default_value("0"));
        let (crop_controls, mut subscriptions, crop_defaults) = Self::crop_controls(window, cx);
        subscriptions.extend([
            cx.subscribe_in(
                &slider,
                window,
                |this, _, event: &SliderEvent, window, cx| {
                    if let SliderEvent::Change(SliderValue::Single(value)) = event {
                        this.seek_from_user(*value as usize, window, cx);
                    }
                },
            ),
            cx.subscribe_in(
                &jump,
                window,
                |this, state, event: &InputEvent, window, cx| match event {
                    InputEvent::PressEnter { .. } => {
                        let Some(last) = this.jump_last_frame() else {
                            return;
                        };
                        match state.read(cx).value().trim().parse::<usize>() {
                            Ok(frame) if frame <= last => this.seek_from_user(frame, window, cx),
                            _ => {
                                this.jump_invalid = true;
                                cx.notify();
                            }
                        }
                    }
                    InputEvent::Change | InputEvent::Blur if this.jump_invalid => {
                        this.jump_invalid = false;
                        cx.notify();
                    }
                    _ => {}
                },
            ),
        ]);
        let prefs = crate::settings::Preferences::current(cx);
        let native = native_hdr::Controller::default();
        native.install_close(window, cx);
        let weak = cx.weak_entity();
        let id = window.window_handle().window_id();
        subscriptions.push(cx.on_window_closed(move |cx, closed| {
            if closed == id {
                _ = weak.update(cx, |this, _| this.shutdown());
            }
        }));
        Self {
            name: String::new(),
            owner_source: None,
            session_source: None,
            displayed: None,
            refresh_failed: false,
            script_error_line: None,
            error_details_open: false,
            session: None,
            session_current: false,
            outputs: Vec::new(),
            output: 0,
            desired: 0,
            shown: None,
            image: None,
            pixels: None,
            native_fallback_dirty: false,
            native_fallback_task: None,
            precision: None,
            presentation: None,
            display_mode: DisplayMode::Auto,
            native,
            hdr_preference: (!prefs.auto_hdr).then_some(false),
            raw_properties: String::new(),
            show_properties: false,
            frame_properties_section: None,
            show_display: false,
            properties_focus: cx.focus_handle(),
            display_settings_focus: cx.focus_handle(),
            inspector_focus: cx.focus_handle(),
            inspector_scroll: ScrollHandle::default(),
            inspector_width: inspector::DEFAULT_WIDTH,
            color_overrides: Default::default(),
            show_color_overrides: false,
            zoom: 0,
            crop_enabled: false,
            crop_mode: crop_defaults.mode,
            crop_zoom: crop_defaults.zoom,
            crop: None,
            crop_alignment: (1, 1),
            crop_controls,
            crop_target: false,
            loading: false,
            load_task: None,
            frame_task: None,
            closed: false,
            busy: false,
            generation: 0,
            playing: false,
            dovi_playback: false,
            playback_catch_up: prefs.catch_up,
            playback_clock: None,
            playback: None,
            playback_due: false,
            error: None,
            slider,
            jump,
            jump_invalid: false,
            focus: cx.focus_handle(),
            _subscriptions: subscriptions,
        }
    }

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
        self.focus.focus(window, cx);
        self.load_task = Some(cx.spawn_in(window, async move |this, cx| {
            let result = async {
                let (session, outputs) = RuntimeSession::open((*snapshot).clone()).await?;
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

    fn begin_reload(&mut self, snapshot: Arc<ScriptSnapshot>, cx: &mut Context<Self>) -> u64 {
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

    fn finish_reload(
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

    fn update_script_error_location(&mut self, error: &anyhow::Error) {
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

    fn is_stale(&self) -> bool {
        self.displayed
            .as_ref()
            .is_some_and(|shown| self.owner_source.as_ref() != Some(&shown.snapshot))
    }

    fn display_info(&self) -> Option<&OutputInfo> {
        self.displayed
            .as_ref()
            .map(|shown| &shown.info)
            .or_else(|| self.info())
    }

    fn frame_matches_output(&self) -> bool {
        if self.precision.as_ref().is_some_and(|frame| {
            !frame.color.has_dolby_vision_metadata()
                && !frame.dovi_reconstructed()
                && frame.color_overrides() != self.current_color_overrides()
        }) {
            return false;
        }
        if self
            .presentation
            .is_some_and(|shown| shown.mode != self.display_mode)
        {
            return false;
        }
        self.displayed.as_ref().is_none_or(|shown| {
            self.info()
                .is_some_and(|info| info.index == shown.info.index)
        })
    }

    fn accept_native_frame(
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

    fn restore_native_fallback(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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

    fn accept_frame(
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

    #[cfg(test)]
    pub(crate) fn fixture(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::new(window, cx)
    }

    #[cfg(test)]
    pub(crate) fn fixture_source(&self) -> Option<&ScriptSnapshot> {
        self.owner_source.as_deref()
    }

    fn reload_display_mode(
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
    fn change_dovi_mode(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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
    fn change_display_mode(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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

    fn info(&self) -> Option<&OutputInfo> {
        self.outputs.get(self.output)
    }

    fn seek(&mut self, number: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.loading {
            return;
        }
        let Some(info) = self.info() else {
            return;
        };
        let last = info.frames.saturating_sub(1);
        self.desired = number.min(last);
        self.sync_timeline(window, cx);
        self.request_frame(window, cx);
        cx.notify();
    }

    fn jump_last_frame(&self) -> Option<usize> {
        if self.loading {
            return None;
        }
        self.info()?.frames.checked_sub(1)
    }

    fn sync_timeline(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.jump_invalid = false;
        let Some(info) = self.info() else {
            return;
        };
        let max = info.frames.saturating_sub(1).max(1) as f32;
        self.slider.update(cx, |slider, cx| {
            // Keep drag bounds/state intact while seeking. Reconfigure only
            // when switching to a clip with a different length.
            if slider.max_value() != max {
                *slider = SliderState::new().min(0.).max(max).step(1.);
            }
            slider.set_value(self.desired as f32, window, cx);
        });
        self.jump.update(cx, |state, cx| {
            state.set_value(self.desired.to_string(), window, cx)
        });
    }

    fn request_frame(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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

    pub fn allow_crop_insertion(&mut self, cx: &mut Context<Self>) {
        self.crop_target = true;
        cx.notify();
    }

    fn accept_pixels(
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

    fn rebuild_image(&mut self, window: &mut Window) {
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

    // Window lifetime, not entity lifetime: editor subscriptions/tests may
    // retain a closed Preview. Cancel futures before dropping the last session
    // sender. An already executing VSScript/plugin call must finish normally.
    fn shutdown(&mut self) {
        if self.closed {
            return;
        }
        self.closed = true;
        self.generation = self.generation.wrapping_add(1);
        self.stop();
        self.load_task = None;
        self.frame_task = None;
        self.session = None;
        self.session_current = false;
        self.color_overrides.clear();
        self.loading = false;
        self.busy = false;
        self.dovi_playback = false;
        self.native.close();
        self.native_fallback_task = None;
        self.image = None;
        self.pixels = None;
        self.native_fallback_dirty = false;
        self.precision = None;
        self.owner_source = None;
        self.session_source = None;
        self.displayed = None;
        self.shown = None;
        self.presentation = None;
        self.crop = None;
        self.crop_target = false;
        self.raw_properties.clear();
        self.outputs.clear();
        self._subscriptions.clear();
    }

    fn stop(&mut self) {
        self.playing = false;
        self.playback_due = false;
        self.playback_clock = None;
        self.playback = None;
    }

    fn advance_playback(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.playing {
            self.playback_due = false;
            return false;
        }
        if (self.display_mode == DisplayMode::DoviCore && !self.dovi_playback)
            || (self.display_mode != DisplayMode::DoviCore
                && !self.automatic_dovi()
                && self
                    .precision
                    .as_ref()
                    .is_some_and(|p| p.dovi_reconstructed()))
        {
            self.stop();
            return false;
        }
        if self.busy {
            // Coalesce elapsed ticks, then continue as soon as this frame
            // finishes instead of losing another complete timer interval.
            self.playback_due = true;
            return true;
        }
        self.playback_due = false;
        if self
            .info()
            .is_none_or(|info| self.desired + 1 >= info.frames)
        {
            self.playing = false;
            self.playback_clock = None;
            cx.notify();
            return false;
        }
        let next = if self.playback_catch_up {
            let Some(clock) = self.playback_clock.as_ref() else {
                self.stop();
                return false;
            };
            let last = self.info().unwrap().frames.saturating_sub(1);
            let Some(target) = clock.target(self.desired, last) else {
                return true;
            };
            target
        } else {
            self.desired + 1
        };
        self.seek(next, window, cx);
        true
    }

    fn play(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_play() {
            return;
        }
        if self.playing {
            self.stop();
            cx.notify();
            return;
        }
        let Some(info) = self.info().cloned() else {
            return;
        };
        let duration = Duration::from_secs_f64(1. / info.fps().clamp(1., 240.));
        if self.desired + 1 >= info.frames {
            self.seek(0, window, cx);
        }
        self.playback_clock = self
            .playback_catch_up
            .then(|| playback::Clock::new(self.desired, &info));
        self.playing = true;
        self.playback = Some(cx.spawn_in(window, async move |this, cx| {
            loop {
                let delay = cx.background_executor().timer(duration);
                delay.await;
                let keep_playing = this
                    .update_in(cx, |this, window, cx| this.advance_playback(window, cx))
                    .unwrap_or(false);
                if !keep_playing {
                    break;
                }
            }
        }));
        cx.notify();
    }

    fn export(&mut self, _: &ClickEvent, window: &mut Window, cx: &mut Context<Self>) {
        let precision = self.precision.clone();
        let Some(pixels) = self.pixels.clone() else {
            return;
        };
        // Freeze the actually displayed frame/intent, not a requested setting
        // whose replacement frame may still be preparing.
        let mode = self
            .presentation
            .map(|p| p.mode)
            .unwrap_or(self.display_mode);
        let headroom = precision
            .as_ref()
            .and_then(|p| self.native.snapshot_headroom(p, mode));
        let number = self.shown.unwrap_or(0);
        let directory = std::env::temp_dir();
        let picker = cx.prompt_for_new_path(&directory, Some(&format!("frame-{number}.png")));
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(path))) = picker.await {
                let result = cx
                    .background_executor()
                    .spawn(async move {
                        if let Some(frame) = precision {
                            frame.save_preview_snapshot(&path, mode, headroom, &pixels)?;
                        } else {
                            crate::video::save_raster_snapshot(&path, &pixels)?;
                        }
                        anyhow::Ok(())
                    })
                    .await;
                _ = this.update_in(cx, |this, _, cx| {
                    if let Err(error) = result {
                        this.error = Some(format!("{error:#}"));
                        this.script_error_line = None;
                    }
                    cx.notify();
                });
            }
        })
        .detach();
    }
}

// GPUI uploads RenderImage pixels as BGRA; PNG export keeps original RGBA.
fn render_image(pixels: &image::RgbaImage) -> Arc<RenderImage> {
    let mut bgra = pixels.clone();
    for pixel in bgra.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    Arc::new(RenderImage::new(vec![image::Frame::new(bgra)]))
}

fn render_crop_image(pixels: &image::RgbaImage, rect: crop::Rect) -> Arc<RenderImage> {
    let mut bgra = image::RgbaImage::new(rect.width, rect.height);
    let stride = pixels.width() as usize * 4;
    let row_bytes = rect.width as usize * 4;
    let bytes: &mut [u8] = bgra.as_mut();
    for (y, target) in bytes.chunks_exact_mut(row_bytes).enumerate() {
        let start = (rect.top as usize + y) * stride + rect.left as usize * 4;
        for (source, target) in pixels.as_raw()[start..start + row_bytes]
            .as_chunks::<4>()
            .0
            .iter()
            .zip(target.as_chunks_mut::<4>().0.iter_mut())
        {
            target.copy_from_slice(&[source[2], source[1], source[0], source[3]]);
        }
    }
    Arc::new(RenderImage::new(vec![image::Frame::new(bgra)]))
}
