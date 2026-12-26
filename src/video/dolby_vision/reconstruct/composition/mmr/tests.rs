use super::super::tests::{mapping, sized_codes};
use super::*;
use crate::video::dolby_vision::{core_tests::assert_reference, fixtures::paired_mmr};

fn evaluate(mapping: &Mapping, constant: i64, coefficients: &[[i64; 7]], signal: [u16; 3]) -> u16 {
    let clamped = std::array::from_fn(|i| {
        signal[i].clamp(
            mapping.curves[i].pivots[0],
            *mapping.curves[i].pivots.last().unwrap(),
        )
    });
    Predictor::new(constant, coefficients).evaluate(mapping.denominator, clamped)
}

#[test]
fn narrow_and_wide_paths_agree_and_bound_absolute_partial_sums() {
    let limit = i64::MAX / GRID;
    let boundary = [[limit - 3, -2, 1, 0, 0, 0, 0]];
    assert!(Predictor::new(0, &boundary).narrow);
    assert!(!Predictor::new(1, &boundary).narrow);
    assert!(!Predictor::new(i64::MIN, &[]).narrow);
    let rows = [
        [8_349_101, -3_443_223, 139, 9_954_197, -42, -51, 93_981],
        [-601, 43, 303_847, 12, 100, 245_678, -678_905],
        [37, -33, -59_901, 189, -43, 5_460_086, 902],
    ];
    for order in 1..=3 {
        let narrow = Predictor::new(-860_878, &rows[..order]);
        assert!(narrow.narrow);
        let wide = Predictor {
            narrow: false,
            ..narrow
        };
        for code in 0..1024 {
            let signal = [code, (code * 13 + 7) % 1024, (code * 31 + 19) % 1024];
            assert_eq!(narrow.evaluate(23, signal), wide.evaluate(23, signal));
        }
    }
}

fn reference(mapping: &Mapping, constant: i64, rows: &[[i64; 7]], codes: [u16; 3]) -> u16 {
    let v: [f64; 3] = std::array::from_fn(|i| {
        f64::from(codes[i].clamp(
            mapping.curves[i].pivots[0],
            *mapping.curves[i].pivots.last().unwrap(),
        )) / 1024.
    });
    let [a, b, c] = v;
    let quantize = |x: f64| (x * 1048576.).floor() / 1048576.;
    let first = [a, b, c, a * b, a * c, b * c, quantize(a * b * c)];
    let mut power = first;
    let scale = (1_u64 << mapping.denominator) as f64;
    let mut result = constant as f64 / scale;
    for row in rows {
        result += row
            .iter()
            .zip(power)
            .map(|(&coefficient, value)| coefficient as f64 / scale * value)
            .sum::<f64>();
        power = std::array::from_fn(|i| quantize(power[i] * first[i]));
    }
    (result.max(0.) * 65536.).floor().min(65535.) as u16
}

#[test]
fn luma_alignment_replicates_edges_and_retains_each_rounding_stage() {
    let rpu = paired_mmr(1);
    let mut source = sized_codes(&rpu, 0, 6, 4);
    source.planes[0] = vec![
        0, 100, 200, 300, 400, 500, 600, 700, 800, 900, 1000, 1023, 1023, 1023, 1023, 1023, 1023,
        1023, 1023, 1023, 1023, 1023, 1023, 1023,
    ]
    .into_boxed_slice();
    assert_eq!(aligned_luma(&source, 0, 0), 325);
    assert_eq!(aligned_luma(&source, 1, 0), 500);
    assert_eq!(aligned_luma(&source, 2, 0), 691);
    for x in 0..3 {
        assert_eq!(aligned_luma(&source, x, 1), 1023);
    }
    source.planes[0] = vec![0; 24].into_boxed_slice();
    source.planes[0][7] = 2;
    assert_eq!(aligned_luma(&source, 0, 0), 1);
    assert_eq!((2 + 4) / 8, 0); // A collapsed one-round filter would disagree.
}

