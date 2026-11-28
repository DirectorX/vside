//! A non-interactive Wayland child surface keeps PQ out of GPUI's SDR swapchain.
use super::{
    geometry::{Geometry, Rect},
    vulkan_hdr_metadata::Metadata,
    wgpu_renderer::{Setup, checked},
};
use crate::video::{DisplayHeadroom, REFERENCE_WHITE};
use anyhow::{Context, Result, ensure};
use gpui_kit::{Decorations, Window};
use raw_window_handle::{
    HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle, WaylandWindowHandle,
};
use wayland_client::{
    Connection, EventQueue, Proxy,
    backend::{Backend, ObjectId},
    delegate_noop,
    globals::{GlobalListContents, registry_queue_init},
    protocol::{
        wl_compositor, wl_region, wl_registry, wl_subcompositor, wl_subsurface, wl_surface,
    },
};
use wayland_protocols::wp::color_management::v1::client::{
    wp_color_management_surface_feedback_v1, wp_color_manager_v1,
};
use wayland_protocols::wp::viewporter::client::{wp_viewport, wp_viewporter};
use wgpu::{util::DeviceExt, *};

mod luminance;

pub(super) fn uses_underlay(window: &Window) -> bool {
    handles(window).is_some()
}

fn handles(
    window: &Window,
) -> Option<(raw_window_handle::WaylandDisplayHandle, WaylandWindowHandle)> {
    let RawDisplayHandle::Wayland(display) = window.display_handle().ok()?.as_raw() else {
        return None;
    };
    let RawWindowHandle::Wayland(surface) = HasWindowHandle::window_handle(window).ok()?.as_raw()
    else {
        return None;
    };
    Some((display, surface))
}

pub(super) fn headroom(
    window: &Window,
    output: Option<luminance::OutputLuminance>,
) -> Option<DisplayHeadroom> {
    handles(window)?;
    if !shadow_free(window.window_decorations()) {
        return None;
    }
    output_headroom(output)
}

fn output_headroom(output: Option<luminance::OutputLuminance>) -> Option<DisplayHeadroom> {
    let peak = match output {
        Some(output) if output.has_hdr_headroom() => output.peak,
        Some(_) => return None,
        None => 1000,
    };
    let target = f64::from(peak) / REFERENCE_WHITE;
    DisplayHeadroom::new(target, target, 0.)
}

#[test]
fn only_missing_feedback_uses_nominal_hdr_peak() {
    use luminance::OutputLuminance;
    assert_eq!(
        output_headroom(None).unwrap().current,
        1000. / REFERENCE_WHITE
    );
    assert!(
        output_headroom(Some(OutputLuminance {
            peak: 200,
            reference_white: 200
        }))
        .is_none()
    );
    assert_eq!(
        output_headroom(Some(OutputLuminance {
            peak: 300,
            reference_white: 203
        }))
        .unwrap()
        .current,
        300. / REFERENCE_WHITE
    );
}

fn shadow_free(decorations: Decorations) -> bool {
    !matches!(decorations, Decorations::Client { .. })
}

#[test]
fn native_pq_requires_a_parent_without_client_shadow() {
    assert!(shadow_free(Decorations::Server));
    assert!(!shadow_free(Decorations::Client {
        tiling: Default::default()
    }));
}

pub(super) fn display_status(window: &Window) -> String {
    if handles(window).is_some() && !shadow_free(window.window_decorations()) {
        return "Native HDR requires compositor-drawn window decorations here; using SDR to avoid dimming from client-drawn shadows.".into();
    }
    if handles(window).is_some() {
        "Linux native HDR requires a Wayland compositor and Vulkan driver exposing a BT.2100 PQ swapchain.".into()
    } else {
        "Native HDR requires a Wayland preview window on Linux; using SDR.".into()
    }
}

