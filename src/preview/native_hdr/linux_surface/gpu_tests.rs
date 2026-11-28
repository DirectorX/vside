use super::*;
use crate::preview::native_hdr::{geometry::Rect, wgpu_renderer::Renderer};
use crate::video::{
    ColorMetadata, ColorTag, DisplayMode, HdrTransform, MetadataValue, OriginalCodes, SampleKind,
    SourceFamily, SourceFormat, VideoFrame,
};
use dolby_vision::rpu::{dovi_rpu::DoviRpu, generate::GenerateConfig};
use std::{sync::Arc, time::Duration};

pub(super) fn dolby_vision_fixture() -> Result<VideoFrame> {
    let mut color = ColorMetadata::default();
    color.ancillary.insert(
        "DolbyVisionRPU".into(),
        MetadataValue::Data(DoviRpu::profile81_config(&GenerateConfig::default())?.write_rpu()?),
    );
    Arc::new(OriginalCodes::new(
        4,
        2,
        [
            vec![64, 512, 768, 940, 800, 500, 256, 128],
            vec![512; 8],
            vec![512; 8],
        ],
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

// Independent scalar oracle: linear P3 -> XYZ D65 -> BT.2020 -> ST 2084.
fn pq_codes(p3: [f64; 3]) -> [u32; 3] {
    fn mul(m: [[f64; 3]; 3], rgb: [f64; 3]) -> [f64; 3] {
        m.map(|row| row.into_iter().zip(rgb).map(|(a, b)| a * b).sum())
    }
    let xyz = mul(
        [
            [0.486570949, 0.265667693, 0.198217285],
            [0.228974564, 0.691738522, 0.079286914],
            [0., 0.045113382, 1.043944369],
        ],
        p3,
    );
    mul(
        [
            [1.716651188, -0.355670784, -0.253366281],
            [-0.666684352, 1.616481237, 0.015768546],
            [0.017639857, -0.042770613, 0.942103121],
        ],
        xyz,
    )
    .map(|linear| {
        let p = (linear * REFERENCE_WHITE / 10000.)
            .clamp(0., 1.)
            .powf(2610. / 16384.);
        let code = ((3424. + 77216. * p) / (4096. + 76544. * p)).powf(2523. / 32.);
        (1023. * code).round() as u32
    })
}

#[test]
#[ignore = "requires Vulkan hardware; renders offscreen without a Wayland window"]
fn gpu_pq_output_matches_reference() -> Result<()> {
    let renderer = Renderer::new()?;
    for peak in [300., 1000.] {
        compare_pq_output(&renderer, peak / REFERENCE_WHITE)?;
    }
    Ok(())
}

fn compare_pq_output(renderer: &Renderer, headroom: f64) -> Result<()> {
    let setup = &renderer.surface;
    let device = &setup.device;
    let format = TextureFormat::Rgb10a2Unorm;
    let pipeline = canvas_pipeline(setup, format)?;
    let sampler = device.create_sampler(&SamplerDescriptor {
        min_filter: FilterMode::Linear,
        mag_filter: FilterMode::Linear,
        ..Default::default()
    });
    let mut frames = Vec::new();
    for transfer in [16, 18] {
        for primaries in [1, 9, 12] {
            let phase = (transfer + primaries) as u32;
            let ramp = |i: u32| {
                // Exercise the same anchors/excursions as the Metal check.
                const ANCHORS: [[f32; 3]; 10] = [
                    [0.; 3],
                    [0.7518271; 3],
                    [0.5806889; 3],
                    [0.75; 3],
                    [1.; 3],
                    [1e-8; 3],
                    [1e-5, 0., 0.],
                    [-0.25, 1.25, 0.001],
                    [0.5 - 1e-6; 3],
                    [0.5 + 1e-6; 3],
                ];
                if let Some(anchor) = ANCHORS.get(i as usize) {
                    return *anchor;
                }
                let v = ((i + phase) % 65) as f32 / 64.;
                match (i / 65, i % 4) {
                    (0, _) => [v; 3],
                    (_, 0) => [v, 1. - v, v * v],
                    (_, 1) => [v, 0., 0.],
                    (_, 2) => [0., v, 0.],
                    _ => [0., 0., v],
                }
            };
            frames.push(VideoFrame::new(
                65,
                2,
                (0..130).map(ramp).collect(),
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
            )?);
        }
    }
    frames.push(dolby_vision_fixture()?);
    // Submit different frames back-to-back, including a buffer size change,
    // before reading any of the results. A later upload must not affect earlier frames.
    let textures = frames
        .iter()
        .map(|frame| renderer.prepare_texture(frame, DisplayMode::Auto, headroom))
        .collect::<Result<Vec<_>>>()?;
    let mut worst = 0;
    for (frame, texture) in frames.iter().zip(textures) {
        let intent = HdrTransform::for_mode(frame, DisplayMode::Auto, headroom)?;
        let texture = texture.into_inner();
        // Compare at the same stage as the Metal regression, before P3 ->
        // BT.2020 and PQ encoding can conceal errors in the float texture.
        assert_linear_p3_matches(setup, &texture, frame, &intent)?;
        let (width, height) = frame.dimensions();
        let canvas = Rect {
            x: 0.,
            y: 0.,
            width: f64::from(width),
            height: f64::from(height),
        };
        let extent = Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        };
        let target = device.create_texture(&TextureDescriptor {
            label: None,
            size: extent,
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format,
            usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let stride = (width * 4).next_multiple_of(COPY_BYTES_PER_ROW_ALIGNMENT);
        let buffer = device.create_buffer(&BufferDescriptor {
            label: None,
            size: u64::from(stride * height),
            usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        for (crop, bars) in [(false, false), (true, false), (true, true)] {
            let uv = if crop {
                // Zoom to a single texel with different neighbors. No bleed is acceptable.
                Rect {
                    x: 1. / f64::from(width),
                    y: 0.,
                    width: 1. / f64::from(width),
                    height: 1. / f64::from(height),
                }
            } else {
                Rect {
                    x: 0.,
                    y: 0.,
                    width: 1.,
                    height: 1.,
                }
            };
            let image = if bars {
                Rect {
                    x: 1.,
                    width: canvas.width - 2.,
                    ..canvas
                }
            } else {
                canvas
            };
            let geometry = Geometry::new(canvas, canvas, image, uv, 1.).unwrap();
            let params = canvas_params(device, geometry);
            let mut copy = device.create_command_encoder(&Default::default());
            copy.copy_texture_to_buffer(
                target.as_image_copy(),
                TexelCopyBufferInfo {
                    buffer: &buffer,
                    layout: TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(stride),
                        rows_per_image: Some(height),
                    },
                },
                extent,
            );
            let submission = checked(device, || {
                setup.queue.submit([
                    encode_canvas(device, &pipeline, &sampler, &texture, &target, &params),
                    copy.finish(),
                ])
            })?;
            let (tx, rx) = std::sync::mpsc::channel();
            buffer.slice(..).map_async(MapMode::Read, move |result| {
                let _ = tx.send(result);
            });
            device.poll(PollType::Wait {
                submission_index: Some(submission),
                timeout: Some(Duration::from_secs(10)),
            })?;
            rx.recv_timeout(Duration::from_secs(1))??;
            let mapped = buffer.slice(..).get_mapped_range()?;
            for (i, &src) in frame.rgb().iter().enumerate() {
                let p = (i / width as usize) * stride as usize + (i % width as usize) * 4;
                let packed = u32::from_le_bytes(mapped[p..p + 4].try_into()?);
                assert_eq!(packed >> 30, 3);
                let x = i % width as usize;
                if bars && (x == 0 || x + 1 == width as usize) {
                    assert_eq!(packed, 3 << 30, "HDR bars must be opaque PQ black");
                    continue;
                }
                let expected = pq_codes(intent.pixel(if crop { frame.rgb()[1] } else { src }));
                for (channel, expected) in expected.into_iter().enumerate() {
                    let actual = (packed >> (channel * 10)) & 1023;
                    worst = worst.max(actual.abs_diff(expected));
                    assert!(
                        actual.abs_diff(expected) <= 1,
                        "{:?}, crop={crop}, pixel {i}, channel {channel}: GPU {actual}, reference {expected}",
                        frame.color.transfer
                    );
                }
            }
            drop(mapped);
            buffer.unmap();
        }
    }
    println!(
        "{}-nit target: maximum GPU error {worst} 10-bit PQ code value(s)",
        headroom * REFERENCE_WHITE
    );
    Ok(())
}

fn assert_linear_p3_matches(
    setup: &super::Setup,
    texture: &Texture,
    frame: &VideoFrame,
    intent: &HdrTransform,
) -> Result<()> {
    let (width, height) = frame.dimensions();
    let stride = (width * 8).next_multiple_of(COPY_BYTES_PER_ROW_ALIGNMENT);
    let buffer = setup.device.create_buffer(&BufferDescriptor {
        label: Some("Linear P3 parity readback"),
        size: u64::from(stride * height),
        usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut cmd = setup.device.create_command_encoder(&Default::default());
    cmd.copy_texture_to_buffer(
        texture.as_image_copy(),
        TexelCopyBufferInfo {
            buffer: &buffer,
            layout: TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(stride),
                rows_per_image: Some(height),
            },
        },
        texture.size(),
    );
    let submission = setup.queue.submit([cmd.finish()]);
    let (tx, rx) = std::sync::mpsc::channel();
    buffer.slice(..).map_async(MapMode::Read, move |result| {
        let _ = tx.send(result);
    });
    setup.device.poll(PollType::Wait {
        submission_index: Some(submission),
        timeout: Some(Duration::from_secs(10)),
    })?;
    rx.recv_timeout(Duration::from_secs(1))??;
    let bytes = buffer.slice(..).get_mapped_range()?;
    for (i, &source) in frame.rgb().iter().enumerate() {
        let p = (i / width as usize) * stride as usize + (i % width as usize) * 8;
        let pixel = bytes[p..p + 8].as_chunks::<2>().0;
        for (channel, expected) in intent.pixel(source).into_iter().chain([1.]).enumerate() {
            let actual = f64::from(half::f16::from_le_bytes(pixel[channel]));
            let tolerance = if channel == 3 {
                0.
            } else {
                0.003_f64.max(expected.abs() * 0.0015)
            };
            ensure!(
                actual.is_finite() && (actual - expected).abs() <= tolerance,
                "Linear P3 mismatch for {:?} / {:?}, pixel {i}, channel {channel}: {actual} vs {expected}",
                frame.color.transfer,
                frame.color.primaries,
            );
        }
    }
    drop(bytes);
    buffer.unmap();
    Ok(())
}

#[test]
#[ignore = "manual 4K performance benchmark; run in release on the target GPU"]
fn benchmark_4k_hdr_gpu() -> Result<()> {
    use std::time::Instant;
    const WIDTH: u32 = 3840;
    const HEIGHT: u32 = 2160;
    const SAMPLES: usize = 24;
    let renderer = Renderer::new()?;
    let setup = &renderer.surface;
    let device = &setup.device;
    let format = TextureFormat::Rgb10a2Unorm;
    let pipeline = canvas_pipeline(setup, format)?;
    let sampler = device.create_sampler(&SamplerDescriptor {
        min_filter: FilterMode::Linear,
        mag_filter: FilterMode::Linear,
        ..Default::default()
    });
    let rect = Rect {
        x: 0.,
        y: 0.,
        width: f64::from(WIDTH),
        height: f64::from(HEIGHT),
    };
    let uv = Rect {
        x: 0.,
        y: 0.,
        width: 1.,
        height: 1.,
    };
    let params = canvas_params(device, Geometry::new(rect, rect, rect, uv, 1.).unwrap());
    let target = device.create_texture(&TextureDescriptor {
        label: Some("4K benchmark target"),
        size: Extent3d {
            width: WIDTH,
            height: HEIGHT,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format,
        usage: TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    let frame = VideoFrame::new(
        WIDTH,
        HEIGHT,
        (0..WIDTH * HEIGHT)
            .map(|i| {
                let x = (i % WIDTH) as f32 / (WIDTH - 1) as f32;
                let y = (i / WIDTH) as f32 / (HEIGHT - 1) as f32;
                [x, y, (x + y) * 0.5]
            })
            .collect(),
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
    let wait = || {
        device.poll(PollType::Wait {
            submission_index: None,
            timeout: Some(Duration::from_secs(10)),
        })
    };
    let (mut conversion, mut render) = (Vec::with_capacity(SAMPLES), Vec::with_capacity(SAMPLES));
    for i in 0..SAMPLES + 3 {
        let start = Instant::now();
        let source = renderer
            .prepare_texture(&frame, DisplayMode::Auto, 1000. / REFERENCE_WHITE)?
            .into_inner();
        wait()?;
        let converted = Instant::now();
        checked(device, || {
            setup.queue.submit([encode_canvas(
                device, &pipeline, &sampler, &source, &target, &params,
            )])
        })?;
        wait()?;
        if i >= 3 {
            conversion.push(converted.duration_since(start));
            render.push(converted.elapsed());
        }
    }
    println!(
        "{} · 3840×2160 · {SAMPLES} samples",
        setup.adapter.get_info().name
    );
    for (label, values) in [
        ("Upload + HDR conversion", &mut conversion),
        ("PQ canvas render", &mut render),
    ] {
        values.sort_unstable();
        let ms = |d: Duration| d.as_secs_f64() * 1000.;
        println!(
            "{label}: p50 {:.2} ms, p95 {:.2} ms",
            ms(values[SAMPLES / 2]),
            ms(values[(SAMPLES * 95).div_ceil(100) - 1])
        );
    }
    Ok(())
}
