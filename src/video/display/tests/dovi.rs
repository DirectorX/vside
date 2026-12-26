//! Kernel-only linear-nits fixtures. No fabricated production DV origin:
//! public DoviCore planning must continue to reject these ordinary RGB frames.
use super::*;
fn linear_nits_transform() -> Transform {
    Transform {
        presentation: Presentation {
            mode: DisplayMode::DoviCore,
            encoding: Encoding::DoviCore(DoviFidelity::Complete),
            target: DisplayTarget::DisplayP3,
            reason: None,
        },
        matrix: conversion(REC2020, DisplayTarget::DisplayP3),
        luma: REC2020[1],
        transfer: 8,
    }
}
#[test]
fn dv_sdr_encode_table_tracks_analytic_finish_without_decoding_or_clamping_source() {
    let transform = linear_nits_transform();
    let pipeline = fast::Pipeline::new(&transform).unwrap();
    let mut worst = 0f64;
    for n in 0..=65535 {
        let uniform = n as f32 / 65535. * 10000.;
        let logarithmic = 10f32.powf(-8. + 12. * n as f32 / 65535.);
        for v in [uniform, logarithmic] {
            for source in [[v; 3], [v, -v * 0.2, v * 0.5], [v * 0.3, v, v * 1.2]] {
                let exact = transform.pixel(source);
                let accelerated = pipeline.pixel(source);
                for (a, b) in exact.into_iter().zip(accelerated) {
                    assert!(a.is_finite() && b.is_finite());
                    worst = worst.max((a - f64::from(b)).abs() * 255.);
                }
            }
        }
    }
    for source in [
        [-100., 0., 900.],
        [10000., -1000., 20000.],
        [f32::MAX, -f32::MAX, 1e-10],
        [0., 0., 0.],
    ] {
        for (a, b) in transform
            .pixel(source)
            .into_iter()
            .zip(pipeline.pixel(source))
        {
            worst = worst.max((a - f64::from(b)).abs() * 255.);
        }
    }
    assert!(
        worst < 0.02,
        "Maximum disposable SDR encoding error {worst} code values"
    );
}
#[test]
fn dv_sdr_rows_preserve_originals_dither_and_tails_with_at_most_one_quantized_code_error() {
    let (width, height) = (131usize, 2050usize);
    let mut state = 0x12345678u32;
    let input: Vec<[f32; 3]> = (0..width * height)
        .map(|i| {
            if i % 521 == 0 {
                return [f32::MAX, -0.1, 10000.];
            }
            std::array::from_fn(|_| {
                state = state.wrapping_mul(1664525).wrapping_add(1013904223);
                (state as f64 / u32::MAX as f64 * 12000. - 2000.) as f32
            })
        })
        .collect();
    let f = frame(8, 9, input.clone(), width as u32);
    let transform = linear_nits_transform();
    assert!(
        plan(&f, DisplayMode::DoviCore, DisplayTarget::DisplayP3).is_err(),
        "Linear tag is never DV origin clearance"
    );
    let shown = fast::render(&f, &transform).unwrap();
    for (i, (source, pixel)) in input.iter().zip(shown.as_chunks::<4>().0).enumerate() {
        let exact = transform.pixel(*source);
        let noise = (f64::from(BAYER[(i / width) & 7][(i % width) & 7]) + 0.5) / 64. - 0.5;
        for c in 0..3 {
            let expected = (exact[c] * 255. + noise).round().clamp(0., 255.) as u8;
            assert!(pixel[c].abs_diff(expected) <= 1, "Pixel {i}, channel {c}");
        }
        assert_eq!(pixel[3], 255);
    }
    assert_eq!(f.rgb(), input);
    assert_eq!(shown, fast::render(&f, &transform).unwrap());
}
