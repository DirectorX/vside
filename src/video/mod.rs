//! Renderer-independent video precision and source color descriptions.
mod color;
mod display;
mod dolby_vision;
mod frame;
mod headroom;
mod overrides;
mod workers;

pub(crate) use color::Transfer;
pub use color::{
    ColorMetadata, ColorTag, MetadataValue, SampleKind, SignalRange, SourceFamily, SourceFormat,
};
pub use display::{DisplayMode, DisplayTarget, Presentation, present};
pub(crate) use dolby_vision::DoviFidelity;
#[cfg(test)]
pub(crate) use dolby_vision::fixtures as dovi_fixtures;
pub(crate) use dolby_vision::reconstruct::OriginalCodes;
pub use frame::VideoFrame;
pub(crate) use frame::save_raster_snapshot;
pub use headroom::DisplayHeadroom;
pub(crate) use overrides::ColorOverrides;

#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(crate) use display::hdr::HdrTransform;
#[cfg(target_os = "macos")]
pub(crate) use display::hdr::HdrUniforms;
#[cfg(target_os = "linux")]
pub(crate) use display::hdr::REFERENCE_WHITE;
