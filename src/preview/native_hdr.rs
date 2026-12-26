//! Per-preview native HDR with SDR fallback.
#[cfg(not(target_os = "linux"))]
use {crate::video::DisplayHeadroom, gpui_kit::Window};

#[cfg(target_os = "linux")]
use linux_surface::{display_status, headroom};
#[cfg(target_os = "linux")]
pub(super) fn uses_underlay(window: &gpui_kit::Window) -> bool {
    linux_surface::uses_underlay(window)
}

#[cfg(not(target_os = "linux"))]
pub(super) fn display_status(window: &Window) -> String {
    headroom(window).map(DisplayHeadroom::describe).unwrap_or_else(||
        "Display EDR headroom unavailable. Current preview remains SDR; native HDR is not active.".into())
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn headroom(_: &Window) -> Option<DisplayHeadroom> {
    None
}

#[cfg(target_os = "macos")]
fn headroom(window: &Window) -> Option<DisplayHeadroom> {
    use objc2::runtime::NSObjectProtocol;
    use objc2::{MainThreadMarker, sel};
    use objc2_app_kit::NSView;
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let _main = MainThreadMarker::new()?;
    let handle = HasWindowHandle::window_handle(window).ok()?;
    let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
        return None;
    };
    // SAFETY: GPUI's borrowed AppKit handle is an NSView, valid for this
    // window borrow. All AppKit access remains synchronous on the main thread.
    let view = unsafe { handle.ns_view.cast::<NSView>().as_ref() };
    let screen = view.window()?.screen()?;
    if !screen.respondsToSelector(sel!(maximumExtendedDynamicRangeColorComponentValue))
        || !screen.respondsToSelector(sel!(
            maximumPotentialExtendedDynamicRangeColorComponentValue
        ))
    {
        return None;
    }
    let reference = if screen.respondsToSelector(sel!(
        maximumReferenceExtendedDynamicRangeColorComponentValue
    )) {
        screen.maximumReferenceExtendedDynamicRangeColorComponentValue()
    } else {
        0.
    };
    DisplayHeadroom::new(
        screen.maximumExtendedDynamicRangeColorComponentValue(),
        screen.maximumPotentialExtendedDynamicRangeColorComponentValue(),
        reference,
    )
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
mod controller;
#[cfg(any(test, target_os = "macos", target_os = "linux"))]
mod geometry;
#[cfg(target_os = "linux")]
mod linux_surface;
#[cfg(target_os = "macos")]
mod metal;
#[cfg(any(test, target_os = "macos", target_os = "linux"))]
mod policy;
#[cfg(target_os = "macos")]
mod surface;
#[cfg(target_os = "linux")]
mod vulkan_hdr_metadata;
#[cfg(target_os = "linux")]
mod wgpu_renderer;
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(super) use controller::Controller;
#[cfg(test)]
pub(super) use controller::active_label;

/// DV motion requires a separate per-preview user opt-in. Streaming frames
/// are prepared by the joined source pipeline, never by paused-frame warmup.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Playback {
    Paused,
    Ordinary,
    ExperimentalDovi,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum FrameProgress {
    Wait,
    Ready,
    Seed,
    Fallback,
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub(super) struct FramePlan {
    pub id: u64,
}
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub(super) struct FrameCandidate;
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
impl FramePlan {
    pub(super) fn prepare(
        self,
        _: std::sync::Arc<crate::video::VideoFrame>,
    ) -> anyhow::Result<Option<FrameCandidate>> {
        Ok(None)
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
#[derive(Default)]
pub(super) struct Controller;
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
impl Controller {
    pub(super) fn install_close(&self, _: &Window, _: &gpui_kit::App) {}
    pub(super) fn close(&mut self) {}
    pub(super) fn frame_plan(
        &mut self,
        _: crate::video::DisplayMode,
        _: Playback,
        _: &Window,
    ) -> Option<FramePlan> {
        None
    }
    pub(super) fn cancel_frame(&mut self, _: u64) {}
    pub(super) fn cancel_pending_frames(&mut self) {}
    pub(super) fn fail_frame(&mut self, _: u64, _: String) {}
    pub(super) fn progress_frame(
        &mut self,
        _: &mut FrameCandidate,
        _: bool,
        _: bool,
        _: &Window,
    ) -> anyhow::Result<FrameProgress> {
        Ok(FrameProgress::Fallback)
    }
    pub(super) fn commit_frame(
        &mut self,
        _: FrameCandidate,
        _: &std::sync::Arc<crate::video::VideoFrame>,
        _: FrameProgress,
    ) -> anyhow::Result<()> {
        Ok(())
    }
    pub(super) fn active(&self) -> bool {
        false
    }
    pub(super) fn snapshot_headroom(
        &self,
        _: &std::sync::Arc<crate::video::VideoFrame>,
        _: crate::video::DisplayMode,
    ) -> Option<f64> {
        None
    }
    pub(super) fn requested(&self) -> bool {
        false
    }
    pub(super) fn toggle<T: 'static>(&mut self, _: &mut gpui_kit::Context<T>) {}
    pub(super) fn source_changed(&mut self, _: Option<&std::sync::Arc<crate::video::VideoFrame>>) {}
    pub(super) fn sync<T: 'static>(
        &mut self,
        _: Option<&std::sync::Arc<crate::video::VideoFrame>>,
        _: crate::video::DisplayMode,
        _: bool,
        _: Playback,
        _: &mut Window,
        _: &mut gpui_kit::Context<T>,
    ) {
    }
    pub(super) fn notice(&self, window: &Window) -> String {
        display_status(window)
    }
    pub(super) fn paint_hook<T: 'static>(
        &self,
        _: gpui_kit::Size<gpui_kit::Pixels>,
        _: [f64; 4],
        _: &gpui_kit::Context<T>,
    ) -> Option<gpui_kit::AnyElement> {
        None
    }
}

pub(super) fn image<T: 'static>(
    controller: &Controller,
    image: std::sync::Arc<gpui_kit::RenderImage>,
    natural: gpui_kit::Size<gpui_kit::Pixels>,
    uv: [f64; 4],
    cx: &gpui_kit::Context<T>,
) -> gpui_kit::Div {
    image_content(
        image,
        controller.active(),
        controller.paint_hook(natural, uv, cx),
    )
}
fn image_content(
    image: std::sync::Arc<gpui_kit::RenderImage>,
    native_active: bool,
    hook: Option<gpui_kit::AnyElement>,
) -> gpui_kit::Div {
    use gpui_kit::{prelude::FluentBuilder, *};
    div()
        .relative()
        .flex_shrink_0()
        .min_w_0()
        .min_h_0()
        // Opacity zero still calls paint_image and uploads to GPUI's 8-bit
        // atlas. Keep identical outer geometry, but omit that image entirely.
        // Correct CPU fallback remains retained for suspension/failure/off.
        .when(!native_active, |view| {
            view.child(img(image).object_fit(ObjectFit::Contain).size_full())
        })
        .children(hook)
}
#[cfg(test)]
mod image_tests;
