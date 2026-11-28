mod dovi;
use super::*;
use crate::video::{SampleKind, SourceFamily, SourceFormat};

fn frame(transfer: i64, primaries: i64, rgb: Vec<[f32; 3]>, width: u32) -> VideoFrame {
    VideoFrame::new(
        width,
        (rgb.len() / width as usize) as u32,
        rgb,
        SourceFormat {
            family: SourceFamily::Rgb,
            sample: SampleKind::Integer,
            bits: 16,
            subsampling: (0, 0),
        },
        ColorMetadata {
            transfer: ColorTag::Value(transfer),
            primaries: ColorTag::Value(primaries),
            matrix: ColorTag::Value(0),
            range: ColorTag::Value(1),
            ..Default::default()
        },
    )
    .unwrap()
}
fn near(a: f64, b: f64, tolerance: f64) {
    assert!((a - b).abs() <= tolerance, "{a} != {b}");
}

#[test]
fn pq_and_hlg_reference_values_and_endpoints() {
    near(pq_eotf(0.), 0., 1e-12);
    near(pq_eotf(1.), 10000., 1e-8);
    near(pq_eotf(0.508078421517399), 100., 1e-8);
    near(pq_eotf(0.5806888810416109), 203., 1e-7);
    near(pq_eotf(0.751827096247041), 1000., 1e-7);
    near(hlg_scene(0.), 0., 1e-12);
    near(hlg_scene(0.5), 1. / 12., 1e-12);
    near(hlg_scene(1.), 1., 3e-8);
    let hlg_white_nits = 1000. * hlg_scene(0.75).powf(1.2);
    near(hlg_white_nits, 203.152, 0.001);
    near(srgb_decode(0.5), 0.21404114048223255, 1e-14);
    near(srgb_encode(0.21404114048223255), 0.5, 1e-14);
}

#[test]
fn matrices_match_standard_chromaticities_and_d65_white() {
    for (matrix, chromaticities) in [
        (REC709, [(0.64, 0.33), (0.30, 0.60), (0.15, 0.06)]),
        (REC2020, [(0.708, 0.292), (0.170, 0.797), (0.131, 0.046)]),
        (P3, [(0.68, 0.32), (0.265, 0.69), (0.15, 0.06)]),
    ] {
        for (column, (x, y)) in chromaticities.into_iter().enumerate() {
            let sum = matrix[0][column] + matrix[1][column] + matrix[2][column];
            near(matrix[0][column] / sum, x, 1e-12);
            near(matrix[1][column] / sum, y, 1e-12);
        }
        let white = apply(matrix, [1.; 3]);
        near(white[0], 0.3127 / 0.3290, 1e-12);
        near(white[1], 1., 1e-12);
        near(white[2], (1. - 0.3127 - 0.3290) / 0.3290, 1e-12);
        let converted = apply(
            conversion(matrix, DisplayTarget::DisplayP3),
            [0.2, 0.4, 0.6],
        );
        for (got, want) in apply(P3, converted)
            .into_iter()
            .zip(apply(matrix, [0.2, 0.4, 0.6]))
        {
            near(got, want, 1e-12);
        }
    }
}

#[test]
fn tone_shoulder_is_monotonic_continuous_and_preserves_shadows() {
    near(shoulder(0.), 0., 1e-14);
    near(shoulder(20.3), 0.1, 1e-14);
    near(shoulder(101.5), 0.5, 1e-14);
    near(shoulder(203.), 0.75, 1e-14);
    near(shoulder(1000.), 0.94925, 1e-14);
    let mut last = 0.;
    for n in 0..=10000 {
        let mapped = shoulder(n as f64);
        assert!(mapped >= last && mapped <= 1.);
        last = mapped;
    }
    let eps = 0.0001;
    near(
        (shoulder(101.5 + eps) - shoulder(101.5)) / eps,
        1. / 203.,
        1e-8,
    );
}

