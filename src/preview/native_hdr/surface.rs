//! Per-preview native float underlay. Main-thread ownership only.
#[cfg(test)]
mod tests;
use super::geometry::Geometry;
use anyhow::{Context, Result, ensure};
use gpui_kit::Window;
use objc2::{
    MainThreadMarker, MainThreadOnly, define_class, msg_send, rc::Retained, runtime::ProtocolObject,
};
use objc2_app_kit::{NSView, NSWindowOrderingMode};
use objc2_foundation::{NSObjectProtocol, NSPoint, NSRect, NSSize, NSString};
use objc2_metal::*;
use objc2_quartz_core::{CAMetalDrawable, CAMetalLayer};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::ptr::NonNull;

define_class!(
    // NSView has no special subclass invariants; callbacks never capture Rust state.
    #[unsafe(super = NSView)]
    #[thread_kind = MainThreadOnly]
    #[name = "VsideHDRCanvasUnderlay"]
    struct UnderlayView;
    unsafe impl NSObjectProtocol for UnderlayView {}
    impl UnderlayView {
        #[unsafe(method(hitTest:))]
        fn hit_test(&self,_point:NSPoint)->*mut NSView {std::ptr::null_mut()}
        #[unsafe(method(acceptsFirstResponder))]
        fn accepts_first_responder(&self)->bool {false}
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self)->bool {true}
    }
);

pub(super) struct Setup {
    device: Retained<ProtocolObject<dyn MTLDevice>>,
    queue: Retained<ProtocolObject<dyn MTLCommandQueue>>,
    pipeline: Retained<ProtocolObject<dyn MTLRenderPipelineState>>,
}
impl Setup {
    /// Metal-only work; prepare on a worker before creating AppKit views.
    pub(super) fn new(device: Retained<ProtocolObject<dyn MTLDevice>>) -> Result<Self> {
        let options = MTLCompileOptions::new();
        #[allow(deprecated)] // macOS 11 compatibility.
        options.setFastMathEnabled(false);
        options.setLanguageVersion(MTLLanguageVersion::Version2_3);
        let library = device
            .newLibraryWithSource_options_error(
                &NSString::from_str(include_str!("surface.metal")),
                Some(&options),
            )
            .map_err(|e| anyhow::anyhow!("Canvas shader: {e}"))?;
        let descriptor = MTLRenderPipelineDescriptor::new();
        let vertex = library
            .newFunctionWithName(&NSString::from_str("canvas_vertex"))
            .context("Missing canvas vertex shader")?;
        let fragment = library
            .newFunctionWithName(&NSString::from_str("canvas_fragment"))
            .context("Missing canvas fragment shader")?;
        descriptor.setVertexFunction(Some(&vertex));
        descriptor.setFragmentFunction(Some(&fragment));
        // SAFETY: attachment zero matches the single float target.
        unsafe { descriptor.colorAttachments().objectAtIndexedSubscript(0) }
            .setPixelFormat(MTLPixelFormat::RGBA16Float);
        let pipeline = device
            .newRenderPipelineStateWithDescriptor_error(&descriptor)
            .map_err(|e| anyhow::anyhow!("Canvas pipeline: {e}"))?;
        let queue = device
            .newCommandQueueWithMaxCommandBufferCount(2)
            .context("Creating canvas queue")?;
        Ok(Self {
            device,
            queue,
            pipeline,
        })
    }
}

struct Stage {
    texture: Retained<ProtocolObject<dyn MTLTexture>>,
    drawable: Retained<ProtocolObject<dyn CAMetalDrawable>>,
    command: Retained<ProtocolObject<dyn MTLCommandBuffer>>,
    geometry: Geometry,
}

