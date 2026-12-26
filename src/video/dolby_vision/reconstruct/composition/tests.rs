use super::*;
use crate::video::dolby_vision::fixtures::{paired_fel as fel_rpu, paired_mmr};
use dolby_vision::rpu::dovi_rpu::DoviRpu;

fn codes(rpu: &DoviRpu, y: u16) -> OriginalCodes {
    sized_codes(rpu, y, 4, 2)
}
pub(super) fn sized_codes(rpu: &DoviRpu, y: u16, width: u32, height: u32) -> OriginalCodes {
    let mut color = ColorMetadata {
        transfer: ColorTag::Value(16),
        ..Default::default()
    };
    color.ancillary.insert(
        "DolbyVisionRPU".into(),
        MetadataValue::Data(rpu.write_hevc_unspec62_nalu().unwrap()),
    );
    OriginalCodes::new(
        width,
        height,
        [
            vec![y; (width * height) as usize],
            vec![512; (width * height / 4) as usize],
            vec![512; (width * height / 4) as usize],
        ],
        SourceFormat {
            family: SourceFamily::Yuv,
            sample: SampleKind::Integer,
            bits: 10,
            subsampling: (1, 1),
        },
        color,
        0,
        (7, 900),
    )
    .unwrap()
}
pub(super) fn mapping(rpu: &DoviRpu) -> Mapping {
    let inspection = codes(rpu, 512).color.dolby_vision_rpu();
    let Inspection::Header { body: Ok(body), .. } = inspection else {
        panic!("trusted synthetic FEL mapping");
    };
    body.mapping.unwrap()
}

#[test]
fn chroma_residuals_are_composed_in_native_planes_before_rgb_reconstruction() {
    let mut rpu = fel_rpu();
    let nlq = rpu.rpu_data_mapping.as_mut().unwrap().nlq.as_mut().unwrap();
    nlq.linear_deadzone_slope = [1 << 16; 3];
    nlq.linear_deadzone_threshold = [1 << 15; 3];
    let mut extra = codes(&rpu, 512);
    extra.planes[1] = vec![513; 2].into_boxed_slice();
    extra.planes[2] = vec![511; 2].into_boxed_slice();
    let paired = Arc::new(codes(&rpu, 512).with_enhancement(Arc::new(extra)).unwrap());
    let signal = planes(&paired, &mapping(&rpu)).unwrap();
    assert_eq!(&*signal[0], &[2048; 8]);
    assert_eq!(&*signal[1], &[2080; 2]);
    assert_eq!(&*signal[2], &[2016; 2]);
    // Expanded reference using the MIT profile81 constants and independently
    // calculated native composed codes; no production Transform invocation.
    let y = 2048. / 4096. - 0.0625;
    let u = 2080. / 4096. - 0.5;
    let v = 2016. / 4096. - 0.5;
    let pq = [
        (9574. * y + 13802. * v) / 8192.,
        (9574. * y - 1540. * u - 5348. * v) / 8192.,
        (9574. * y + 17610. * u) / 8192.,
    ];
    let expected =
        super::super::tests::p81_linear_reference(pq.map(crate::video::display::pq_eotf));
    let frame = paired.reconstruct().unwrap();
    for rgb in frame.rgb() {
        for (value, want) in rgb.iter().zip(expected) {
            assert!((f64::from(*value) - want).abs() < 0.002);
        }
    }
    assert_ne!(frame.rgb()[0][0], frame.rgb()[0][2]);
}

#[test]
fn composed_rows_match_serial_render_with_every_worker_count() {
    let rpu = fel_rpu();
    crate::video::dolby_vision::core_tests::assert_reference(
        &rpu.write_hevc_unspec62_nalu().unwrap(),
    );
    let base = sized_codes(&rpu, 512, 4, 130);
    let extra = Arc::new(sized_codes(&rpu, 513, 4, 130));
    let paired = Arc::new(base.with_enhancement(extra).unwrap());
    let Inspection::Header { body: Ok(body), .. } = paired.color.dolby_vision_rpu() else {
        panic!()
    };
    let mapping = body.mapping.unwrap();
    let transform = Transform::new(&body.dm.unwrap()).unwrap();
    let signal = planes(&paired, &mapping).unwrap();
    let expected = paired.clone().reconstruct().unwrap();
    for workers in 1..=4 {
        let mut output = vec![[0.; 3]; 520];
        render::parallel(
            &paired,
            &render::Core::analytic(&mapping, &transform),
            &mut output,
            workers,
            Some(&signal),
        )
        .unwrap();
        assert_eq!(output, expected.rgb());
    }
}