#[test]
fn sdr_is_not_tone_mapped_and_video_transfer_assumption_is_explicit() {
    let f = frame(13, 12, vec![[0.75; 3]], 1);
    let transform = plan(&f, DisplayMode::Auto, DisplayTarget::DisplayP3).unwrap();
    for v in transform.pixel([0.75; 3]) {
        near(v, 0.75, 1e-12);
    }
    let f = frame(1, 1, vec![[0.5; 3]], 1);
    let transform = plan(&f, DisplayMode::Auto, DisplayTarget::DisplayP3).unwrap();
    for v in transform.pixel([0.5; 3]) {
        near(v, srgb_encode(0.5_f64.powf(2.4)), 1e-12);
    }
    assert!(
        transform
            .presentation
            .describe(&f.color)
            .contains("BT.1886")
    );
}

#[test]
fn gamut_compression_stays_bounded_and_preserves_luminance() {
    let outside = apply(conversion(REC2020, DisplayTarget::DisplayP3), [0., 1., 0.]);
    assert!(outside.iter().any(|v| *v < 0. || *v > 1.));
    let mapped = gamut(outside, P3[1]);
    assert!(mapped.iter().all(|v| (0. ..=1.).contains(v)));
    near(dot(P3[1], mapped), dot(P3[1], outside), 1e-12);
}

#[test]
fn auto_uses_diagnostic_for_ambiguous_dv_or_unverified_sources() {
    let mut f = frame(16, 9, vec![[0.5; 3]], 1);
    assert_eq!(
        present(&f, DisplayMode::Auto, DisplayTarget::DisplayP3)
            .unwrap()
            .presentation
            .encoding,
        Encoding::Pq
    );
    for change in [0, 1, 2, 3, 4, 5] {
        f.color = ColorMetadata {
            transfer: ColorTag::Value(16),
            primaries: ColorTag::Value(9),
            range: ColorTag::Value(1),
            ..Default::default()
        };
        match change {
            0 => f.color.transfer = ColorTag::Missing,
            1 => f.color.primaries = ColorTag::Value(99),
            2 => f.color.dolby_vision_present = true,
            3 => f.color.matrix_assumed_709 = true,
            4 => f.color.range = ColorTag::Missing,
            _ => f.color.transfer = ColorTag::Value(8),
        }
        let shown = present(&f, DisplayMode::Auto, DisplayTarget::DisplayP3).unwrap();
        assert_eq!(shown.presentation.encoding, Encoding::Diagnostic);
        assert_eq!(shown.rgba, f.diagnostic_rgba8().unwrap());
    }
    let f = frame(16, 9, vec![[0.5; 3]], 1);
    assert_eq!(
        present(&f, DisplayMode::Diagnostic, DisplayTarget::DisplayP3)
            .unwrap()
            .presentation
            .encoding,
        Encoding::Diagnostic
    );
    assert_eq!(
        present(&f, DisplayMode::Auto, DisplayTarget::Unverified)
            .unwrap()
            .presentation
            .encoding,
        Encoding::Diagnostic
    );
}

#[test]
fn per_frame_metadata_is_replanned_and_nonfinite_auto_is_diagnostic() {
    let mut f = frame(16, 9, vec![[0.75, 0.5, 0.25]], 1);
    let pq = present(&f, DisplayMode::Auto, DisplayTarget::DisplayP3).unwrap();
    f.color.transfer = ColorTag::Value(18);
    let hlg = present(&f, DisplayMode::Auto, DisplayTarget::DisplayP3).unwrap();
    assert_ne!(pq.rgba, hlg.rgba);
    assert_eq!(hlg.presentation.encoding, Encoding::Hlg);
    let f = frame(16, 9, vec![[f32::NAN, 0.5, 1.]], 1);
    let invalid = present(&f, DisplayMode::Auto, DisplayTarget::DisplayP3).unwrap();
    assert_eq!(invalid.presentation.encoding, Encoding::Diagnostic);
    assert_eq!(invalid.rgba, f.diagnostic_rgba8().unwrap());
    near(srgb_decode(-0.5), -0.21404114048223255, 1e-14);
}