#[derive(Default)]
struct WaylandEvents {
    luminance: luminance::Luminance,
}
impl wayland_client::Dispatch<wl_registry::WlRegistry, GlobalListContents> for WaylandEvents {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &wayland_client::QueueHandle<Self>,
    ) {
    }
}
delegate_noop!(WaylandEvents: ignore wl_compositor::WlCompositor);
delegate_noop!(WaylandEvents: ignore wl_subcompositor::WlSubcompositor);
delegate_noop!(WaylandEvents: ignore wl_surface::WlSurface);
delegate_noop!(WaylandEvents: ignore wl_subsurface::WlSubsurface);
delegate_noop!(WaylandEvents: ignore wl_region::WlRegion);
delegate_noop!(WaylandEvents: ignore wp_viewporter::WpViewporter);
delegate_noop!(WaylandEvents: ignore wp_viewport::WpViewport);

struct Child {
    role: wl_subsurface::WlSubsurface,
    surface: wl_surface::WlSurface,
    viewport: Option<wp_viewport::WpViewport>,
    feedback: Option<wp_color_management_surface_feedback_v1::WpColorManagementSurfaceFeedbackV1>,
    events: EventQueue<WaylandEvents>,
    event_state: WaylandEvents,
}
impl Drop for Child {
    fn drop(&mut self) {
        self.event_state.luminance.close();
        if let Some(feedback) = self.feedback.take() {
            feedback.destroy();
        }
        if let Some(viewport) = self.viewport.take() {
            viewport.destroy();
        }
        self.role.destroy();
        self.surface.destroy();
        let _ = self.events.flush();
    }
}

pub(super) struct Surface {
    // Vulkan WSI must release its references before Child destroys the wl_surface.
    staged: Option<(SurfaceTexture, Texture)>,
    swapchain: wgpu::Surface<'static>,
    child: Child,
    device: Device,
    queue: Queue,
    pipeline: CanvasPipeline,
    sampler: Sampler,
    // Immutable until layout changes; staged and visible frames can share it.
    params: Option<([f32; 4], [f32; 4], Buffer)>,
    config: SurfaceConfiguration,
    hdr_metadata: Option<Metadata>,
    rendered_headroom: Option<f64>,
    presentation_details: String,
    texture: Texture,
    dirty: bool,
    hidden: bool,
    layout: Option<Geometry>,
    buffer_scale: u32,
    viewport_size: Option<(u32, u32)>,
    pub(super) geometry: Option<Geometry>,
}

fn pq_format(caps: &SurfaceCapabilities) -> Option<TextureFormat> {
    [TextureFormat::Rgb10a2Unorm, TextureFormat::Rgba16Float]
        .into_iter()
        .find(|&format| {
            caps.color_spaces(format)
                .contains(SurfaceColorSpaces::BT2100_PQ)
        })
}

#[cfg(test)]
#[test]
fn pq_output_requires_high_precision_and_explicit_pq_support() {
    let mut caps = SurfaceCapabilities::default();
    caps.format_capabilities.extend([
        SurfaceFormatCapabilities {
            format: TextureFormat::Rgb10a2Unorm,
            color_spaces: SurfaceColorSpaces::SRGB,
        },
        SurfaceFormatCapabilities {
            format: TextureFormat::Bgra8Unorm,
            color_spaces: SurfaceColorSpaces::BT2100_PQ,
        },
        SurfaceFormatCapabilities {
            format: TextureFormat::Rgba16Float,
            color_spaces: SurfaceColorSpaces::EXTENDED_SRGB_LINEAR,
        },
    ]);
    assert_eq!(pq_format(&caps), None);
    caps.format_capabilities[2].color_spaces |= SurfaceColorSpaces::BT2100_PQ;
    assert_eq!(pq_format(&caps), Some(TextureFormat::Rgba16Float));
    caps.format_capabilities[0].color_spaces |= SurfaceColorSpaces::BT2100_PQ;
    assert_eq!(pq_format(&caps), Some(TextureFormat::Rgb10a2Unorm));
}