#[test]
fn paired_fel_camera_uses_composed_pixels_and_keeps_source_export_refusal() {
    use crate::video::{DisplayMode, DisplayTarget, present};
    for rpu in [fel_rpu(), paired_mmr(3)] {
        let positive = Arc::new(
            codes(&rpu, 512)
                .with_enhancement(Arc::new(codes(&rpu, 513)))
                .unwrap(),
        )
        .reconstruct()
        .unwrap();
        let zero = Arc::new(
            codes(&rpu, 512)
                .with_enhancement(Arc::new(codes(&rpu, 512)))
                .unwrap(),
        )
        .reconstruct()
        .unwrap();
        let directory = tempfile::tempdir().unwrap();
        for extension in ["png", "tiff"] {
            assert!(
                positive
                    .save_snapshot(&directory.path().join(format!("source.{extension}")), None)
                    .is_err()
            );
        }
        assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 0);
        for (i, headroom) in [None, Some(4.)].into_iter().enumerate() {
            let mut bytes = Vec::new();
            for (name, frame) in [("positive", &positive), ("zero", &zero)] {
                let shown = present(frame, DisplayMode::Auto, DisplayTarget::platform()).unwrap();
                let raster = image::RgbaImage::from_raw(4, 2, shown.rgba).unwrap();
                let path = directory.path().join(format!("{name}-{i}.png"));
                frame
                    .save_preview_snapshot(&path, DisplayMode::Auto, headroom, &raster)
                    .unwrap();
                let data = std::fs::read(path).unwrap();
                let (primaries, transfer) = if headroom.is_some() {
                    (12, 16)
                } else {
                    (DisplayTarget::platform().primaries() as u8, 13)
                };
                assert!(
                    data.windows(8)
                        .any(|w| w == [b'c', b'I', b'C', b'P', primaries, transfer, 0, 1])
                );
                bytes.push(data);
            }
            assert_ne!(bytes[0], bytes[1]);
        }
    }
}

#[test]
fn composition_rounding_and_clipping_match_independent_integer_grid() {
    for residual in [
        -65536, -257, -17, -16, -9, -8, -7, -1, 0, 1, 7, 8, 9, 16, 17, 255, 65535,
    ] {
        for prediction in 0..=65535 {
            let expected = ((f64::from(prediction) + f64::from(residual)) / 16. + 0.5)
                .floor()
                .clamp(0., 4095.) as u16;
            assert_eq!(
                combine(prediction, check_residual(residual).unwrap()),
                expected
            );
        }
    }
    for bad in [i32::MIN, -65537, 65536, i32::MAX] {
        assert!(check_residual(bad).is_err());
    }
}

#[test]
fn polynomial_prediction_has_exact_pivots_fixed_point_floor_and_saturation() {
    let denominator = 23;
    let unit = 1_i64 << denominator;
    for (coefficients, kind) in [
        ([0, unit, 0], 0),
        ([0, 0, unit], 1),
        ([-unit / 4, unit, 0], 2),
        ([i64::MAX; 3], 3),
    ] {
        let curve = Curve {
            pivots: vec![128, 768],
            pieces: vec![Piece::Polynomial(coefficients)],
        };
        for sample in 0..=1023 {
            let s = i64::from(sample.clamp(128, 768));
            let expected = match kind {
                0 => s * 64,
                1 => s * s / 16,
                2 => (s * 64 - 16384).max(0),
                _ => 65535,
            } as u16;
            assert_eq!(prediction(&curve, denominator, sample), expected);
        }
    }
    let curve = Curve {
        pivots: vec![0, 512, 1023],
        pieces: vec![
            Piece::Polynomial([unit / 4, 0, 0]),
            Piece::Polynomial([3 * unit / 4, 0, 0]),
        ],
    };
    assert_eq!(prediction(&curve, denominator, 511), 16384);
    assert_eq!(prediction(&curve, denominator, 512), 49152);
}

