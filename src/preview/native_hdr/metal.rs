//! Float GPU preparation. Run compute waits on a worker, never in canvas paint.
//! Readback is confined to explicit numerical tests.
use crate::video::{DisplayMode, HdrTransform, HdrUniforms, VideoFrame};
use anyhow::{Context, Result, ensure};
use objc2::{rc::Retained, runtime::ProtocolObject};
use objc2_foundation::NSString;
use objc2_metal::*;
use std::ptr::NonNull;

/// One-way transfer of an immutable, completed GPU result. No AppKit object,
/// CPU mapping, mutable texture operation, or in-flight compute crosses threads.
pub(super) struct PreparedTexture {
    texture: Retained<ProtocolObject<dyn MTLTexture>>,
}
// SAFETY: Metal resource retain/release and ownership transfer are thread-safe.
// The only constructor below waits for all writes; this type is not Clone/Sync.
// No AppKit view or in-flight write crosses threads.
unsafe impl Send for PreparedTexture {}
impl PreparedTexture {
    pub(super) fn retained(&self) -> &Retained<ProtocolObject<dyn MTLTexture>> {
        &self.texture
    }
    pub(super) fn into_inner(self) -> Retained<ProtocolObject<dyn MTLTexture>> {
        self.texture
    }
}

/// Copied once at construction; never mapped/mutated afterwards. Shaders bind
/// these only as `device const float*`; no AppKit objects are contained.
struct Curves([Retained<ProtocolObject<dyn MTLBuffer>>; 3]);
// SAFETY: immutable Metal resources may be retained/read across threads. This
// private wrapper never exposes contents or permits CPU/GPU writes after copy.
unsafe impl Send for Curves {}
unsafe impl Sync for Curves {}