#[cfg(test)]
#[test]
#[ignore = "opens a real Wayland window; requires a Vulkan BT.2100 PQ surface"]
fn presents_pq_and_dolby_vision_on_a_wayland_subsurface() -> Result<()> {
    use super::{geometry::Rect, wgpu_renderer::Renderer};
    use crate::video::{
        ColorMetadata, ColorTag, DisplayMode, SampleKind, SourceFamily, SourceFormat, VideoFrame,
    };
    use gpui_kit::{
        App, AppContext, Context, IntoElement, ParentElement, Render, Styled,
        WindowBackgroundAppearance, WindowOptions, application, div, px, rgb,
    };
    use std::{cell::RefCell, rc::Rc};

    struct Background;
    impl Render for Background {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            // Simulate an opaque popup overlapping part of the HDR canvas.
            div().size_full().child(
                div()
                    .absolute()
                    .top(px(24.))
                    .left(px(24.))
                    .w(px(80.))
                    .h(px(32.))
                    .bg(rgb(0xff5500)),
            )
        }
    }
    let renderer = Renderer::new()?;
    let frame = VideoFrame::new(
        2,
        1,
        vec![[0.58; 3], [0.75; 3]],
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
            ..Default::default()
        },
    )?;
    let texture = renderer
        .prepare_texture(&frame, DisplayMode::Auto, 300. / REFERENCE_WHITE)?
        .into_inner();
    let dv = gpu_tests::dolby_vision_fixture()?;
    let dv_texture = renderer
        .prepare_texture(&dv, DisplayMode::Auto, 600. / REFERENCE_WHITE)?
        .into_inner();
    let result = Rc::new(RefCell::new(None));
    let output = result.clone();
    application().run(move |cx: &mut App| {
        cx.open_window(
            WindowOptions {
                window_background: WindowBackgroundAppearance::Transparent,
                ..Default::default()
            },
            move |window, cx| {
                window.on_next_frame(move |window, _| {
                    let pending: Result<_> = (|| {
                        let mut surface = Surface::new(window, &renderer.surface, texture)?;
                        surface.set_rendered_headroom(300. / REFERENCE_WHITE);
                        println!("{}", surface.presentation_details());
                        let rect = Rect {
                            x: 12.,
                            y: 12.,
                            width: 192.,
                            height: 96.,
                        };
                        let uv = Rect {
                            x: 0.,
                            y: 0.,
                            width: 1.,
                            height: 1.,
                        };
                        // Exercise a fractional viewport even on integer-scaled desktops.
                        let fractional = surface.child.viewport.is_some();
                        let scale = if fractional {
                            1.25
                        } else {
                            f64::from(window.scale_factor())
                        };
                        let geometry = Geometry::new(rect, rect, rect, uv, scale)
                            .context("Invalid smoke test geometry")?;
                        ensure!(
                            surface.paint(geometry, scale)?,
                            "HDR frame was not submitted"
                        );
                        if fractional {
                            assert_eq!((surface.config.width, surface.config.height), (240, 120));
                        }
                        Ok((surface, geometry, scale))
                    })();
                    window.on_next_frame(move |_, cx| {
                        *output.borrow_mut() =
                            Some(pending.and_then(|(mut surface, geometry, scale)| {
                                surface.poll_output();
                                println!("Wayland luminance: {:?}", surface.output_luminance());
                                surface.hide();
                                ensure!(
                                    !surface.stage_frame(&dv_texture)?,
                                    "Hidden surface accepted a staged frame"
                                );
                                ensure!(
                                    surface.paint(geometry, scale)?,
                                    "HDR underlay did not resume"
                                );
                                ensure!(
                                    surface.stage_frame(&dv_texture)?,
                                    "DV frame was not staged"
                                );
                                surface.set_rendered_headroom(600. / REFERENCE_WHITE);
                                surface.adopt_stage()
                            }));
                        cx.quit();
                    });
                });
                cx.new(|_| Background)
            },
        )
        .expect("create Wayland smoke test window");
    });
    result
        .borrow_mut()
        .take()
        .context("Wayland smoke test did not render")?
}

