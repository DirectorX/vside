//! Optional Vulkan WSI metadata for the rendered PQ image, not source passthrough.
use crate::video::REFERENCE_WHITE;
use anyhow::{Context, Result};
use ash::{ext::hdr_metadata, vk};
use wgpu::{Adapter, Device, DeviceDescriptor, Queue, Surface, hal::api::Vulkan};

pub(super) fn request_device(
    adapter: &Adapter,
    desc: &DeviceDescriptor<'_>,
) -> Result<(Device, Queue)> {
    // SAFETY: borrow only the live Vulkan adapter; the callback adds one
    // supported extension and leaves wgpu's queue, features and limits intact.
    let hal = unsafe { adapter.as_hal::<Vulkan>() }.context("Expected Vulkan HDR adapter")?;
    // SAFETY: this physical device was enumerated from the same live instance.
    let extensions = unsafe {
        hal.shared_instance()
            .raw_instance()
            .enumerate_device_extension_properties(hal.raw_physical_device())
    }
    .context("Enumerate Vulkan HDR device extensions")?;
    if !extensions
        .iter()
        .any(|ext| ext.extension_name_as_c_str().ok() == Some(hdr_metadata::NAME))
    {
        drop(hal);
        return Ok(pollster::block_on(adapter.request_device(desc))?);
    }
    let opened = unsafe {
        hal.open_with_callback(
            desc.required_features,
            &desc.required_limits,
            &desc.memory_hints,
            Some(Box::new(|args| {
                args.extensions.push(hdr_metadata::NAME);
            })),
        )
    }
    .context("Open Vulkan HDR device")?;
    drop(hal);
    // SAFETY: the HAL device was opened from this adapter with the same descriptor.
    Ok(unsafe { adapter.create_device_from_hal(opened, desc) }?)
}

pub(super) struct Metadata {
    extension: hdr_metadata::Device,
    applied: Option<u32>,
}

impl Metadata {
    pub(super) fn new(device: &Device) -> Option<Self> {
        // SAFETY: the loader is used only with the originating live device.
        let hal = unsafe { device.as_hal::<Vulkan>() }?;
        hal.enabled_device_extensions()
            .contains(&hdr_metadata::NAME)
            .then(|| Self {
                extension: hdr_metadata::Device::new(
                    hal.shared_instance().raw_instance(),
                    hal.raw_device(),
                ),
                applied: None,
            })
    }

    pub(super) fn reset(&mut self) {
        self.applied = None;
    }

    pub(super) fn apply(&mut self, surface: &Surface<'_>, headroom: f64) {
        let peak = peak_nits(headroom);
        if self.applied == Some(peak) {
            return;
        }
        // SAFETY: the HAL guard keeps the Vulkan surface alive. The preview
        // owns configuration and presentation of this swapchain on the UI
        // thread, and it was configured with the loader's originating device.
        let Some(hal) = (unsafe { surface.as_hal::<Vulkan>() }) else {
            return;
        };
        let Some(swapchain) = hal.raw_native_swapchain() else {
            return;
        };
        let metadata = rendered_metadata(peak);
        unsafe { self.extension.set_hdr_metadata(&[swapchain], &[metadata]) };
        self.applied = Some(peak);
    }
}

fn peak_nits(headroom: f64) -> u32 {
    (headroom * REFERENCE_WHITE).ceil().clamp(204., 10_000.) as u32
}

fn rendered_metadata(peak: u32) -> vk::HdrMetadataEXT<'static> {
    let xy = |x, y| vk::XYColorEXT { x, y };
    // The image is encoded as BT.2020 PQ, but is rendered within Display P3.
    // The rendered peak is a bound, not source MaxCLL or a measured panel peak.
    vk::HdrMetadataEXT::default()
        .display_primary_red(xy(0.680, 0.320))
        .display_primary_green(xy(0.265, 0.690))
        .display_primary_blue(xy(0.150, 0.060))
        .white_point(xy(0.3127, 0.3290))
        .min_luminance(0.)
        .max_luminance(peak as f32)
        .max_content_light_level(peak as f32)
        .max_frame_average_light_level(0.) // unknown
}

#[test]
fn metadata_describes_the_rendered_pq_volume() {
    let peak = peak_nits(299.25 / REFERENCE_WHITE);
    assert_eq!(peak, 300);
    let metadata = rendered_metadata(peak);
    assert_eq!(metadata.max_luminance, 300.);
    assert_eq!(metadata.max_content_light_level, 300.);
    assert_eq!(metadata.max_frame_average_light_level, 0.);
}
