use super::*;
use crate::video::{ColorMetadata, MetadataValue, OriginalCodes, SourceFormat};
use std::{collections::BTreeSet, fs::File, io::BufReader};

fn frame(bits: u8, sample: SampleKind, rgb: Vec<[f32; 3]>) -> VideoFrame {
    VideoFrame::new(
        rgb.len() as u32,
        1,
        rgb,
        SourceFormat {
            family: SourceFamily::Rgb,
            sample,
            bits,
            subsampling: (0, 0),
        },
        ColorMetadata {
            transfer: ColorTag::Value(13),
            primaries: ColorTag::Value(1),
            ..Default::default()
        },
    )
    .unwrap()
}
struct Decoded {
    depth: png::BitDepth,
    cicp: Option<png::CodingIndependentCodePoints>,
    srgb: bool,
    bytes: Vec<u8>,
}
fn png(path: &Path) -> Decoded {
    let mut reader = png::Decoder::new(BufReader::new(File::open(path).unwrap()))
        .read_info()
        .unwrap();
    let cicp = reader.info().coding_independent_code_points;
    let srgb = reader.info().srgb.is_some();
    let mut bytes = vec![0; reader.output_buffer_size().unwrap()];
    let output = reader.next_frame(&mut bytes).unwrap();
    bytes.truncate(output.buffer_size());
    assert_eq!(output.color_type, png::ColorType::Rgb);
    Decoded {
        depth: output.bit_depth,
        cicp,
        srgb,
        bytes,
    }
}
#[test]
fn integer_ramps_keep_10_12_16_bit_levels_and_source_is_unchanged() {
    let directory = tempfile::tempdir().unwrap();
    for bits in [10, 12, 16] {
        let maximum = (1u32 << bits) - 1;
        let f = frame(
            bits,
            SampleKind::Integer,
            (0..=maximum)
                .map(|v| [v as f32 / maximum as f32; 3])
                .collect(),
        );
        let before: Vec<_> = f.rgb().iter().map(|p| p.map(f32::to_bits)).collect();
        let path = directory.path().join(format!("ramp-{bits}.png"));
        assert_eq!(f.snapshot_extension(), "png");
        f.save_snapshot(&path, None).unwrap();
        let decoded = png(&path);
        assert_eq!(decoded.depth, png::BitDepth::Sixteen);
        let mut levels = BTreeSet::new();
        for (i, pixel) in decoded.bytes.as_chunks::<6>().0.iter().enumerate() {
            let actual = u16::from_be_bytes([pixel[0], pixel[1]]);
            let expected = (f64::from(f.rgb()[i][0]) * 65535.).round() as u16;
            assert_eq!(actual, expected);
            levels.insert(actual);
        }
        assert_eq!(
            levels.len(),
            maximum as usize + 1,
            "Must not be expanded 8-bit data"
        );
        assert_eq!(
            f.rgb()
                .iter()
                .map(|p| p.map(f32::to_bits))
                .collect::<Vec<_>>(),
            before
        );
    }
}
#[test]
fn png_preserves_rgb_order_and_known_color_tags_without_guessing() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("color.png");
    let mut f = frame(8, SampleKind::Integer, vec![[1., 0.5, 0.]]);
    f.save_snapshot(&path, None).unwrap();
    let decoded = png(&path);
    assert_eq!(decoded.depth, png::BitDepth::Eight);
    assert_eq!(decoded.bytes, [255, 128, 0]);
    assert!(decoded.srgb);
    let cicp = decoded.cicp.unwrap();
    assert_eq!(
        (
            cicp.color_primaries,
            cicp.transfer_function,
            cicp.matrix_coefficients,
            cicp.is_video_full_range_image
        ),
        (1, 13, 0, true)
    );
    f.source.family = SourceFamily::Yuv;
    f.source.bits = 10;
    f.color.primaries = ColorTag::Value(9);
    f.color.transfer = ColorTag::Value(16);
    f.color.matrix = ColorTag::Value(9);
    f.color.range = ColorTag::Value(0);
    f.save_snapshot(&path, None).unwrap();
    let decoded = png(&path);
    let cicp = decoded.cicp.unwrap();
    assert_eq!(decoded.depth, png::BitDepth::Sixteen);
    assert!(!decoded.srgb);
    assert_eq!(
        (
            cicp.color_primaries,
            cicp.transfer_function,
            cicp.matrix_coefficients,
            cicp.is_video_full_range_image
        ),
        (9, 16, 0, true)
    );
    f.color.primaries = ColorTag::Missing;
    f.save_snapshot(&path, None).unwrap();
    let decoded = png(&path);
    assert!(
        decoded.cicp.is_none() && !decoded.srgb,
        "Never assume sRGB for unknown source"
    );
}
#[test]
fn float_tiff_roundtrips_bits_excursions_and_nonfinite_without_quantization() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("float.tiff");
    let f = frame(
        32,
        SampleKind::Float,
        vec![
            [0.50001, -0.01, 1.5],
            [f32::from_bits(1), f32::from_bits(0x7fc01234), f32::INFINITY],
        ],
    );
    assert_eq!(f.snapshot_extension(), "tiff");
    f.save_snapshot(&path, None).unwrap();
    let mut decoder =
        tiff::decoder::Decoder::new(BufReader::new(File::open(&path).unwrap())).unwrap();
    assert_eq!(decoder.dimensions().unwrap(), (2, 1));
    assert!(
        decoder
            .get_tag_ascii_string(tiff::tags::Tag::ImageDescription)
            .unwrap()
            .contains("transfer=Value(13)")
    );
    let tiff::decoder::DecodingResult::F32(samples) = decoder.read_image().unwrap() else {
        panic!("Not float32 TIFF")
    };
    assert_eq!(
        samples.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
        f.rgb()
            .as_flattened()
            .iter()
            .map(|v| v.to_bits())
            .collect::<Vec<_>>()
    );
    let mut integer = frame(10, SampleKind::Integer, vec![[-0.001, 1., 0.]]);
    assert_eq!(
        integer.snapshot_extension(),
        "tiff",
        "Matrix excursions may not be clipped for PNG"
    );
    integer.source.sample = SampleKind::Float;
    integer.source.bits = 32;
    assert_eq!(integer.snapshot_extension(), "tiff");
}
#[test]
fn lossy_extension_and_validation_failures_leave_existing_files_intact() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("keep.png");
    std::fs::write(&path, b"keep original").unwrap();
    let f = frame(32, SampleKind::Float, vec![[0.50001; 3]]);
    assert!(
        f.save_snapshot(&path, None)
            .unwrap_err()
            .to_string()
            .contains(".tiff")
    );
    assert_eq!(std::fs::read(&path).unwrap(), b"keep original");
    assert!(
        f.save_snapshot(&directory.path().join("wrong.jpg"), None)
            .is_err()
    );
    assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 1);
}
#[test]
fn preview_overrides_never_become_source_color_tags_or_sample_changed_export() {
    use crate::video::ColorOverrides;
    let original = ColorMetadata {
        transfer: ColorTag::Value(13),
        primaries: ColorTag::Value(1),
        range: ColorTag::Value(1),
        ..Default::default()
    };
    let source = SourceFormat {
        family: SourceFamily::Rgb,
        sample: SampleKind::Integer,
        bits: 8,
        subsampling: (0, 0),
    };
    let overrides = ColorOverrides {
        transfer: Some(16),
        primaries: Some(9),
        ..Default::default()
    };
    let f = VideoFrame::new_interpreted(
        1,
        1,
        vec![[0.25, 0.5, 0.75]],
        source.clone(),
        overrides.apply(&original).unwrap(),
        original.clone(),
        overrides,
    )
    .unwrap();
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("original.png");
    f.save_snapshot(&path, None).unwrap();
    let saved = png(&path);
    let codes = saved.cicp.unwrap();
    assert_eq!((codes.color_primaries, codes.transfer_function), (1, 13));
    assert!(saved.srgb);
    assert_eq!(saved.bytes, [64, 128, 191]);
    assert_eq!(f.color.transfer, ColorTag::Value(16));
    assert_eq!(f.source_color(), &original);
    let overrides = ColorOverrides {
        range: Some(1),
        ..Default::default()
    };
    let f = VideoFrame::new_interpreted(
        1,
        1,
        vec![[0.25, 0.5, 0.75]],
        source,
        overrides.apply(&original).unwrap(),
        original,
        overrides,
    )
    .unwrap();
    assert!(!f.source_export_available());
    assert!(f.save_snapshot(&path, None).is_err());
    assert_eq!(png(&path).bytes, [64, 128, 191]);
    let mapped = crate::video::present(
        &f,
        crate::video::DisplayMode::Auto,
        crate::video::DisplayTarget::platform(),
    )
    .unwrap();
    let raster = image::RgbaImage::from_raw(1, 1, mapped.rgba).unwrap();
    let preview = directory.path().join("preview.png");
    f.save_preview_snapshot(&preview, crate::video::DisplayMode::Auto, None, &raster)
        .unwrap();
    let tags = png(&preview).cicp.unwrap();
    assert_eq!(
        (tags.color_primaries, tags.transfer_function),
        (
            crate::video::DisplayTarget::platform().primaries() as u8,
            13
        )
    );
    assert!(
        !f.source_export_available(),
        "Saving a preview cannot authorize source export"
    );
    assert_eq!(png(&path).bytes, [64, 128, 191]);
}