fn underlay_bounds(rect: Rect) -> (i32, i32, u32, u32) {
    let x = rect.x.floor();
    let y = rect.y.floor();
    (
        x as i32,
        y as i32,
        ((rect.x + rect.width).ceil() - x) as u32,
        ((rect.y + rect.height).ceil() - y) as u32,
    )
}

#[cfg(test)]
#[test]
fn hdr_underlay_covers_fractional_canvas_edges() {
    assert_eq!(
        underlay_bounds(Rect {
            x: 13.5,
            y: 27.25,
            width: 640.,
            height: 360.
        }),
        (13, 27, 641, 361)
    );
    assert_eq!(
        underlay_bounds(Rect {
            x: 13.,
            y: 27.,
            width: 640.,
            height: 360.
        }),
        (13, 27, 640, 360)
    );
}

fn raster_size(w: u32, h: u32, scale: f64, viewport: bool) -> (u32, u32, u32) {
    if viewport {
        // Render at the compositor's fractional scale instead of rounding the
        // scale itself up (e.g. 1.25 -> 2 would rasterize 2.56x as many pixels).
        (
            (f64::from(w) * scale).ceil() as u32,
            (f64::from(h) * scale).ceil() as u32,
            1,
        )
    } else {
        let scale = scale.ceil() as u32;
        (w * scale, h * scale, scale)
    }
}

#[cfg(test)]
#[test]
fn hdr_raster_uses_fractional_scale_with_viewporter() {
    assert_eq!(raster_size(800, 450, 1.25, true), (1000, 563, 1));
    assert_eq!(raster_size(800, 450, 1.25, false), (1600, 900, 2));
    assert_eq!(raster_size(800, 450, 2., true), (1600, 900, 1));
}

