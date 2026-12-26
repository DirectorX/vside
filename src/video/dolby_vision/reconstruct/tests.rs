mod chroma;
mod fidelity;
mod mel;
mod ownership;
use super::*;
use crate::video::{DisplayMode, DisplayTarget, MetadataValue, present};
use dolby_vision::rpu::{dovi_rpu::DoviRpu, generate::GenerateConfig};
fn original(subsampling: (u8, u8), location: u8) -> OriginalCodes {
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
    let cw = 4usize.div_ceil(1 << subsampling.0);
    let ch = 2usize.div_ceil(1 << subsampling.1);
    OriginalCodes::new(
        4,
        2,
        [vec![512; 8], vec![512; cw * ch], vec![512; cw * ch]],
        SourceFormat {
            family: SourceFamily::Yuv,
            sample: SampleKind::Integer,
            bits: 10,
            subsampling,
        },
        color,
        location,
        (3, 900),
    )
    .unwrap()
}
pub(super) fn p81_linear_reference([r, g, b]: [f64; 3]) -> [f64; 3] {
    // Expanded numerical reference: retain the RPU's quantized HPE matrix;
    // it is NOT exactly canceled by the canonical inverse.
    let l = (7222. * r + 8771. * g + 390. * b) / 16384.;
    let m = (2654. * r + 12430. * g + 1300. * b) / 16384.;
    let s = (422. * g + 15962. * b) / 16384.;
    [
        3.06441879 * l - 2.16597676 * m + 0.10155818 * s,
        -0.65612108 * l + 1.78554118 * m - 0.12943749 * s,
        0.01736321 * l - 0.04725154 * m + 1.03004253 * s,
    ]
}
#[test]
fn owned_codes_reconstruct_before_rgb_and_cannot_be_exported_as_source() {
    let original = Arc::new(original((1, 1), 0));
    let planes = original.planes.clone();
    let frame = original.clone().reconstruct().unwrap();
    assert_eq!(original.planes, planes);
    assert!(frame.dovi_reconstructed());
    let expected = p81_linear_reference(
        [crate::video::display::pq_eotf((512. / 1024. - 0.0625) * 9574. / 8192.); 3],
    );
    for rgb in frame.rgb() {
        for (channel, expected) in rgb.iter().zip(expected) {
            assert!((f64::from(*channel) - expected).abs() < 0.002);
        }
    }
    assert!(frame.diagnostic_rgba8().is_err());
    let automatic = present(&frame, DisplayMode::Auto, DisplayTarget::DisplayP3).unwrap();
    assert_eq!(automatic.presentation.mode, DisplayMode::Auto);
    let shown = present(&frame, DisplayMode::DoviCore, DisplayTarget::DisplayP3).unwrap();
    assert_eq!(shown.rgba.len(), 32);
    assert!(shown.presentation.badge(&frame.color).contains("DV"));
    assert_eq!(automatic.rgba, shown.rgba);
    assert!(present(&frame, DisplayMode::DoviCore, DisplayTarget::Unverified).is_err());
    #[cfg(target_os = "macos")]
    {
        use crate::video::HdrTransform;
        assert_eq!(
            HdrTransform::new(&frame, 4.)
                .unwrap()
                .uniforms(4, 2)
                .dimensions_transfer[2],
            8
        );
        let native = HdrTransform::for_mode(&frame, DisplayMode::DoviCore, 16.).unwrap();
        assert_eq!(native.uniforms(4, 2).dimensions_transfer[2], 8);
        for (actual, source) in native.pixel(frame.rgb()[0]).into_iter().zip(frame.rgb()[0]) {
            assert!(
                (actual - f64::from(source) / 203.).abs() < 0.001,
                "Linear nits must not be decoded/clamped as PQ or HLG"
            );
        }
        assert!(HdrTransform::for_mode(&frame, DisplayMode::Diagnostic, 4.).is_err());
        assert!(HdrTransform::for_mode(&frame, DisplayMode::DoviCore, f64::NAN).is_err());
    }
}
#[test]
fn chroma_siting_bilinear_edges_and_raw_code_scale_are_explicit() {
    let mut left = original((1, 1), 0);
    left.planes[1] = vec![0, 1023].into_boxed_slice();
    assert_eq!(left.code(0, 0)[1], 0.);
    assert_eq!(left.code(1, 0)[1], 511.5);
    assert_eq!(left.code(3, 1)[1], 1023.);
    left.chroma_location = 1;
    assert_eq!(left.code(1, 0)[1], 255.75);
    let h = super::super::with_payload(
        &DoviRpu::profile81_config(&GenerateConfig::default())
            .unwrap()
            .write_rpu()
            .unwrap(),
        |b, f| super::super::body::Body::parse(b, &super::super::header(b, f)?),
    )
    .unwrap();
    let mapping = h.mapping.unwrap();
    assert_eq!(reshape(&mapping, [0., 0.5, 1.]), [0., 0.5, 1023. / 1024.]);
}
#[test]
fn nonneutral_color_matrix_order_and_pivot_boundaries_are_correct() {
    let original = original((0, 0), 0);
    let Inspection::Header { body: Ok(body), .. } = original.color.dolby_vision_rpu() else {
        panic!("Missing fixture core")
    };
    let t = Transform::new(body.dm.as_ref().unwrap()).unwrap();
    let v = [0.4, 0.6, 0.3];
    let y = v[0] - 0.0625;
    let u = v[1] - 0.5;
    let w = v[2] - 0.5;
    let expected = [
        (9574. * y + 13802. * w) / 8192.,
        (9574. * y - 1540. * u - 5348. * w) / 8192.,
        (9574. * y + 17610. * u) / 8192.,
    ]
    .map(crate::video::display::pq_eotf);
    for (a, b) in t.pixel(v).into_iter().zip(p81_linear_reference(expected)) {
        assert!((a - b).abs() < 1e-8);
    }
    let mut m = body.mapping.clone().unwrap();
    m.curves[0].pivots = vec![0, 512, 1023];
    m.curves[0].pieces = vec![
        Piece::Polynomial([1 << 21, 0, 0]),
        Piece::Polynomial([3 << 21, 0, 0]),
    ];
    assert_eq!(reshape(&m, [0.5 - 1e-9, 0.5, 0.5])[0], 0.25);
    assert_eq!(reshape(&m, [0.5, 0.5, 0.5])[0], 0.75);
}
#[test]
fn dense_p84_reshape_matches_independent_monomial_expansion() {
    let rpu = DoviRpu::profile84_config(&GenerateConfig::default())
        .unwrap()
        .write_rpu()
        .unwrap();
    let body = super::super::with_payload(&rpu, |b, f| {
        super::super::body::Body::parse(b, &super::super::header(b, f)?)
    })
    .unwrap();
    let m = body.mapping.unwrap();
    let reference = |input: [f64; 3]| {
        let s: [f64; 3] = std::array::from_fn(|c| {
            input[c].clamp(
                f64::from(m.curves[c].pivots[0]) / 1024.,
                f64::from(*m.curves[c].pivots.last().unwrap()) / 1024.,
            )
        });
        let powers = [
            [1, 0, 0],
            [0, 1, 0],
            [0, 0, 1],
            [1, 1, 0],
            [1, 0, 1],
            [0, 1, 1],
            [1, 1, 1],
        ];
        std::array::from_fn::<_, 3, _>(|c| {
            let curve = &m.curves[c];
            let index = curve
                .pivots
                .windows(2)
                .position(|w| s[c] < f64::from(w[1]) / 1024.)
                .unwrap_or(curve.pieces.len() - 1);
            let sum = match &curve.pieces[index] {
                Piece::Polynomial(k) => k
                    .iter()
                    .enumerate()
                    .map(|(i, k)| *k as f64 * s[c].powi(i as i32))
                    .sum::<f64>(),
                Piece::Mmr {
                    constant,
                    coefficients,
                } => {
                    *constant as f64
                        + coefficients
                            .iter()
                            .enumerate()
                            .map(|(order, row)| {
                                row.iter()
                                    .zip(powers)
                                    .map(|(k, p)| {
                                        *k as f64
                                            * (0..3)
                                                .map(|c| s[c].powi(p[c] * (order as i32 + 1)))
                                                .product::<f64>()
                                    })
                                    .sum::<f64>()
                            })
                            .sum::<f64>()
                }
            };
            (sum / (1u64 << m.denominator) as f64).clamp(0., 1.)
        })
    };
    for x in -1..=9 {
        for y in -1..=9 {
            for z in -1..=9 {
                let input = [x, y, z].map(|v| f64::from(v) / 8.);
                for (a, b) in reshape(&m, input).into_iter().zip(reference(input)) {
                    assert!((a - b).abs() < 2e-12);
                }
            }
        }
    }
}
#[test]
fn unsupported_input_and_missing_state_do_not_guess() {
    let mut o = original((0, 0), 0);
    o.color = ColorMetadata::default();
    assert!(Arc::new(o).reconstruct().is_err());
    let mut source = original((0, 0), 0).source;
    source.bits = 16;
    assert!(OriginalCodes::check_size(4, 2, &source).is_err());
    source.bits = 10;
    assert!(OriginalCodes::check_size(20000, 20000, &source).is_err());
    assert!(inverse([[0.; 3]; 3]).is_err());
}
#[test]
fn decoded_display_facts_never_silently_change_core_pixels_or_signal_primaries() {
    use dolby_vision::rpu::extension_metadata::blocks::{
        ExtMetadataBlock, ExtMetadataBlockLevel2, ExtMetadataBlockLevel5, ExtMetadataBlockLevel8,
        ExtMetadataBlockLevel9, ExtMetadataBlockLevel10,
    };
    let baseline = Arc::new(original((0, 0), 0)).reconstruct().unwrap();
    let mut rpu = DoviRpu::profile81_config(&GenerateConfig::default()).unwrap();
    let dm = rpu.vdr_dm_data.as_mut().unwrap();
    dm.replace_metadata_block(ExtMetadataBlock::Level2(ExtMetadataBlockLevel2 {
        target_max_pq: 3000,
        trim_slope: 0,
        trim_offset: 4095,
        trim_power: 4095,
        trim_chroma_weight: 0,
        trim_saturation_gain: 4095,
        ms_weight: -1,
    }))
    .unwrap();
    // These offsets intentionally exceed this tiny script frame. They are
    // original declarations, NOT permission to crop a transformed graph output.
    dm.replace_metadata_block(ExtMetadataBlock::Level5(
        ExtMetadataBlockLevel5::from_offsets(8191, 4096, 1234, 1),
    ))
    .unwrap();
    dm.replace_metadata_block(ExtMetadataBlock::Level8(ExtMetadataBlockLevel8 {
        trim_slope: 0,
        trim_offset: 4095,
        trim_power: 4095,
        ..Default::default()
    }))
    .unwrap();
    // Dolby's mastering guide identifies L9 as mastering-display primaries,
    // distinct from encoded signal gamut. P3 mastering must not retag/re-gamut
    // the canonical reconstructed linear BT.2020 frame.
    dm.replace_metadata_block(ExtMetadataBlock::Level9(
        ExtMetadataBlockLevel9::default_dci_p3(),
    ))
    .unwrap();
    dm.replace_metadata_block(ExtMetadataBlock::Level10(ExtMetadataBlockLevel10 {
        target_display_index: 200,
        target_max_pq: 3000,
        target_min_pq: 0,
        target_primary_index: 2,
        ..Default::default()
    }))
    .unwrap();
    let mut input = original((0, 0), 0);
    input.color.ancillary.insert(
        "DolbyVisionRPU".into(),
        MetadataValue::Data(rpu.write_rpu().unwrap()),
    );
    let original = Arc::new(input);
    let planes = original.planes.clone();
    let frame = original.clone().reconstruct().unwrap();
    assert_eq!(frame.dimensions(), baseline.dimensions());
    assert!(
        frame
            .rgb()
            .iter()
            .map(|v| v.map(f32::to_bits))
            .eq(baseline.rgb().iter().map(|v| v.map(f32::to_bits)))
    );
    assert_eq!(original.planes, planes);
    assert!(frame.describe().contains("no automatic crop"));
    assert!(frame.describe().contains("not encoded signal primaries"));
    assert!(frame.describe().contains("not measured panel capabilities"));
    assert_eq!(frame.color.primaries, ColorTag::Value(9));
}
#[test]
fn parsed_future_dm_version_is_not_reconstruction_clearance() {
    use dolby_vision::rpu::extension_metadata::blocks::{
        ExtMetadataBlock, ExtMetadataBlockLevel254,
    };
    let mut rpu = DoviRpu::profile81_config(&GenerateConfig::default()).unwrap();
    rpu.vdr_dm_data
        .as_mut()
        .unwrap()
        .replace_metadata_block(ExtMetadataBlock::Level254(ExtMetadataBlockLevel254 {
            dm_mode: 3,
            dm_version_index: 7,
        }))
        .unwrap();
    let mut input = original((0, 0), 0);
    input.color.ancillary.insert(
        "DolbyVisionRPU".into(),
        MetadataValue::Data(rpu.write_rpu().unwrap()),
    );
    assert!(matches!(
        input.color.dolby_vision_rpu(),
        Inspection::Header { body: Ok(_), .. }
    ));
    let error = Arc::new(input).reconstruct().unwrap_err().to_string();
    assert!(error.contains("do not grant reconstruction clearance"));
    assert!(error.contains("CM40 L254"));
    assert!(error.contains("3/7"));
}
#[test]
fn mmr_uses_all_original_clamped_components_and_all_orders() {
    use super::super::mapping::Curve;
    let map = Mapping {
        id: 0,
        denominator: 4,
        canonical_mel: false,
        nlq: None,
        curves: [
            Curve {
                pivots: vec![128, 768],
                pieces: vec![Piece::Polynomial([0, 32, 0])],
            },
            Curve {
                pivots: vec![0, 1023],
                pieces: vec![Piece::Mmr {
                    constant: 0,
                    coefficients: vec![
                        [4, 0, 0, 8, 0, 0, 0],
                        [4, 0, 0, 0, 0, 0, 0],
                        [0, 0, 0, 0, 0, 0, 4],
                    ],
                }],
            },
            Curve {
                pivots: vec![0, 1023],
                pieces: vec![Piece::Polynomial([0, 16, 0])],
            },
        ],
    };
    let [x, y, z]: [f64; 3] = [0.125, 1023. / 1024., 0.5];
    let expected = 0.25 * x + 0.5 * x * y + 0.25 * x * x + 0.25 * (x * y * z).powi(3);
    let out = reshape(&map, [-1., 2., 0.5]);
    assert_eq!(out[0], 0.25);
    assert!((out[1] - expected).abs() < 1e-12);
}

#[test]
fn a_single_code_above_ten_bits_is_rejected_in_any_plane() {
    let build = |plane: usize, code: u16| {
        let source = original((1, 1), 0);
        let mut planes = source.planes.clone().map(Vec::from);
        *planes[plane].last_mut().unwrap() = code;
        OriginalCodes::new(4, 2, planes, source.source, source.color, 0, (3, 900))
    };
    for plane in 0..3 {
        assert!(build(plane, 1023).is_ok());
        for code in [1024, 1 << 15, u16::MAX] {
            let error = build(plane, code).unwrap_err().to_string();
            assert!(error.contains("non-10-bit"), "{error}");
        }
    }
}