pub(super) struct Renderer {
    pub(super) device: Retained<ProtocolObject<dyn MTLDevice>>,
    pub(super) surface: super::surface::Setup,
    queue: Retained<ProtocolObject<dyn MTLCommandQueue>>,
    pipeline: Retained<ProtocolObject<dyn MTLComputePipelineState>>,
    curves: Curves,
}
impl Renderer {
    pub(super) fn new() -> Result<Self> {
        objc2::rc::autoreleasepool(|_| Self::new_in_pool())
    }
    fn new_in_pool() -> Result<Self> {
        let device = MTLCreateSystemDefaultDevice().context("No Metal device")?;
        let options = MTLCompileOptions::new();
        // Compatibility with macOS 11; mathMode is a newer API.
        #[allow(deprecated)]
        options.setFastMathEnabled(false);
        options.setLanguageVersion(MTLLanguageVersion::Version2_3);
        let library = device
            .newLibraryWithSource_options_error(
                &NSString::from_str(include_str!("hdr.metal")),
                Some(&options),
            )
            .map_err(|e| anyhow::anyhow!("HDR shader compilation: {e}"))?;
        let function = library
            .newFunctionWithName(&NSString::from_str("hdr_preview"))
            .context("Missing HDR kernel")?;
        let pipeline = device
            .newComputePipelineStateWithFunction_error(&function)
            .map_err(|e| anyhow::anyhow!("HDR pipeline: {e}"))?;
        ensure!(
            pipeline.maxTotalThreadsPerThreadgroup() >= 64,
            "Unsupported HDR workgroup size"
        );
        let queue = device
            .newCommandQueueWithMaxCommandBufferCount(1)
            .context("Creating HDR queue")?;
        let tables = HdrTransform::lookup_tables();
        let [pq, hlg, gain] = tables.map(|table| {
            // SAFETY: initialized immutable float data copied synchronously.
            unsafe {
                device.newBufferWithBytes_length_options(
                    NonNull::from(table.as_slice()).cast(),
                    std::mem::size_of_val(table.as_slice()),
                    MTLResourceOptions::StorageModeShared,
                )
            }
            .context("Allocating native HDR curve table")
        });
        let curves = Curves([pq?, hlg?, gain?]);
        let surface = super::surface::Setup::new(device.clone())?;
        Ok(Self {
            surface,
            device,
            queue,
            pipeline,
            curves,
        })
    }
    pub(super) fn prepare_texture(
        &self,
        frame: &VideoFrame,
        mode: DisplayMode,
        headroom: f64,
    ) -> Result<PreparedTexture> {
        // Each completed job owns its pool; returned texture stays retained.
        objc2::rc::autoreleasepool(|_| self.render_texture_in_pool(frame, mode, headroom))
    }
    fn render_texture_in_pool(
        &self,
        frame: &VideoFrame,
        mode: DisplayMode,
        headroom: f64,
    ) -> Result<PreparedTexture> {
        let transform = HdrTransform::for_mode(frame, mode, headroom)?;
        let (width, height) = frame.dimensions();
        ensure!(
            width <= 16384 && height <= 16384,
            "HDR prototype texture exceeds 16384 pixels per dimension"
        );
        let (width, height) = (width as usize, height as usize);
        let input_bytes = std::mem::size_of_val(frame.rgb());
        let row_bytes = (width * 8).next_multiple_of(256);
        let readback_bytes = row_bytes
            .checked_mul(height)
            .context("HDR readback overflow")?;
        ensure!(
            input_bytes
                .checked_add(readback_bytes)
                .and_then(|n| n.checked_add(width * height * 8))
                .is_some_and(|n| n <= 512 * 1024 * 1024),
            "HDR prototype exceeds 512 MiB upload/texture/readback budget"
        );
        // SAFETY: the immutable RGB slice supplies input_bytes initialized bytes;
        // this Metal constructor copies synchronously (no no-copy lifetime).
        let input = unsafe {
            self.device.newBufferWithBytes_length_options(
                NonNull::from(frame.rgb()).cast(),
                input_bytes,
                MTLResourceOptions::StorageModeShared,
            )
        }
        .context("Allocating HDR input")?;
        // SAFETY: dimensions and format are bounded, mipmaps are disabled.
        let descriptor = unsafe {
            MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
                MTLPixelFormat::RGBA16Float,
                width,
                height,
                false,
            )
        };
        descriptor.setStorageMode(MTLStorageMode::Private);
        descriptor.setUsage(MTLTextureUsage::ShaderRead | MTLTextureUsage::ShaderWrite);
        let output = self
            .device
            .newTextureWithDescriptor(&descriptor)
            .context("Allocating float HDR texture")?;
        let params = transform.uniforms(width as u32, height as u32);
        let command = self
            .queue
            .commandBuffer()
            .context("Creating HDR command buffer")?;
        let encoder = command
            .computeCommandEncoder()
            .context("Creating HDR compute encoder")?;
        encoder.setComputePipelineState(&self.pipeline);
        // SAFETY: bindings match the shader exactly; params is an aligned,
        // initialized 96-byte repr(C) value copied by setBytes. Resources remain
        // retained through command completion. Kernel bounds-checks fringe lanes.
        unsafe {
            encoder.setBuffer_offset_atIndex(Some(&input), 0, 0);
            for (i, curve) in self.curves.0.iter().enumerate() {
                encoder.setBuffer_offset_atIndex(Some(curve), 0, i + 2);
            }
            encoder.setBytes_length_atIndex(
                NonNull::from(&params).cast(),
                std::mem::size_of::<HdrUniforms>(),
                1,
            );
            encoder.setTexture_atIndex(Some(&output), 0);
        }
        encoder.dispatchThreadgroups_threadsPerThreadgroup(
            MTLSize {
                width: width.div_ceil(8),
                height: height.div_ceil(8),
                depth: 1,
            },
            MTLSize {
                width: 8,
                height: 8,
                depth: 1,
            },
        );
        encoder.endEncoding();
        command.commit();
        command.waitUntilCompleted(); // Worker only, never GUI thread.
        ensure!(
            command.status() == MTLCommandBufferStatus::Completed,
            "HDR GPU command failed: {:?}",
            command.error()
        );
        Ok(PreparedTexture { texture: output })
    }

    #[cfg(test)]
    fn render(
        &self,
        frame: &VideoFrame,
        mode: DisplayMode,
        headroom: f64,
    ) -> Result<Vec<[f32; 4]>> {
        let output = self.prepare_texture(frame, mode, headroom)?.into_inner();
        let (width, height) = frame.dimensions();
        let (width, height) = (width as usize, height as usize);
        let row_bytes = (width * 8).next_multiple_of(256);
        let readback_bytes = row_bytes * height;
        let readback = self
            .device
            .newBufferWithLength_options(readback_bytes, MTLResourceOptions::StorageModeShared)
            .context("Allocating HDR readback")?;
        // SAFETY: shared CPU-owned allocation, before any GPU submission.
        unsafe {
            readback
                .contents()
                .as_ptr()
                .cast::<u8>()
                .write_bytes(0, readback_bytes);
        }
        let command = self
            .queue
            .commandBuffer()
            .context("Creating HDR readback command")?;
        let blit = command
            .blitCommandEncoder()
            .context("Creating HDR readback encoder")?;
        // SAFETY: source is the full single-level RGBA16Float texture. The
        // destination includes padded 256-byte rows, checked above. Both are
        // retained, tracked resources in the same command buffer; CPU waits.
        unsafe {
            blit.copyFromTexture_sourceSlice_sourceLevel_sourceOrigin_sourceSize_toBuffer_destinationOffset_destinationBytesPerRow_destinationBytesPerImage(&output,0,0,MTLOrigin{x:0,y:0,z:0},MTLSize{width,height,depth:1},&readback,0,row_bytes,readback_bytes);
        }
        blit.endEncoding();
        command.commit();
        command.waitUntilCompleted(); // Offscreen test only; never the GUI thread.
        ensure!(
            command.status() == MTLCommandBufferStatus::Completed,
            "HDR GPU command failed: {:?}",
            command.error()
        );
        // SAFETY: shared buffer is initialized by completed GPU writes for each
        // pixel. Inspect only those pixels, never uninitialized row padding.
        let bytes = unsafe {
            std::slice::from_raw_parts(readback.contents().as_ptr().cast::<u8>(), readback_bytes)
        };
        let mut pixels = Vec::new();
        pixels.try_reserve_exact(width * height)?;
        for row in bytes.chunks_exact(row_bytes) {
            for pixel in row[..width * 8].as_chunks::<8>().0 {
                pixels.push(std::array::from_fn(|c| {
                    half(u16::from_le_bytes([pixel[c * 2], pixel[c * 2 + 1]]))
                }));
            }
        }
        Ok(pixels)
    }
}
#[cfg(test)]
fn half(bits: u16) -> f32 {
    let sign = u32::from(bits & 0x8000) << 16;
    let exponent = u32::from((bits >> 10) & 31);
    let mantissa = u32::from(bits & 1023);
    match exponent {
        0 => {
            if bits & 0x8000 != 0 {
                -(mantissa as f32) * 2_f32.powi(-24)
            } else {
                (mantissa as f32) * 2_f32.powi(-24)
            }
        }
        31 => f32::from_bits(sign | 0x7f800000 | (mantissa << 13)),
        _ => f32::from_bits(sign | ((exponent + 112) << 23) | (mantissa << 13)),
    }
}