pub(super) struct Surface {
    view: Retained<UnderlayView>,
    root: Option<Retained<NSView>>,
    layer: Retained<CAMetalLayer>,
    queue: Retained<ProtocolObject<dyn MTLCommandQueue>>,
    pipeline: Retained<ProtocolObject<dyn MTLRenderPipelineState>>,
    texture: Retained<ProtocolObject<dyn MTLTexture>>,
    flight: Option<Retained<ProtocolObject<dyn MTLCommandBuffer>>>,
    flight_current: bool,
    raster_geometry: Option<Geometry>,
    stage: Option<Stage>,
    ready: Option<(Retained<ProtocolObject<dyn CAMetalDrawable>>, Geometry)>,
    pub(super) geometry: Option<Geometry>,
    requested_geometry: Option<Geometry>,
}
impl Surface {
    pub(super) fn new(
        window: &Window,
        setup: &Setup,
        texture: Retained<ProtocolObject<dyn MTLTexture>>,
    ) -> Result<Self> {
        use objc2_core_graphics::{CGColorSpace, kCGColorSpaceExtendedLinearDisplayP3};
        let device = &setup.device;
        ensure!(
            device.registryID() == texture.device().registryID(),
            "Native HDR texture/device mismatch"
        );
        let main = MainThreadMarker::new().context("Native canvas requires main thread")?;
        let handle = HasWindowHandle::window_handle(window)
            .map_err(|e| anyhow::anyhow!("Native handle: {e}"))?;
        let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
            anyhow::bail!("Not an AppKit window");
        };
        // SAFETY: borrowed GPUI AppKit handle is a live NSView on the main thread.
        let root = unsafe { Retained::retain(handle.ns_view.cast::<NSView>().as_ptr()) }
            .context("Missing native root")?;
        // SAFETY: main-thread hierarchy access; retain parent during insertion.
        let parent = unsafe { root.superview() }.context("Missing native root parent")?;
        let frame = NSRect::new(NSPoint::new(0., 0.), NSSize::new(1., 1.));
        // SAFETY: initialize this main-thread NSView subclass using NSView's designated initializer.
        let view: Retained<UnderlayView> =
            unsafe { msg_send![UnderlayView::alloc(main),initWithFrame:frame] };
        let layer = CAMetalLayer::new();
        layer.setDevice(Some(device));
        layer.setPixelFormat(MTLPixelFormat::RGBA16Float);
        // SAFETY: named space available before macOS 11 deployment minimum.
        let space = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceExtendedLinearDisplayP3 }))
            .context("Missing linear P3 color space")?;
        layer.setColorspace(Some(&space));
        layer.setWantsExtendedDynamicRangeContent(true);
        // Displayed + compositor-retiring + one staged candidate. Two buffers
        // made nextDrawable block for a refresh interval on the GUI thread.
        // This does not increase the one-candidate frame-request bound.
        layer.setMaximumDrawableCount(3);
        layer.setOpaque(true);
        layer.setMasksToBounds(true);
        view.setWantsLayer(true);
        view.setLayer(Some(&layer));
        view.setHidden(true);
        let pipeline = setup.pipeline.clone();
        let queue = setup.queue.clone();
        // Mount only after every fallible setup step succeeds; failed setup
        // must not leave an orphan native view or an EDR request behind.
        parent.addSubview_positioned_relativeTo(&view, NSWindowOrderingMode::Below, Some(&root));
        Ok(Self {
            view,
            root: Some(root),
            layer,
            queue,
            pipeline,
            texture,
            flight: None,
            flight_current: false,
            raster_geometry: None,
            stage: None,
            ready: None,
            geometry: None,
            requested_geometry: None,
        })
    }
    pub(super) fn paint(&mut self, geometry: Geometry, scale: f64) -> Result<bool> {
        // Track requested layout separately from the layout actually applied
        // to the view/layer. A pending stage must not resize its drawable, nor
        // may a later cancelled stage treat unapplied layout as applied.
        self.requested_geometry = Some(geometry);
        // Only one candidate may be staged, regardless of the layer pool size.
        if self.stage.is_some() {
            return Ok(false);
        }
        let Some(root) = self.root.as_ref() else {
            return Ok(false);
        };
        // SAFETY: all hierarchy operations run on main thread with retained views.
        let parent = unsafe { root.superview() }.context("Canvas parent closed")?;
        // GPUI uses top-left coordinates even though its NSView is unflipped.
        // Convert to that view's actual Cocoa coordinates before AppKit's
        // ancestor conversion; otherwise top content is clipped and a gap opens below.
        let bounds = root.bounds();
        let r = geometry.visible.cocoa(
            super::geometry::Rect {
                x: bounds.origin.x,
                y: bounds.origin.y,
                width: bounds.size.width,
                height: bounds.size.height,
            },
            root.isFlipped(),
        );
        let frame = parent.convertRect_fromView(
            NSRect::new(NSPoint::new(r.x, r.y), NSSize::new(r.width, r.height)),
            Some(root),
        );
        if self.view.frame() != frame {
            self.view.setFrame(frame);
        }
        self.geometry = Some(geometry);
        if self.layer.contentsScale() != scale {
            self.layer.setContentsScale(scale);
        }
        let drawable_size = NSSize::new(geometry.pixels.0 as f64, geometry.pixels.1 as f64);
        if self.layer.drawableSize() != drawable_size {
            self.layer.setDrawableSize(drawable_size);
        }
        if let Some(flight) = self.flight.as_ref() {
            ensure!(
                flight.status() != MTLCommandBufferStatus::Error,
                "Canvas GPU failed: {:?}",
                flight.error()
            );
            if flight.status() != MTLCommandBufferStatus::Completed {
                return Ok(false);
            }
        }
        if let Some((drawable, prepared_geometry)) = self.ready.take()
            && geometry == prepared_geometry
        {
            drawable.present();
            self.view.setHidden(false);
            self.raster_geometry = Some(geometry);
            return Ok(true);
        }
        // Only a successfully completed raster with matching geometry may be
        // reused. Do not confuse last requested layout with last submitted
        // layout: resize can occur while an older command is still running.
        if self.completed() && self.raster_geometry == Some(geometry) && !self.view.isHidden() {
            return Ok(true);
        }
        // Changed layout drops the unpresented drawable; render the same
        // immutable source texture with current geometry instead.
        let Some(drawable) = self.layer.nextDrawable() else {
            return Ok(false);
        };
        let command = self.encode(&drawable, &self.texture, geometry)?;
        command.presentDrawable(ProtocolObject::from_ref(&*drawable));
        command.commit();
        self.flight = Some(command);
        self.flight_current = true;
        self.raster_geometry = Some(geometry);
        self.view.setHidden(false);
        Ok(true)
    }
    fn encode(
        &self,
        drawable: &ProtocolObject<dyn CAMetalDrawable>,
        texture: &ProtocolObject<dyn MTLTexture>,
        geometry: Geometry,
    ) -> Result<Retained<ProtocolObject<dyn MTLCommandBuffer>>> {
        let pass = MTLRenderPassDescriptor::new();
        // SAFETY: single valid attachment matching layer and render pipeline.
        let attachment = unsafe { pass.colorAttachments().objectAtIndexedSubscript(0) };
        attachment.setTexture(Some(&drawable.texture()));
        attachment.setLoadAction(MTLLoadAction::Clear);
        attachment.setStoreAction(MTLStoreAction::Store);
        attachment.setClearColor(MTLClearColor {
            red: 0.005,
            green: 0.005,
            blue: 0.005,
            alpha: 1.,
        });
        let command = self
            .queue
            .commandBuffer()
            .context("Creating canvas command")?;
        let encoder = command
            .renderCommandEncoderWithDescriptor(&pass)
            .context("Creating canvas encoder")?;
        encoder.setRenderPipelineState(&self.pipeline);
        // SAFETY: checked 48-byte repr(C) uniforms copied immediately; immutable
        // source texture and drawable are retained through GPU completion.
        unsafe {
            encoder.setFragmentBytes_length_atIndex(
                NonNull::from(&geometry.uniforms).cast(),
                std::mem::size_of_val(&geometry.uniforms),
                0,
            );
            encoder.setFragmentTexture_atIndex(Some(texture), 0);
            encoder.drawPrimitives_vertexStart_vertexCount(MTLPrimitiveType::Triangle, 0, 3);
        }
        encoder.endEncoding();
        Ok(command)
    }
    pub(super) fn stage_frame(
        &mut self,
        texture: &Retained<ProtocolObject<dyn MTLTexture>>,
    ) -> Result<bool> {
        if self.stage.is_some() {
            return self.stage_ready();
        }
        if self.ready.is_some() {
            return Ok(false);
        }
        if let Some(flight) = self.flight.as_ref() {
            ensure!(
                flight.status() != MTLCommandBufferStatus::Error,
                "Native presentation failed: {:?}",
                flight.error()
            );
            if flight.status() != MTLCommandBufferStatus::Completed {
                return Ok(false);
            }
        }
        ensure!(
            texture.device().registryID() == self.texture.device().registryID(),
            "HDR GPU changed; reopen preview"
        );
        let geometry = self.geometry.context("Native geometry unavailable")?;
        let acquired = self.layer.nextDrawable();
        let Some(drawable) = acquired else {
            return Ok(false);
        };
        let command = self.encode(&drawable, texture, geometry)?;
        let hold = drawable.clone();
        let completed = block2::RcBlock::new(
            move |_: std::ptr::NonNull<ProtocolObject<dyn MTLCommandBuffer>>| {
                let _keep_alive = &hold;
            },
        );
        // SAFETY: Metal copies this completion block. It retains only a Metal
        // drawable, not an NSView or mutable GUI state; retain/release is safe
        // on Metal's completion thread. Cancellation/close cannot return the
        // unpresented drawable to its pool while GPU writes are in flight.
        unsafe {
            command.addCompletedHandler(block2::RcBlock::as_ptr(&completed));
        }
        command.commit(); // No present yet: keep the last accepted frame visible.
        self.stage = Some(Stage {
            texture: texture.clone(),
            drawable,
            command,
            geometry,
        });
        self.stage_ready()
    }
    fn stage_ready(&self) -> Result<bool> {
        let Some(stage) = self.stage.as_ref() else {
            return Ok(false);
        };
        ensure!(
            stage.command.status() != MTLCommandBufferStatus::Error,
            "Native candidate failed: {:?}",
            stage.command.error()
        );
        Ok(stage.command.status() == MTLCommandBufferStatus::Completed)
    }
    pub(super) fn adopt_stage(&mut self) -> Result<()> {
        ensure!(self.stage_ready()?, "Native candidate not ready");
        let stage = self.stage.take().context("Native candidate missing")?;
        self.texture = stage.texture;
        self.flight = Some(stage.command);
        self.flight_current = true;
        self.raster_geometry = None;
        self.ready = Some((stage.drawable, stage.geometry));
        // Metadata/source adoption happens in the same main-thread update.
        // Do not hold a completed, matching raster until another GPUI paint:
        // that extra frame boundary throttled 1080p playback to ~30 commits/s.
        // Changed geometry keeps the old path: redraw safely on the next paint.
        if self
            .ready
            .as_ref()
            .is_some_and(|(_, g)| self.requested_geometry == Some(*g) && self.geometry == Some(*g))
        {
            let (drawable, g) = self.ready.take().context("Ready native raster missing")?;
            drawable.present();
            self.view.setHidden(false);
            self.raster_geometry = Some(g);
        }
        Ok(())
    }
    pub(super) fn has_staged_frame(&self) -> bool {
        self.stage.is_some()
    }
    pub(super) fn cancel_stage(&mut self) {
        self.stage = None;
    }

    pub(super) fn replace_texture(
        &mut self,
        texture: Retained<ProtocolObject<dyn MTLTexture>>,
    ) -> Result<()> {
        ensure!(
            self.texture.device().registryID() == texture.device().registryID(),
            "HDR GPU changed; reopen this preview to recreate the native surface"
        );
        self.cancel_stage();
        self.ready = None;
        self.texture = texture;
        self.raster_geometry = None;
        self.flight_current = false;
        Ok(())
    }
    pub(super) fn completed(&self) -> bool {
        self.flight_current
            && self
                .flight
                .as_ref()
                .is_some_and(|f| f.status() == MTLCommandBufferStatus::Completed)
    }
    pub(super) fn set_edr_requested(&self, enabled: bool) {
        self.layer.setWantsExtendedDynamicRangeContent(enabled);
    }
    pub(super) fn detach(&mut self) {
        self.stage = None;
        self.ready = None;
        self.view.removeFromSuperview();
        self.layer.setWantsExtendedDynamicRangeContent(false);
        self.root = None;
    }
}
impl Drop for Surface {
    fn drop(&mut self) {
        self.detach();
    }
}
