use super::*;
use crate::video::MetadataValue;
use dolby_vision::rpu::{dovi_rpu::DoviRpu, generate::GenerateConfig};
fn original(rpu: &DoviRpu, subsampling: (u8, u8), location: u8) -> OriginalCodes {
    let (width, height) = (67u32, 131u32);
    let cw = width.div_ceil(1 << subsampling.0);
    let ch = height.div_ceil(1 << subsampling.1);
    let mut color = ColorMetadata::default();
    color.ancillary.insert(
        "DolbyVisionRPU".into(),
        MetadataValue::Data(rpu.write_rpu().unwrap()),
    );
    OriginalCodes::new(
        width,
        height,
        [
            (0..width * height)
                .map(|i| (400 + i % 400) as u16)
                .collect(),
            (0..cw * ch).map(|i| (484 + i % 57) as u16).collect(),
            (0..cw * ch).map(|i| (540 - i % 57) as u16).collect(),
        ],
        crate::video::SourceFormat {
            family: crate::video::SourceFamily::Yuv,
            sample: crate::video::SampleKind::Integer,
            bits: 10,
            subsampling,
        },
        color,
        location,
        (3, 900),
    )
    .unwrap()
}
fn core(original: &OriginalCodes) -> (Mapping, Transform) {
    let Inspection::Header { body: Ok(body), .. } = original.color.dolby_vision_rpu() else {
        panic!("Fixture must be a complete supported RPU")
    };
    (
        body.mapping.unwrap(),
        Transform::new(body.dm.as_ref().unwrap()).unwrap(),
    )
}
fn bits(pixels: &[[f32; 3]]) -> Vec<[u32; 3]> {
    pixels.iter().map(|p| p.map(f32::to_bits)).collect()
}
#[test]
fn disjoint_rows_are_bit_exact_to_original_analytic_loop_for_profiles_siting_and_tails() {
    let config = GenerateConfig::default();
    for rpu in [
        DoviRpu::profile5_config(&config).unwrap(),
        DoviRpu::profile81_config(&config).unwrap(),
        DoviRpu::profile84_config(&config).unwrap(),
    ] {
        for subsampling in [(0, 0), (1, 0), (1, 1)] {
            for location in 0..=5 {
                let source = original(&rpu, subsampling, location);
                let retained = source.planes.clone();
                let metadata = source.color.clone();
                let (mapping, transform) = core(&source);
                let mut reference = Vec::new();
                for y in 0..source.height as usize {
                    for x in 0..source.width as usize {
                        reference.push(
                            transform
                                .pixel(reshape(&mapping, source.code(x, y).map(|v| v / 1024.)))
                                .map(|v| v as f32),
                        );
                    }
                }
                let reference = bits(&reference);
                assert_eq!(
                    bits(&render(&source, &mapping, &transform, reference.len()).unwrap()),
                    reference
                );
                for prepared in [false, true] {
                    let mut core = Core::analytic(&mapping, &transform);
                    if prepared {
                        core.reshaper = Some(Reshaper::new(&mapping));
                    }
                    for workers in [1, 4] {
                        let mut output = vec![[f32::NAN; 3]; reference.len()];
                        parallel(&source, &core, &mut output, workers, None).unwrap();
                        assert_eq!(
                            bits(&output),
                            reference,
                            "{subsampling:?} location {location}, workers {workers}, prepared {prepared}"
                        );
                    }
                }
                assert_eq!(source.planes, retained);
                assert_eq!(source.color, metadata);
            }
        }
    }
}
#[test]
fn composed_signal_sampling_matches_original_on_all_phases_and_singleton_edges() {
    for (width, height) in [(1u32, 1u32), (1, 5), (5, 1), (6, 4), (7, 5)] {
        for (sw, sh) in [(0, 0), (1, 0), (1, 1)] {
            let chroma_len = (width.div_ceil(1 << sw) * height.div_ceil(1 << sh)) as usize;
            for location in 0..=5 {
                let source = OriginalCodes::new(
                    width,
                    height,
                    [
                        vec![0; (width * height) as usize],
                        vec![0; chroma_len],
                        vec![0; chroma_len],
                    ],
                    SourceFormat {
                        family: SourceFamily::Yuv,
                        sample: SampleKind::Integer,
                        bits: 10,
                        subsampling: (sw, sh),
                    },
                    ColorMetadata::default(),
                    location,
                    (3, 900),
                )
                .unwrap();
                let planes = std::array::from_fn(|p| {
                    (0..source.planes[p].len())
                        .map(|i| ((i * 197 + p * 501 + 4012) % 4096) as u16)
                        .collect::<Box<[_]>>()
                });
                for y in 0..height as usize {
                    let row = source.signal_row(&planes, y);
                    for x in 0..width as usize {
                        assert_eq!(
                            row.sample(x).map(f64::to_bits),
                            source.sample_planes(&planes, x, y).map(f64::to_bits)
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn pq_cache_matches_analytic_bits_for_hits_collisions_and_special_values() {
    let mut cache = PqCache::new();
    let check = |cache: &mut PqCache, code: f64| {
        assert_eq!(
            cache.value(code).to_bits(),
            crate::video::display::pq_eotf(code).to_bits()
        );
    };
    for code in [
        0.,
        -0.,
        1.,
        -2.,
        2.,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NAN,
        f64::from_bits(u64::MAX),
    ] {
        check(&mut cache, code);
        check(&mut cache, code);
    }
    let entries = cache.exact.map(|(key, value)| (key, value.to_bits()));
    for n in 0..1024 {
        check(&mut cache, -f64::from(n));
        check(&mut cache, 1. + f64::from(n));
    }
    assert_eq!(
        cache.exact.map(|(key, value)| (key, value.to_bits())),
        entries
    );
    for i in 0..=4096 {
        // More distinct dyadic inputs than slots, with repeated lookups.
        for code in [
            i as f64 / 4096.,
            (4096 - i) as f64 / 4096.,
            i as f64 / 4096.,
        ] {
            check(&mut cache, code);
        }
    }
}

#[test]
fn worker_errors_join_cleanly_and_never_return_partial_frame() {
    let source = original(
        &DoviRpu::profile81_config(&GenerateConfig::default()).unwrap(),
        (1, 1),
        0,
    );
    let (mapping, mut transform) = core(&source);
    transform.linear[0][0] = f64::NAN;
    let mut output = vec![[0.; 3]; (source.width * source.height) as usize];
    assert!(
        parallel(
            &source,
            &Core::analytic(&mapping, &transform),
            &mut output,
            4,
            None
        )
        .unwrap_err()
        .to_string()
        .contains("Non-finite DV reconstruction")
    );
    assert!(render(&source, &mapping, &transform, output.len()).is_err());
}

#[test]
fn prepared_reshape_matches_direct_evaluation_bit_for_bit() {
    use crate::video::dolby_vision::fixtures::paired_mmr;
    let config = GenerateConfig::default();
    let mut mappings: Vec<_> = [
        DoviRpu::profile5_config(&config).unwrap(),
        DoviRpu::profile81_config(&config).unwrap(),
        DoviRpu::profile84_config(&config).unwrap(),
        paired_mmr(1),
        paired_mmr(2),
        paired_mmr(3),
    ]
    .iter()
    .map(|rpu| core(&original(rpu, (1, 1), 0)).0)
    .collect();
    // Signed, uneven coefficients expose any change in summation order, and a
    // curve mixing both piece kinds must select them exactly like `reshape`.
    let unit = 1_i64 << mappings[0].denominator;
    let uneven = |order: usize, seed: i64| Piece::Mmr {
        constant: unit / 7,
        coefficients: (0..order as i64)
            .map(|row| {
                std::array::from_fn(|i| {
                    let k = unit / (3 + (seed + row * 5 + i as i64 * 11) % 13);
                    if (i as i64 + row) % 2 == 0 { k } else { -k }
                })
            })
            .collect(),
    };
    let mut mixed = mappings[0].clone();
    mixed.curves[1].pivots = vec![64, 400, 700, 960];
    mixed.curves[1].pieces = vec![
        uneven(3, 1),
        Piece::Polynomial([unit / 9, unit / 3, -unit / 5]),
        uneven(1, 4),
    ];
    mixed.curves[2].pivots = vec![0, 1023];
    mixed.curves[2].pieces = vec![uneven(2, 7)];
    mappings.push(mixed);
    for (n, mapping) in mappings.iter().enumerate() {
        let reshaper = Reshaper::new(mapping);
        let top = 1023 * 16u32;
        for i in 0..=top {
            for (y, cb, cr) in [
                (i / 16, i, top - i),
                (1023 - i / 16, i, i * 7919 % (top + 1)),
                (i * 31 % 1024, i * 6007 % (top + 1), i),
            ] {
                let raw = [f64::from(y), f64::from(cb) / 16., f64::from(cr) / 16.];
                assert_eq!(
                    reshaper.value(raw).map(f64::to_bits),
                    reshape(mapping, raw.map(|v| v / 1024.)).map(f64::to_bits),
                    "mapping {n}, codes {raw:?}"
                );
            }
        }
    }
}