impl Surface {
    pub(super) fn new(window: &Window, setup: &Setup, texture: Texture) -> Result<Self> {
        let (display, parent) = handles(window).context("No Wayland preview window")?;
        // SAFETY: GPUI owns this display and parent, not this backend. All usage
        // is UI-thread only. The controller drops the child on preview close.
        let backend = unsafe { Backend::from_foreign_display(display.display.as_ptr().cast()) };
        let conn = Connection::from_backend(backend);
        let parent_id = unsafe {
            ObjectId::from_ptr(
                wl_surface::WlSurface::interface(),
                parent.surface.as_ptr().cast(),
            )
        }?;
        let parent = wl_surface::WlSurface::from_id(&conn, parent_id)?;
        let (globals, events) = registry_queue_init::<WaylandEvents>(&conn)?;
        let qh = events.handle();
        let compositor: wl_compositor::WlCompositor = globals.bind(&qh, 3..=3, ())?;
        let subcompositor: wl_subcompositor::WlSubcompositor = globals.bind(&qh, 1..=1, ())?;
        let surface = compositor.create_surface(&qh, ());
        let empty = compositor.create_region(&qh, ());
        surface.set_input_region(Some(&empty));
        empty.destroy();
        let role = subcompositor.get_subsurface(&surface, &parent, &qh, ());
        // GPUI draws menus and tooltips in the parent surface. Keep them
        // above the HDR video even when they overlap the transparent canvas.
        role.place_below(&parent);
        role.set_desync();
        subcompositor.destroy();
        let viewport = globals
            .bind::<wp_viewporter::WpViewporter, _, _>(&qh, 1..=1, ())
            .ok()
            .map(|manager| {
                let viewport = manager.get_viewport(&surface, &qh, ());
                manager.destroy();
                viewport
            });
        let mut event_state = WaylandEvents::default();
        let feedback = globals
            .bind::<wp_color_manager_v1::WpColorManagerV1, _, _>(&qh, 1..=2, ())
            .ok()
            .map(|manager| {
                // Ask for the parent window's output preference. Do not set a
                // description on either surface; Vulkan owns PQ signaling.
                let feedback = manager.get_surface_feedback(&parent, &qh, ());
                manager.destroy();
                event_state.luminance.request(&feedback, &qh);
                feedback
            });
        globals.destroy();
        let child = Child {
            role,
            surface,
            viewport,
            feedback,
            events,
            event_state,
        };
        child.events.flush()?;
        let child_handle = WaylandWindowHandle::new(
            std::ptr::NonNull::new(child.surface.id().as_ptr().cast())
                .context("Missing Wayland child handle")?,
        );
        // SAFETY: the child keeps both handles alive until swapchain is dropped.
        let swapchain = unsafe {
            setup
                .instance
                .create_surface_unsafe(SurfaceTargetUnsafe::RawHandle {
                    raw_display_handle: Some(RawDisplayHandle::Wayland(display)),
                    raw_window_handle: RawWindowHandle::Wayland(child_handle),
                })
        }?;
        let caps = swapchain.get_capabilities(&setup.adapter);
        let adapter_info = setup.adapter.get_info();
        let format = pq_format(&caps).with_context(|| {
            format!(
                "Wayland/Vulkan did not advertise a 10-bit or float BT.2100 PQ surface on {} ({}). Surface formats: {:?}",
                adapter_info.name, adapter_info.driver_info, caps.format_capabilities
            )
        })?;
        let device = setup.device.clone();
        let pipeline = canvas_pipeline(setup, format)?;
        let sampler = device.create_sampler(&SamplerDescriptor {
            min_filter: FilterMode::Linear,
            mag_filter: FilterMode::Linear,
            ..Default::default()
        });
        let config = SurfaceConfiguration {
            usage: TextureUsages::RENDER_ATTACHMENT,
            format,
            width: 0,
            height: 0,
            present_mode: PresentMode::Fifo,
            desired_maximum_frame_latency: 2,
            alpha_mode: CompositeAlphaMode::Auto,
            view_formats: vec![],
            color_space: SurfaceColorSpace::Bt2100Pq,
        };
        let presentation_details = format!(
            "Wayland / Vulkan · {format:?} · {:?}\n{} ({})",
            config.present_mode, adapter_info.name, adapter_info.driver_info,
        );
        let hdr_metadata = Metadata::new(&device);
        Ok(Self {
            staged: None,
            swapchain,
            child,
            device,
            queue: setup.queue.clone(),
            pipeline,
            sampler,
            params: None,
            config,
            hdr_metadata,
            rendered_headroom: None,
            presentation_details,
            texture,
            dirty: true,
            hidden: false,
            layout: None,
            buffer_scale: 0,
            viewport_size: None,
            geometry: None,
        })
    }

    pub(super) fn set_rendered_headroom(&mut self, headroom: f64) {
        self.rendered_headroom = Some(headroom);
    }

    pub(super) fn presentation_details(&self) -> &str {
        &self.presentation_details
    }

    pub(super) fn output_luminance(&self) -> Option<luminance::OutputLuminance> {
        self.child.event_state.luminance.output()
    }

    pub(super) fn poll_output(&mut self) {
        let child = &mut self.child;
        // GPUI owns display reads. Only drain this object's queue and flush
        // follow-up requests; never issue a compositor roundtrip per frame.
        if child.feedback.is_some() {
            let _ = child.events.dispatch_pending(&mut child.event_state);
            let _ = child.events.flush();
        }
    }

    pub(super) fn detach(&mut self) {
        self.cancel_stage();
    }
    pub(super) fn hide(&mut self) {
        if !self.hidden {
            self.cancel_stage();
            // The opaque SDR canvas in the parent covers the old image.
            self.hidden = true;
            self.geometry = None;
        }
    }
    pub(super) fn completed(&self) -> bool {
        true
    } // Queue ordering, not a CPU-side GPU wait.
    pub(super) fn has_staged_frame(&self) -> bool {
        self.staged.is_some()
    }
    pub(super) fn cancel_stage(&mut self) {
        if self.staged.take().is_some() {
            // Reconfigure after discarding an acquired Vulkan image.
            self.config.width = 0;
            self.geometry = None;
            self.dirty = true;
        }
    }
    pub(super) fn replace_texture(&mut self, texture: Texture) -> Result<()> {
        self.cancel_stage();
        self.texture = texture;
        self.geometry = None;
        self.dirty = true;
        Ok(())
    }