#[test]
fn accelerated_curves_track_the_analytic_reference_without_source_quantization() {
    for transfer in [1, 4, 5, 13, 16, 18] {
        let f = frame(transfer, 9, vec![[0.5; 3]], 1);
        let transform = plan(&f, DisplayMode::Auto, DisplayTarget::DisplayP3).unwrap();
        let pipeline = fast::Pipeline::new(&transform).unwrap();
        let mut max_code_error: f64 = 0.;
        for n in 0..=65535 {
            let v = n as f32 / 65535.;
            let source = [v, v.sqrt(), (1. - v) * 0.7];
            let exact = transform.pixel(source);
            let accelerated = pipeline.pixel(source).map(f64::from);
            for (a, b) in exact.into_iter().zip(accelerated) {
                max_code_error = max_code_error.max((a - b).abs() * 255.);
            }
        }
        assert!(
            max_code_error < 0.02,
            "transfer {transfer}: maximum error {max_code_error} output code values"
        );
        for source in [[-0.02, 0.1, 1.2], [4., -0.5, 1e-10], [f32::MAX, 1., 0.1]] {
            let exact = transform.pixel(source);
            let accelerated = pipeline.pixel(source).map(f64::from);
            for (a, b) in exact.into_iter().zip(accelerated) {
                assert!((a - b).abs() * 255. < 0.02);
            }
        }
    }
}

#[test]
fn row_kernels_match_the_reference_for_colors_signed_excursions_and_tails() {
    let width = 129;
    let mut seed = 0x12345678_u32;
    let input: Vec<[f32; 3]> = (0..width * 137)
        .map(|i| {
            if i % 521 == 0 {
                return [f32::MAX, -0.01, 0.5];
            }
            std::array::from_fn(|_| {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                (seed as f64 / u32::MAX as f64 * 1.2 - 0.1) as f32
            })
        })
        .collect();
    for (target, primaries) in [DisplayTarget::DisplayP3, DisplayTarget::Srgb]
        .into_iter()
        .flat_map(|target| [1, 9, 12].map(|primaries| (target, primaries)))
    {
        for transfer in [1, 4, 5, 13, 16, 18] {
            let f = frame(transfer, primaries, input.clone(), width as u32);
            let transform = plan(&f, DisplayMode::Auto, target).unwrap();
            let shown = present(&f, DisplayMode::Auto, target).unwrap();
            for (i, (source, actual)) in input.iter().zip(shown.rgba.as_chunks::<4>().0).enumerate()
            {
                let exact = transform.pixel(*source);
                let noise = (f64::from(BAYER[(i / width) & 7][(i % width) & 7]) + 0.5) / 64. - 0.5;
                for c in 0..3 {
                    let expected = (exact[c] * 255. + noise).round().clamp(0., 255.) as u8;
                    assert!(
                        actual[c].abs_diff(expected) <= 1,
                        "{target:?}, transfer {transfer}, primaries {primaries}, pixel {i}, channel {c}"
                    );
                }
                assert_eq!(actual[3], 255);
            }
            assert_eq!(f.rgb(), &input);
        }
    }
}

#[test]
fn pq_sdr_neutral_and_saturated_ramps_match_the_scalar_reference() {
    let input: Vec<_> = (0..=1023)
        .flat_map(|code| {
            let v = code as f32 / 1023.;
            [[v; 3], [v, 0., 0.], [0., v, 0.], [0., 0., v], [v, v, 0.]]
        })
        .collect();
    let f = frame(16, 9, input, 128);
    let target = DisplayTarget::Srgb;
    let transform = plan(&f, DisplayMode::Auto, target).unwrap();
    let raster = present(&f, DisplayMode::Auto, target).unwrap();
    let (pixels, _) = raster.rgba.as_chunks::<4>();
    for (i, (pixel, &source)) in pixels.iter().zip(f.rgb()).enumerate() {
        let noise = (f64::from(BAYER[(i / 128) & 7][i & 7]) + 0.5) / 64. - 0.5;
        for (actual, expected) in pixel.iter().zip(transform.pixel(source)) {
            let code = (expected * 255. + noise).round() as u8;
            assert!(actual.abs_diff(code) <= 1, "source {source:?}, pixel {i}");
        }
        assert_eq!(pixel[3], 255);
    }
}