#[test]
fn matched_nonzero_enhancement_changes_signal_before_color_conversion() {
    let rpu = fel_rpu();
    let map = mapping(&rpu);
    assert!(!map.canonical_mel);
    let unpaired = Arc::new(codes(&rpu, 512)).reconstruct().unwrap();
    assert_eq!(
        unpaired.dovi_fidelity(),
        Some(DoviFidelity::MissingEnhancement)
    );
    let base = codes(&rpu, 512);
    let extra = Arc::new(codes(&rpu, 513));
    let saved = extra.planes.clone();
    let paired = Arc::new(base.with_enhancement(extra.clone()).unwrap());
    let composed = planes(&paired, &map).unwrap();
    assert_eq!(&*composed[0], &[2080; 8]);
    assert_eq!(&*composed[1], &[2048; 2]);
    assert_eq!(&*composed[2], &[2048; 2]);
    let frame = paired.clone().reconstruct().unwrap();
    assert!(frame.dovi_reconstructed());
    let pq = (2080. / 4096. - 0.0625) * 9574. / 8192.;
    let expected =
        super::super::tests::p81_linear_reference([crate::video::display::pq_eotf(pq); 3]);
    for rgb in frame.rgb() {
        for (value, want) in rgb.iter().zip(expected) {
            assert!((f64::from(*value) - want).abs() < 0.002);
        }
    }
    assert_eq!(paired.planes[0].as_ref(), &[512; 8]);
    assert_eq!(extra.planes, saved);
    let zero = Arc::new(
        codes(&rpu, 512)
            .with_enhancement(Arc::new(codes(&rpu, 512)))
            .unwrap(),
    )
    .reconstruct()
    .unwrap();
    assert!(frame.rgb()[0][0] > zero.rgb()[0][0]);
    let negative = Arc::new(
        codes(&rpu, 512)
            .with_enhancement(Arc::new(codes(&rpu, 511)))
            .unwrap(),
    )
    .reconstruct()
    .unwrap();
    assert!(negative.rgb()[0][0] < zero.rgb()[0][0]);
}

#[test]
fn pair_identity_and_sample_budget_reject_before_composition() {
    let rpu = fel_rpu();
    let mut extra = codes(&rpu, 512);
    extra.number += 1;
    assert!(codes(&rpu, 512).with_enhancement(Arc::new(extra)).is_err());
    let mut extra = codes(&rpu, 512);
    extra.output += 1;
    assert!(codes(&rpu, 512).with_enhancement(Arc::new(extra)).is_err());
    let mut extra = codes(&rpu, 512);
    extra.chroma_location = 1;
    assert!(codes(&rpu, 512).with_enhancement(Arc::new(extra)).is_err());
    let mut other = fel_rpu();
    other
        .rpu_data_mapping
        .as_mut()
        .unwrap()
        .nlq
        .as_mut()
        .unwrap()
        .linear_deadzone_threshold[0] += 1;
    assert!(
        codes(&rpu, 512)
            .with_enhancement(Arc::new(codes(&other, 512)))
            .is_err()
    );
    let paired = codes(&rpu, 512)
        .with_enhancement(Arc::new(codes(&rpu, 512)))
        .unwrap();
    assert!(paired.with_enhancement(Arc::new(codes(&rpu, 512))).is_err());
    let format = codes(&rpu, 512).source;
    assert!(OriginalCodes::check_paired_size(8192, 2816, &format).is_err());
    assert!(OriginalCodes::check_paired_size(3, 2, &format).is_err());
}

#[test]
fn unqualified_nlq_range_and_luma_mmr_are_not_silently_approximated() {
    let rpu = fel_rpu();
    let mut map = mapping(&rpu);
    map.curves[0].pieces[0] = Piece::Mmr {
        constant: 0,
        coefficients: vec![[0; 7]],
    };
    assert!(check_mapping(&map).is_err());
    let mut broad = fel_rpu();
    broad
        .rpu_data_mapping
        .as_mut()
        .unwrap()
        .nlq
        .as_mut()
        .unwrap()
        .vdr_in_max_int = [1; 3];
    let paired = codes(&broad, 512)
        .with_enhancement(Arc::new(codes(&broad, 513)))
        .unwrap();
    assert!(Arc::new(paired).reconstruct().is_err());
}