    pub(super) fn paint(&mut self, geometry: Geometry, scale: f64) -> Result<bool> {
        if self.staged.is_some() {
            return Ok(false);
        }
        self.child
            .events
            .dispatch_pending(&mut self.child.event_state)?;
        // wl_subsurface positions and buffer scales are integral. Map the
        // logical bounds to integral pixels before applying that scale.
        let g = geometry.visible;
        // Round outward so no strip of desktop shows through the canvas.
        // The opaque UI above the underlay masks the fractional overhang.
        let (x, y, w, h) = underlay_bounds(g);
        let (width, height, buffer_scale) = raster_size(w, h, scale, self.child.viewport.is_some());
        let max = self.device.limits().max_texture_dimension_2d;
        ensure!(
            width <= max
                && height <= max
                && u64::from(width) * u64::from(height) <= 16 * 1024 * 1024,
            "HDR canvas exceeds swapchain size limit"
        );
        if self.layout != Some(geometry) || self.hidden {
            self.child.role.set_position(x, y);
            self.dirty = true;
        }
        if let Some(viewport) = &self.child.viewport
            && self.viewport_size != Some((w, h))
        {
            viewport.set_destination(w as i32, h as i32);
            self.viewport_size = Some((w, h));
            self.dirty = true;
        }
        if self.buffer_scale != buffer_scale {
            self.child.surface.set_buffer_scale(buffer_scale as i32);
            self.buffer_scale = buffer_scale;
            self.dirty = true;
        }
        if self.config.width != width || self.config.height != height {
            self.config.width = width;
            self.config.height = height;
            checked(&self.device, || {
                self.swapchain.configure(&self.device, &self.config)
            })?;
            if let Some(metadata) = &mut self.hdr_metadata {
                metadata.reset();
            }
            self.dirty = true;
        }
        if !self.dirty {
            return Ok(true);
        }
        // Adjust the normalized image transform to the rounded child rectangle.
        let mut rounded = geometry;
        let p = &mut rounded.uniforms.image;
        p[0] = ((f64::from(p[0]) * g.width + g.x - f64::from(x)) / f64::from(w)) as f32;
        p[1] = ((f64::from(p[1]) * g.height + g.y - f64::from(y)) / f64::from(h)) as f32;
        p[2] *= (g.width / f64::from(w)) as f32;
        p[3] *= (g.height / f64::from(h)) as f32;
        let uniforms = rounded.uniforms;
        if !self.params.as_ref().is_some_and(|(image, source, _)| {
            *image == uniforms.image && *source == uniforms.source
        }) {
            let buffer = checked(&self.device, || canvas_params(&self.device, rounded))?;
            self.params = Some((uniforms.image, uniforms.source, buffer));
        }
        let target = self.draw(&self.texture)?;
        self.present(target)?;
        self.hidden = false;
        self.dirty = false;
        // Store the precise transform used by the swapchain for staged frames.
        self.geometry = Some(rounded);
        self.layout = Some(geometry);
        Ok(true)
    }

    pub(super) fn stage_frame(&mut self, texture: &Texture) -> Result<bool> {
        if self.geometry.is_none() || self.hidden || self.dirty {
            return Ok(false);
        }
        self.staged = Some((self.draw(texture)?, texture.clone()));
        Ok(true)
    }
    pub(super) fn adopt_stage(&mut self) -> Result<()> {
        let (target, texture) = self.staged.take().context("Missing staged HDR image")?;
        self.present(target)?;
        self.texture = texture;
        Ok(())
    }

    fn present(&mut self, target: SurfaceTexture) -> Result<()> {
        if let (Some(metadata), Some(headroom)) = (&mut self.hdr_metadata, self.rendered_headroom) {
            metadata.apply(&self.swapchain, headroom);
        }
        checked(&self.device, || self.queue.present(target))
    }

