//! Offscreen regression for actual production sampling shader. No AppKit view.
use super::super::geometry::{Geometry, Rect};
use super::*;

#[test]
#[ignore = "requires native Metal hardware; no AppKit window or recovery state"]
fn zoomed_crop_never_samples_excluded_texels() -> Result<()> {
    let device = MTLCreateSystemDefaultDevice().context("Metal unavailable")?;
    let setup = Setup::new(device.clone())?;
    let texture = |width, height, usage| -> Result<_> {
        let descriptor = MTLTextureDescriptor::new();
        descriptor.setTextureType(MTLTextureType::Type2D);
        descriptor.setPixelFormat(MTLPixelFormat::RGBA16Float);
        assert!((1..=8).contains(&width) && (1..=8).contains(&height));
        // SAFETY: tiny nonzero dimensions within device limits.
        unsafe {
            descriptor.setWidth(width);
            descriptor.setHeight(height);
        }
        descriptor.setStorageMode(MTLStorageMode::Shared);
        descriptor.setUsage(usage);
        device
            .newTextureWithDescriptor(&descriptor)
            .context("Test texture")
    };
    let source = texture(3, 3, MTLTextureUsage::ShaderRead)?;
    let output = texture(8, 8, MTLTextureUsage::RenderTarget)?;
    // Every excluded texel red; only retained center green. At 8x zoom,
    // unclamped bilinear sampling leaks red across all four crop boundaries.
    let mut pixels = [[0x3c00u16, 0, 0, 0x3c00]; 9];
    pixels[4] = [0, 0x3c00, 0, 0x3c00];
    let region = |width, height| MTLRegion {
        origin: MTLOrigin { x: 0, y: 0, z: 0 },
        size: MTLSize {
            width,
            height,
            depth: 1,
        },
    };
    // SAFETY: initialized 3x3 RGBA16Float array, exactly 24 bytes per row;
    // shared source is CPU-written before submission, retained until completion.
    unsafe {
        source.replaceRegion_mipmapLevel_withBytes_bytesPerRow(
            region(3, 3),
            0,
            NonNull::from(&pixels).cast(),
            24,
        );
    }
    let canvas = Rect {
        x: 0.,
        y: 0.,
        width: 8.,
        height: 8.,
    };
    let geometry = Geometry::new(
        canvas,
        canvas,
        canvas,
        Rect {
            x: 1. / 3.,
            y: 1. / 3.,
            width: 1. / 3.,
            height: 1. / 3.,
        },
        1.,
    )
    .unwrap();
    let pass = MTLRenderPassDescriptor::new();
    // SAFETY: attachment zero matches production RGBA16Float pipeline.
    let attachment = unsafe { pass.colorAttachments().objectAtIndexedSubscript(0) };
    attachment.setTexture(Some(&output));
    attachment.setLoadAction(MTLLoadAction::Clear);
    attachment.setStoreAction(MTLStoreAction::Store);
    let command = setup.queue.commandBuffer().context("Test command")?;
    let encoder = command
        .renderCommandEncoderWithDescriptor(&pass)
        .context("Test encoder")?;
    encoder.setRenderPipelineState(&setup.pipeline);
    // SAFETY: production repr(C) uniforms copied immediately; texture retained
    // through command completion, single triangle covers entire output.
    unsafe {
        encoder.setFragmentBytes_length_atIndex(
            NonNull::from(&geometry.uniforms).cast(),
            std::mem::size_of_val(&geometry.uniforms),
            0,
        );
        encoder.setFragmentTexture_atIndex(Some(&source), 0);
        encoder.drawPrimitives_vertexStart_vertexCount(MTLPrimitiveType::Triangle, 0, 3);
    }
    encoder.endEncoding();
    command.commit();
    command.waitUntilCompleted();
    ensure!(
        command.status() == MTLCommandBufferStatus::Completed,
        "Test command failed: {:?}",
        command.error()
    );
    let mut actual = [[0u16; 4]; 64];
    // SAFETY: shared completed 8x8 RGBA16Float texture; destination contains
    // exactly 64 initialized 8-byte pixels, with 64-byte rows. No live readback.
    unsafe {
        output.getBytes_bytesPerRow_fromRegion_mipmapLevel(
            NonNull::from(&mut actual).cast(),
            64,
            region(8, 8),
            0,
        );
    }
    for (i, pixel) in actual.into_iter().enumerate() {
        assert_eq!(
            pixel,
            [0, 0x3c00, 0, 0x3c00],
            "Excluded source leaked into zoomed crop pixel {i}"
        );
    }
    Ok(())
}