#[test]
fn dependent_yuv_models_cannot_export_transfer_overrides_as_untouched_source() {
    use crate::video::ColorOverrides;
    for matrix in [10, 12, 13, 14] {
        let original = ColorMetadata {
            transfer: ColorTag::Value(1),
            primaries: ColorTag::Value(9),
            matrix: ColorTag::Value(matrix),
            range: ColorTag::Value(1),
            ..Default::default()
        };
        let overrides = ColorOverrides {
            transfer: Some(16),
            ..Default::default()
        };
        let frame = VideoFrame::new_interpreted(
            1,
            1,
            vec![[0.5; 3]],
            SourceFormat {
                family: SourceFamily::Yuv,
                sample: SampleKind::Integer,
                bits: 10,
                subsampling: (0, 0),
            },
            overrides.apply(&original).unwrap(),
            original,
            overrides,
        )
        .unwrap();
        assert!(
            !frame.source_export_available(),
            "YUV model {matrix} may use transfer/primaries in conversion"
        );
    }
}

#[test]
fn reconstructed_dv_saves_preview_without_becoming_an_original_source_export() {
    use dolby_vision::rpu::{dovi_rpu::DoviRpu, generate::GenerateConfig};
    let mut color = ColorMetadata::default();
    color.ancillary.insert(
        "DolbyVisionRPU".into(),
        MetadataValue::Data(
            DoviRpu::profile81_config(&GenerateConfig::default())
                .unwrap()
                .write_rpu()
                .unwrap(),
        ),
    );
    let codes = Arc::new(
        OriginalCodes::new(
            4,
            2,
            [vec![512; 8], vec![512; 8], vec![512; 8]],
            SourceFormat {
                family: SourceFamily::Yuv,
                sample: SampleKind::Integer,
                bits: 10,
                subsampling: (0, 0),
            },
            color,
            0,
            (0, 0),
        )
        .unwrap(),
    );
    let f = codes.reconstruct().unwrap();
    let directory = tempfile::tempdir().unwrap();
    for extension in ["png", "tiff"] {
        assert!(
            f.save_snapshot(&directory.path().join(format!("dv.{extension}")), None)
                .is_err()
        );
    }
    assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 0);
    let original = f.rgb().to_vec();
    let display = crate::video::present(
        &f,
        crate::video::DisplayMode::Auto,
        crate::video::DisplayTarget::platform(),
    )
    .unwrap();
    let raster = image::RgbaImage::from_raw(4, 2, display.rgba).unwrap();
    for (headroom, transfer) in [(None, 13), (Some(4.), 16)] {
        let path = directory.path().join(format!("preview-{transfer}.png"));
        f.save_preview_snapshot(&path, crate::video::DisplayMode::Auto, headroom, &raster)
            .unwrap();
        let saved = png(&path);
        assert_eq!(saved.depth, png::BitDepth::Sixteen);
        let tags = saved.cicp.unwrap();
        let primaries = if headroom.is_some() {
            12
        } else {
            crate::video::DisplayTarget::platform().primaries() as u8
        };
        assert_eq!(
            (
                tags.color_primaries,
                tags.transfer_function,
                tags.matrix_coefficients,
                tags.is_video_full_range_image
            ),
            (primaries, transfer, 0, true)
        );
        assert_eq!(saved.srgb, primaries == 1 && transfer == 13);
        for (i, p) in saved.bytes.as_chunks::<6>().0.iter().enumerate() {
            for c in 0..3 {
                let code = f64::from(u16::from_be_bytes([p[c * 2], p[c * 2 + 1]])) / 65535.;
                if headroom.is_some() {
                    let expected = crate::video::display::hdr::HdrTransform::new(&f, 4.)
                        .unwrap()
                        .pixel(f.rgb()[i])[c];
                    assert!((crate::video::display::pq_eotf(code) / 203. - expected).abs() < 0.003);
                } else {
                    assert!(
                        ((code * 255.).round() as u8).abs_diff(raster.as_raw()[i * 4 + c]) <= 1
                    );
                }
            }
        }
    }
    assert_eq!(f.rgb(), original);
    assert!(!f.source_export_available());
}