    fn draw(&self, texture: &Texture) -> Result<SurfaceTexture> {
        let (_, _, params) = self.params.as_ref().context("Missing HDR canvas layout")?;
        checked(&self.device, || -> Result<_> {
            let target = match self.swapchain.get_current_texture() {
                CurrentSurfaceTexture::Success(texture)
                | CurrentSurfaceTexture::Suboptimal(texture) => texture,
                // The Vulkan acquisition call may already have waited for a
                // drawable; don't repeatedly block the UI on a stalled swapchain.
                issue => anyhow::bail!("HDR swapchain unavailable: {issue:?}"),
            };
            self.queue.submit([encode_canvas(
                &self.device,
                &self.pipeline,
                &self.sampler,
                texture,
                &target.texture,
                params,
            )]);
            Ok(target)
        })?
    }
}

struct CanvasPipeline {
    render: RenderPipeline,
    bindings: BindGroupLayout,
}

fn canvas_pipeline(setup: &Setup, format: TextureFormat) -> Result<CanvasPipeline> {
    let device = &setup.device;
    checked(device, || {
        let bindings = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("HDR canvas inputs"),
            entries: &[
                BindGroupLayoutEntry {
                    binding: 0,
                    visibility: ShaderStages::VERTEX_FRAGMENT,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: BufferSize::new(48),
                    },
                    count: None,
                },
                // Vertices query dimensions; fragments sample with linear filtering.
                BindGroupLayoutEntry {
                    binding: 1,
                    visibility: ShaderStages::VERTEX_FRAGMENT,
                    ty: BindingType::Texture {
                        sample_type: TextureSampleType::Float { filterable: true },
                        view_dimension: TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 2,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Sampler(SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            bind_group_layouts: &[Some(&bindings)],
            ..Default::default()
        });
        let render = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("BT.2100 PQ preview"),
            layout: Some(&layout),
            vertex: VertexState {
                module: &setup.canvas,
                entry_point: Some("vertex"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(FragmentState {
                module: &setup.canvas,
                entry_point: Some("fragment"),
                compilation_options: Default::default(),
                targets: &[Some(ColorTargetState {
                    format,
                    blend: None,
                    write_mask: ColorWrites::ALL,
                })],
            }),
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        CanvasPipeline { render, bindings }
    })
}

fn canvas_params(device: &Device, geometry: Geometry) -> Buffer {
    device.create_buffer_init(&util::BufferInitDescriptor {
        label: None,
        usage: BufferUsages::UNIFORM,
        contents: bytemuck::cast_slice(&[
            geometry.uniforms.image,
            geometry.uniforms.source,
            [REFERENCE_WHITE as f32, 0., 0., 0.],
        ]),
    })
}

fn encode_canvas(
    device: &Device,
    pipeline: &CanvasPipeline,
    sampler: &Sampler,
    texture: &Texture,
    target: &Texture,
    uniform: &Buffer,
) -> CommandBuffer {
    let view = texture.create_view(&Default::default());
    let bindings = device.create_bind_group(&BindGroupDescriptor {
        label: None,
        layout: &pipeline.bindings,
        entries: &[
            BindGroupEntry {
                binding: 0,
                resource: uniform.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 1,
                resource: BindingResource::TextureView(&view),
            },
            BindGroupEntry {
                binding: 2,
                resource: BindingResource::Sampler(sampler),
            },
        ],
    });
    let drawable = target.create_view(&Default::default());
    let mut commands = device.create_command_encoder(&Default::default());
    {
        let mut pass = commands.begin_render_pass(&RenderPassDescriptor {
            color_attachments: &[Some(RenderPassColorAttachment {
                view: &drawable,
                depth_slice: None,
                resolve_target: None,
                ops: Operations {
                    load: LoadOp::Clear(Color::BLACK),
                    store: StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        pass.set_pipeline(&pipeline.render);
        pass.set_bind_group(0, &bindings, &[]);
        pass.draw(0..3, 0..1);
    }
    commands.finish()
}

#[cfg(test)]
mod gpu_tests;