#[test]
fn half_readback_conversion_matches_known_values() {
    assert_eq!(half(0), 0.);
    assert_eq!(half(0x3c00), 1.);
    assert_eq!(half(0x4000), 2.);
    assert_eq!(half(0xbc00), -1.);
    assert_eq!(half(1), 2_f32.powi(-24));
    assert!(half(0x7e00).is_nan());
}

#[cfg(test)]
fn dovi_frame(profile: u8) -> Result<VideoFrame> {
    use crate::video::{
        ColorMetadata, MetadataValue, OriginalCodes, SampleKind, SourceFamily, SourceFormat,
    };
    use dolby_vision::rpu::{
        dovi_rpu::DoviRpu,
        generate::{GenerateConfig, GenerateProfile},
    };
    const WIDTH: u32 = 257;
    const HEIGHT: u32 = 17;
    let config = GenerateConfig {
        profile: match profile {
            5 => GenerateProfile::Profile5,
            84 => GenerateProfile::Profile84,
            _ => GenerateProfile::Profile81,
        },
        ..Default::default()
    };
    let rpu = match profile {
        5 => DoviRpu::profile5_config(&config)?,
        84 => DoviRpu::profile84_config(&config)?,
        _ => DoviRpu::profile81_config(&config)?,
    };
    let mut color = ColorMetadata::default();
    color.ancillary.insert(
        "DolbyVisionRPU".into(),
        MetadataValue::Data(rpu.write_rpu()?),
    );
    let mut planes: [Vec<u16>; 3] = std::array::from_fn(|_| Vec::new());
    for i in 0..WIDTH * HEIGHT {
        let n = (i % 1024) as u16;
        let code = match i / 1024 {
            0 => [n, 512, 512],
            1 => [512, n, 512],
            2 => [512, 512, n],
            _ => [n, ((i * 37) % 1024) as u16, ((i * 139) % 1024) as u16],
        };
        for (p, v) in planes.iter_mut().zip(code) {
            p.push(v);
        }
    }
    std::sync::Arc::new(OriginalCodes::new(
        WIDTH,
        HEIGHT,
        planes,
        SourceFormat {
            family: SourceFamily::Yuv,
            sample: SampleKind::Integer,
            bits: 10,
            subsampling: (0, 0),
        },
        color,
        0,
        (0, 0),
    )?)
    .reconstruct()
}
#[test]
#[ignore = "requires native Metal hardware; run explicitly, no AppKit window or recovery state"]
fn native_hdr_gpu_matches_reference_and_surface_configuration() -> Result<()> {
    use crate::video::{ColorMetadata, ColorTag, SampleKind, SourceFamily, SourceFormat};
    use objc2_core_graphics::{CGColorSpace, kCGColorSpaceExtendedLinearDisplayP3};
    use objc2_quartz_core::CAMetalLayer;
    objc2::rc::autoreleasepool(|_| -> Result<()> {
        let renderer = Renderer::new()?;
        let layer = CAMetalLayer::new();
        // SAFETY: constant is available since macOS 10.12; deployment minimum 11.
        let space = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceExtendedLinearDisplayP3 }))
            .context("Extended linear Display P3 unavailable")?;
        layer.setDevice(Some(&renderer.device));
        layer.setPixelFormat(MTLPixelFormat::RGBA16Float);
        layer.setColorspace(Some(&space));
        layer.setWantsExtendedDynamicRangeContent(true);
        ensure!(
            layer.pixelFormat() == MTLPixelFormat::RGBA16Float
                && layer.wantsExtendedDynamicRangeContent(),
            "Float EDR layer configuration failed"
        );
        let configured_space = layer.colorspace().context("Layer colorspace missing")?;
        ensure!(
            CGColorSpace::name(Some(&configured_space)) == CGColorSpace::name(Some(&space)),
            "Layer colorspace changed"
        );
        println!("Metal device: {}", renderer.device.name());
        for transfer in [16, 18] {
            for primaries in [1, 9, 12] {
                const WIDTH: u32 = 257;
                const HEIGHT: u32 = 65;
                let source: Vec<_> = (0..WIDTH * HEIGHT)
                    .map(|i| {
                        let v = i as f32 / (WIDTH * HEIGHT - 1) as f32;
                        match i {
                            0 => [0.; 3],
                            1 => [0.7518271; 3],
                            2 => [0.5806889; 3],
                            3 => [0.75; 3],
                            4 => [1.; 3],
                            5 => [1e-8; 3],
                            6 => [1e-5, 0., 0.],
                            7 => [-0.25, 1.25, 0.001],
                            8 => [0.5 - 1e-6; 3],
                            9 => [0.5 + 1e-6; 3],
                            _ => match i % 3 {
                                0 => [v; 3],
                                1 => [v, 0., 0.],
                                _ => [v, v.sqrt(), 1. - v],
                            },
                        }
                    })
                    .collect();
                let frame = VideoFrame::new(
                    WIDTH,
                    HEIGHT,
                    source.clone(),
                    SourceFormat {
                        family: SourceFamily::Rgb,
                        sample: SampleKind::Float,
                        bits: 32,
                        subsampling: (0, 0),
                    },
                    ColorMetadata {
                        transfer: ColorTag::Value(transfer),
                        primaries: ColorTag::Value(primaries),
                        range: ColorTag::Value(1),
                        ..Default::default()
                    },
                )?;
                for headroom in [1., 1.5, 2., 4., 16.] {
                    let oracle = HdrTransform::new(&frame, headroom)?;
                    let actual = renderer.render(&frame, DisplayMode::Auto, headroom)?;
                    ensure!(actual.len() == source.len(), "Incomplete GPU output");
                    for (source, pixel) in source.iter().zip(actual) {
                        let expected = oracle.pixel(*source);
                        for c in 0..3 {
                            let tolerance = 0.003_f64.max(expected[c].abs() * 0.0015);
                            ensure!(
                                pixel[c].is_finite()
                                    && (f64::from(pixel[c]) - expected[c]).abs() <= tolerance,
                                "GPU/reference mismatch: transfer={transfer} primaries={primaries} headroom={headroom} actual={pixel:?} expected={expected:?}"
                            );
                        }
                        ensure!(pixel[3] == 1., "Invalid HDR alpha");
                    }
                    ensure!(frame.rgb() == source, "Source samples changed");
                }
            }
        }
        let mut saw_negative = false;
        let mut saw_highlights = false;
        for profile in [5, 81, 84] {
            let frame = dovi_frame(profile)?;
            let before: Vec<_> = frame.rgb().iter().map(|p| p.map(f32::to_bits)).collect();
            saw_negative |= frame.rgb().as_flattened().iter().any(|v| *v < 0.);
            saw_highlights |= frame.rgb().as_flattened().iter().any(|v| *v > 203.);
            ensure!(
                HdrTransform::new(&frame, 4.)?
                    .uniforms(257, 17)
                    .dimensions_transfer[2]
                    == 8,
                "Auto DV must use typed linear nits"
            );
            for headroom in [1., 1.5, 2., 4., 16.] {
                let oracle = HdrTransform::for_mode(&frame, DisplayMode::DoviCore, headroom)?;
                ensure!(
                    oracle.uniforms(257, 17).dimensions_transfer[2] == 8,
                    "DV input must bypass EOTF LUTs"
                );
                let actual = renderer.render(&frame, DisplayMode::Auto, headroom)?;
                ensure!(
                    actual.len() == frame.rgb().len(),
                    "Incomplete DV GPU output"
                );
                for (input, pixel) in frame.rgb().iter().zip(actual) {
                    let expected = oracle.pixel(*input);
                    for c in 0..3 {
                        let tolerance = 0.003_f64.max(expected[c].abs() * 0.0015);
                        ensure!(
                            pixel[c].is_finite()
                                && (f64::from(pixel[c]) - expected[c]).abs() <= tolerance,
                            "DV GPU/reference mismatch: profile={profile} headroom={headroom} input={input:?} actual={pixel:?} expected={expected:?}"
                        );
                        ensure!(
                            pixel[c] >= 0. && f64::from(pixel[c]) <= headroom + 0.02,
                            "DV output outside headroom"
                        );
                    }
                    ensure!(pixel[3] == 1., "Invalid DV HDR alpha");
                }
                ensure!(
                    frame
                        .rgb()
                        .iter()
                        .map(|p| p.map(f32::to_bits))
                        .eq(before.iter().copied()),
                    "DV source float bits changed"
                );
            }
        }
        ensure!(
            saw_negative && saw_highlights,
            "DV oracle must exercise signed linear channels and HDR highlights"
        );
        println!(
            "HDR GPU checks passed: PQ/HLG dense ramps plus P5/P8 core linear-nits reconstruction, five headrooms, signed/extended inputs, odd dimensions, RGBA16Float, immutable source. No display-accuracy/certified-DV claim."
        );
        Ok(())
    })
}