#[test]
fn preview_png_keeps_rendered_hdr_highlights_and_does_not_clobber_on_failure() {
    use crate::video::{DisplayMode, DisplayTarget};
    let mut f = frame(
        32,
        SampleKind::Float,
        vec![[0.25, 0.5, 0.75], [1., 0.75, 0.5]],
    );
    f.color.transfer = ColorTag::Value(16);
    f.color.primaries = ColorTag::Value(9);
    f.color.range = ColorTag::Value(1);
    let raster = image::RgbaImage::from_raw(
        2,
        1,
        crate::video::present(&f, DisplayMode::Auto, DisplayTarget::DisplayP3)
            .unwrap()
            .rgba,
    )
    .unwrap();
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("preview.png");
    f.save_preview_snapshot(&path, DisplayMode::Auto, Some(4.), &raster)
        .unwrap();
    let decoded = png(&path);
    assert_eq!(decoded.depth, png::BitDepth::Sixteen);
    let tags = decoded.cicp.unwrap();
    assert_eq!((tags.color_primaries, tags.transfer_function), (12, 16));
    let transform = crate::video::display::hdr::HdrTransform::new(&f, 4.).unwrap();
    let mut highlight = false;
    for (i, p) in decoded.bytes.as_chunks::<6>().0.iter().enumerate() {
        for (c, expected) in transform.pixel(f.rgb()[i]).into_iter().enumerate() {
            let code = f64::from(u16::from_be_bytes([p[c * 2], p[c * 2 + 1]])) / 65535.;
            let actual = crate::video::display::pq_eotf(code) / 203.;
            assert!((actual - expected).abs() < 0.003);
            highlight |= actual > 1.;
        }
    }
    assert!(highlight, "Do not flatten an active HDR preview to SDR");
    let before = std::fs::read(&path).unwrap();
    assert!(
        f.save_preview_snapshot(&path, DisplayMode::Auto, Some(65.), &raster)
            .is_err()
    );
    assert_eq!(std::fs::read(&path).unwrap(), before);
    let wrong_extension = directory.path().join("preview.jpg");
    std::fs::write(&wrong_extension, b"keep").unwrap();
    assert!(
        f.save_preview_snapshot(&wrong_extension, DisplayMode::Auto, None, &raster)
            .is_err()
    );
    assert_eq!(std::fs::read(wrong_extension).unwrap(), b"keep");
}

#[test]
fn diagnostic_preview_saves_visible_raster_without_guessing_a_profile() {
    let mut f = frame(8, SampleKind::Integer, vec![[0.2, 0.3, 0.4]]);
    f.color.transfer = ColorTag::Missing;
    let raster = image::RgbaImage::from_raw(1, 1, vec![10, 20, 30, 255]).unwrap();
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("diagnostic.png");
    f.save_preview_snapshot(&path, crate::video::DisplayMode::Auto, None, &raster)
        .unwrap();
    let mut reader = png::Decoder::new(BufReader::new(File::open(path).unwrap()))
        .read_info()
        .unwrap();
    assert!(reader.info().coding_independent_code_points.is_none());
    assert!(reader.info().srgb.is_none());
    let mut bytes = vec![0; reader.output_buffer_size().unwrap()];
    let info = reader.next_frame(&mut bytes).unwrap();
    assert_eq!(&bytes[..info.buffer_size()], raster.as_raw());
}
