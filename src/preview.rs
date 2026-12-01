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
mod frames;
mod inspector;
mod native_hdr;
mod playback;
mod preparation;
mod reload;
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

    #[cfg(test)]
    pub(crate) fn fixture(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::new(window, cx)
    }

    #[cfg(test)]
    pub(crate) fn fixture_source(&self) -> Option<&ScriptSnapshot> {
        self.owner_source.as_deref()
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

    pub fn allow_crop_insertion(&mut self, cx: &mut Context<Self>) {
        self.crop_target = true;
        cx.notify();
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