#[test]
fn native_plane_workers_match_serial_and_reject_half_grid_overshoot() {
    for rpu in [fel_rpu(), paired_mmr(3)] {
        let map = mapping(&rpu);
        for scale in [1, 2] {
            let patterned = |mut codes: OriginalCodes| {
                for (p, plane) in codes.planes.iter_mut().enumerate() {
                    for (i, code) in plane.iter_mut().enumerate() {
                        *code = 440 + ((i * 17 + p * 11) % 143) as u16;
                    }
                }
                codes
            };
            let base = patterned(sized_codes(&rpu, 512, 20, 28));
            let mut extra = patterned(sized_codes(&rpu, 512, 20 / scale, 28 / scale));
            if scale == 2 {
                extra.planes[0][130] = 1023;
                extra.planes[0][120] = 0;
                extra.planes[0][110] = 0;
                let pair = patterned(sized_codes(&rpu, 512, 20, 28))
                    .with_enhancement(Arc::new(extra))
                    .unwrap();
                for workers in 1..=4 {
                    let error = planes_with_workers(&pair, &map, workers).unwrap_err();
                    assert!(
                        error
                            .to_string()
                            .contains("qualified 10-bit NLQ input range")
                    );
                }
                extra = patterned(sized_codes(&rpu, 512, 10, 14));
            }
            let pair = base.with_enhancement(Arc::new(extra)).unwrap();
            let serial = planes(&pair, &map).unwrap();
            for workers in 2..=4 {
                assert_eq!(planes_with_workers(&pair, &map, workers).unwrap(), serial);
            }
        }
    }
}

#[test]
fn prepared_predictions_match_every_code_for_mixed_curve() {
    let curve = Curve {
        pivots: vec![64, 384, 640, 960],
        pieces: vec![
            Piece::Polynomial([0, 1 << 23, 0]),
            Piece::Mmr {
                constant: 0,
                coefficients: vec![[0; 7]],
            },
            Piece::Polynomial([1 << 22, -(1 << 21), 1 << 18]),
        ],
    };
    for (code, prepared) in predictions(&curve, 23).into_iter().enumerate() {
        match (code, prepared) {
            (384..640, Prediction::Mmr(1)) => {}
            (0..384 | 640..1024, Prediction::Polynomial(value)) => {
                assert_eq!(value, prediction(&curve, 23, code as u16));
            }
            _ => panic!("wrong prediction kind for code {code}"),
        }
    }
}

#[test]
fn top_left_pairs_compose_like_left_center_and_differ_only_in_chroma_upsampling() {
    for rpu in [fel_rpu(), paired_mmr(3)] {
        for half in [false, true] {
            let pair = |location: u8| {
                let mut base = sized_codes(&rpu, 512, 16, 8);
                let size = if half { (8, 4) } else { (16, 8) };
                let mut extra = sized_codes(&rpu, 512, size.0, size.1);
                for (p, plane) in base.planes.iter_mut().enumerate() {
                    for (i, v) in plane.iter_mut().enumerate() {
                        *v = 440 + ((i * 37 + p * 11) % 140) as u16;
                    }
                }
                for (p, plane) in extra.planes.iter_mut().enumerate() {
                    for (i, v) in plane.iter_mut().enumerate() {
                        *v = 500 + ((i * 7 + p * 3) % 24) as u16;
                    }
                }
                base.chroma_location = location;
                extra.chroma_location = location;
                Arc::new(base.with_enhancement(Arc::new(extra)).unwrap())
            };
            let (left, top_left) = (pair(0), pair(2));
            let map = mapping(&rpu);
            // Same 12-bit signal: ETSI has no location-dependent composition.
            let signal = planes(&left, &map).unwrap();
            assert_eq!(signal, planes(&top_left, &map).unwrap());
            let [left, top_left] = [left, top_left].map(|p| p.reconstruct().unwrap());
            assert_eq!(top_left.dovi_fidelity(), Some(DoviFidelity::Complete));
            // The declared location must still move chroma against luma.
            assert_ne!(left.rgb(), top_left.rgb());
        }
    }
    for location in [1, 3, 4, 5] {
        assert!(OriginalCodes::check_enhancement_grid((16, 8), (8, 4), location, true).is_err());
    }
}