#[test]
fn pq_sdr_neutral_tones_match_between_macos_p3_and_linux_srgb_targets() {
    let input: Vec<_> = (0..=1023).map(|code| [code as f32 / 1023.; 3]).collect();
    let f = frame(16, 9, input, 128);
    let p3 = present(&f, DisplayMode::Auto, DisplayTarget::DisplayP3).unwrap();
    let srgb = present(&f, DisplayMode::Auto, DisplayTarget::Srgb).unwrap();
    for (i, (c, p)) in srgb.rgba.iter().zip(&p3.rgba).enumerate() {
        assert!(
            c.abs_diff(*p) <= 1,
            "PQ neutral code {}, channel {}",
            i / 4,
            i % 4
        );
    }
}

#[test]
fn srgb_target_preserves_srgb_codes_and_differs_from_display_p3() {
    let src = [0.8, 0.2, 0.4];
    let f = frame(13, 1, vec![src], 1);
    let srgb = plan(&f, DisplayMode::Auto, DisplayTarget::Srgb).unwrap();
    let p3 = plan(&f, DisplayMode::Auto, DisplayTarget::DisplayP3).unwrap();
    for (actual, expected) in srgb.pixel(src).into_iter().zip(src) {
        near(actual, f64::from(expected), 1e-12);
    }
    assert!((srgb.pixel(src)[0] - p3.pixel(src)[0]).abs() > 0.05);
}

#[test]
fn hlg_gain_interpolation_resolves_near_black_colored_signals() {
    let f = frame(18, 9, vec![[0.; 3]], 1);
    let transform = plan(&f, DisplayMode::Auto, DisplayTarget::DisplayP3).unwrap();
    let pipeline = fast::Pipeline::new(&transform).unwrap();
    for n in 0..2000 {
        let v = 10_f32.powf(-(n as f32) / 200.);
        for source in [[v; 3], [v, 0., 0.], [0., v, 0.], [0., 0., v]] {
            let exact = transform.pixel(source);
            let fast = pipeline.pixel(source).map(f64::from);
            for (a, b) in exact.into_iter().zip(fast) {
                assert!((a - b).abs() * 255. < 0.02);
            }
        }
    }
}

#[test]
fn parallel_rows_are_complete_stable_and_keep_dither_coordinates_on_odd_widths() {
    let width = 137;
    let f = frame(13, 12, vec![[0.5; 3]; width * 2050], width as u32);
    let shown = present(&f, DisplayMode::Auto, DisplayTarget::DisplayP3).unwrap();
    assert_eq!(
        shown.rgba,
        present(&f, DisplayMode::Auto, DisplayTarget::DisplayP3)
            .unwrap()
            .rgba
    );
    for (i, pixel) in shown.rgba.as_chunks::<4>().0.iter().enumerate() {
        let noise = (f64::from(BAYER[(i / width) % 8][(i % width) % 8]) + 0.5) / 64. - 0.5;
        let expected = (127.5 + noise).round() as u8;
        assert_eq!(*pixel, [expected, expected, expected, 255]);
    }
}

#[test]
fn ordered_dither_is_stable_neutral_and_has_zero_mean_bias() {
    let f = frame(13, 12, vec![[0.5; 3]; 64], 8);
    let first = present(&f, DisplayMode::Auto, DisplayTarget::DisplayP3).unwrap();
    assert_eq!(
        first.rgba,
        present(&f, DisplayMode::Auto, DisplayTarget::DisplayP3)
            .unwrap()
            .rgba
    );
    let mut sum = 0.;
    for pixel in first.rgba.as_chunks::<4>().0 {
        assert_eq!(pixel[0], pixel[1]);
        assert_eq!(pixel[1], pixel[2]);
        assert_eq!(pixel[3], 255);
        assert!([127, 128].contains(&pixel[0]));
        sum += f64::from(pixel[0]);
    }
    near(sum / 64., 127.5, 1e-12);
    assert_eq!(f.rgb()[0], [0.5; 3]);
}