#[test]
fn native_luma_filter_precedes_pivot_clamp_not_the_other_way_around() {
    let rpu = paired_mmr(1);
    let mut source = sized_codes(&rpu, 0, 4, 2);
    source.planes[0] = vec![0, 1023, 0, 0, 0, 1023, 0, 0].into_boxed_slice();
    let mut map = mapping(&rpu);
    map.curves[0].pivots = vec![128, 768];
    let y = aligned_luma(&source, 0, 0);
    assert_eq!(y, 256);
    let unit = 1 << map.denominator;
    assert_eq!(
        evaluate(&map, 0, &[[unit, 0, 0, 0, 0, 0, 0]], [y, 512, 512]),
        16384
    );
    // Clipping each source neighbor first would create 288, not 256.
    assert_eq!((3 * 128 + 768 + 2) / 4, 288);
}

#[test]
fn every_order_and_basis_matches_separately_quantized_dyadic_reference() {
    let mut map = mapping(&paired_mmr(3));
    let unit = 1_i64 << map.denominator;
    for (component, curve) in map.curves.iter_mut().enumerate() {
        curve.pivots = vec![component as u16 * 31, 1023 - component as u16 * 17];
    }
    for order in 1..=3 {
        for slot in 0..7 {
            for coefficient in [-unit / 2, unit / 16, unit * 16] {
                let mut rows = vec![[0; 7]; order];
                rows[order - 1][slot] = coefficient;
                for i in 0..1024_u16 {
                    let samples = [i, (i * 13 + 7) % 1024, (i * 31 + 19) % 1024];
                    let actual = evaluate(&map, unit / 8, &rows, samples);
                    assert_eq!(
                        actual,
                        reference(&map, unit / 8, &rows, samples),
                        "order={order} slot={slot} sample={samples:?}"
                    );
                }
            }
        }
    }
}

#[test]
fn staged_cross_terms_differ_from_unrounded_float_monomials() {
    let map = mapping(&paired_mmr(3));
    let unit = 1_i64 << map.denominator;
    let mut differences = [false; 3];
    for order in 1..=3 {
        let mut rows = vec![[0; 7]; order];
        rows[order - 1][6] = unit * 23;
        for i in 1..512_u16 {
            let samples = [i, (i * 7 + 3) % 512, (i * 11 + 5) % 512];
            let got = evaluate(&map, 0, &rows, samples);
            let xyz = samples
                .into_iter()
                .map(|v| f64::from(v) / 1024.)
                .product::<f64>();
            let wrong = (23. * xyz.powi(order as i32) * 65536.).floor().min(65535.) as u16;
            differences[order - 1] |= got != wrong;
        }
    }
    assert_eq!(
        differences, [true; 3],
        "fixture must expose intermediate truncation, not just constant neutral output"
    );
}

#[test]
fn signed_extremes_cancel_before_final_clip_without_overflow() {
    let map = mapping(&paired_mmr(3));
    let mut rows = [[0; 7]; 3];
    rows[0][0] = i64::MAX;
    rows[0][1] = -i64::MAX;
    assert_eq!(evaluate(&map, 0, &rows, [511, 511, 300]), 0);
    assert_eq!(
        evaluate(&map, i64::MAX, &[[i64::MAX; 7]; 3], [1023; 3]),
        65535
    );
    assert_eq!(evaluate(&map, i64::MIN, &[[i64::MIN; 7]; 3], [1023; 3]), 0);
}

#[test]
fn mmr_runs_before_residual_and_color_without_reusing_mapped_luma() {
    for order in 1..=3 {
        let rpu = paired_mmr(order);
        assert_reference(&rpu.write_hevc_unspec62_nalu().unwrap());
        let mut base = sized_codes(&rpu, 0, 6, 4);
        for (i, value) in base.planes[0].iter_mut().enumerate() {
            *value = 450 + ((i * 17) % 100) as u16;
        }
        base.planes[1] = vec![490, 500, 510, 520, 530, 540].into_boxed_slice();
        base.planes[2] = vec![540, 530, 520, 510, 500, 490].into_boxed_slice();
        let extra = Arc::new(sized_codes(&rpu, 513, 6, 4));
        let source = Arc::new(base.with_enhancement(extra).unwrap());
        let map = mapping(&rpu);
        let before = source.planes.clone();
        let actual = planes(&source, &map).unwrap();
        for p in [1, 2] {
            let Piece::Mmr {
                constant,
                coefficients,
            } = &map.curves[p].pieces[0]
            else {
                panic!()
            };
            for (i, &sample) in actual[p].iter().enumerate() {
                let signal = [
                    aligned_luma(&source, i % 3, i / 3),
                    source.planes[1][i],
                    source.planes[2][i],
                ];
                let predicted = reference(&map, *constant, coefficients, signal);
                assert_eq!(sample, combine(predicted, 0));
            }
        }
        let mut changed = map.clone();
        changed.curves[0].pieces[0] = Piece::Polynomial([0; 3]);
        let new = planes(&source, &changed).unwrap();
        assert_eq!(actual[1], new[1]);
        assert_eq!(actual[2], new[2]);
        assert_ne!(actual[0], new[0]);
        let frame = source.clone().reconstruct().unwrap();
        assert!(frame.dovi_reconstructed());
        let dm = {
            let Inspection::Header { body: Ok(body), .. } = source.color.dolby_vision_rpu() else {
                panic!()
            };
            body.dm.unwrap()
        };
        let transform = Transform::new(&dm).unwrap();
        for workers in 1..=4 {
            let mut output = vec![[0.; 3]; 24];
            render::parallel(
                &source,
                &render::Core::analytic(&map, &transform),
                &mut output,
                workers,
                Some(&actual),
            )
            .unwrap();
            assert_eq!(output, frame.rgb());
        }
        assert_eq!(source.planes, before);
    }
}

#[test]
fn explicit_paired_pipeline_keeps_zero_residual_mel_and_fel_predictions_identical() {
    use dolby_vision::rpu::ConversionMode;
    let mut rpu = paired_mmr(3);
    let make = |rpu: &_| {
        let mut base = sized_codes(rpu, 512, 6, 4);
        for (i, sample) in base.planes[0].iter_mut().enumerate() {
            *sample = 400 + (i * 13 % 200) as u16;
        }
        Arc::new(
            base.with_enhancement(Arc::new(sized_codes(rpu, 512, 6, 4)))
                .unwrap(),
        )
    };
    let fel = make(&rpu).reconstruct().unwrap();
    rpu.convert_with_mode(ConversionMode::ToMel).unwrap();
    let mel = make(&rpu).reconstruct().unwrap();
    assert_eq!(
        fel.rgb(),
        mel.rgb(),
        "version-1 paired prediction must not switch to a float-grid MMR path when NLQ becomes canonical zero"
    );
}

#[test]
fn native_chroma_pivot_selects_between_polynomial_and_mmr_pieces_exactly() {
    let rpu = paired_mmr(1);
    let mut base = sized_codes(&rpu, 512, 4, 2);
    base.planes[1] = vec![511, 512].into_boxed_slice();
    let source = base
        .with_enhancement(Arc::new(sized_codes(&rpu, 512, 4, 2)))
        .unwrap();
    let mut map = mapping(&rpu);
    let unit = 1 << map.denominator;
    map.curves[1].pivots = vec![0, 512, 1023];
    map.curves[1].pieces = vec![
        Piece::Polynomial([unit / 4, 0, 0]),
        Piece::Mmr {
            constant: 3 * unit / 4,
            coefficients: vec![[0; 7]],
        },
    ];
    let result = planes(&source, &map).unwrap();
    assert_eq!(&*result[1], &[1024, 3072]);
}

#[test]
fn unknown_phase_luma_method_and_order_reject_instead_of_approximating() {
    let rpu = paired_mmr(1);
    let mut map = mapping(&rpu);
    for phase in [1, 3, 4, 5] {
        let mut base = sized_codes(&rpu, 512, 4, 2);
        base.chroma_location = phase;
        let mut extra = sized_codes(&rpu, 512, 4, 2);
        extra.chroma_location = phase;
        let paired = base.with_enhancement(Arc::new(extra)).unwrap();
        assert!(Arc::new(paired).reconstruct().is_err());
    }
    for rows in [vec![], vec![[0; 7]; 4]] {
        map.curves[1].pieces[0] = Piece::Mmr {
            constant: 0,
            coefficients: rows,
        };
        assert!(check_mapping(&map).is_err());
    }
    map = mapping(&rpu);
    map.curves[0].pieces[0] = map.curves[1].pieces[0].clone();
    assert!(check_mapping(&map).is_err());
}
