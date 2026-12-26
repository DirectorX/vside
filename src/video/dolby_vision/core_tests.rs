use super::*;
mod extensions;
mod mel;
use dolby_vision::rpu::{
    dovi_rpu::DoviRpu, generate::GenerateConfig, rpu_data_mapping::DoviMappingMethod,
};
use extensions::assert_reference as assert_extension_reference;
fn core(data: &[u8]) -> Result<Body, Error> {
    with_payload(data, |bytes, f| Body::parse(bytes, &header(bytes, f)?))
}
pub(super) fn assert_reference(data: &[u8]) {
    // Decode with OUR bounded reader first. Upstream is a dev-only syntax oracle
    // for trusted generated/downloaded fixtures, never an untrusted-input path.
    let ours = core(data).unwrap();
    let reference = DoviRpu::parse_unspec62_nalu(data).unwrap();
    let expected = reference.rpu_data_mapping.as_ref().unwrap();
    let mapping = ours.mapping.as_ref().unwrap();
    assert_eq!(
        mapping.canonical_mel,
        expected.nlq.as_ref().is_some_and(|nlq| nlq.is_mel())
    );
    if let Some(expected) = expected.nlq.as_ref() {
        let ours = mapping.nlq.unwrap();
        for (c, nlq) in ours.into_iter().enumerate() {
            let (offset, denominator, values) = nlq.encoding();
            assert_eq!(offset, expected.nlq_offset[c]);
            assert_eq!(denominator, mapping.denominator);
            let pairs = [
                (expected.vdr_in_max_int[c], expected.vdr_in_max[c]),
                (
                    expected.linear_deadzone_slope_int[c],
                    expected.linear_deadzone_slope[c],
                ),
                (
                    expected.linear_deadzone_threshold_int[c],
                    expected.linear_deadzone_threshold[c],
                ),
            ];
            for (actual, (integer, fraction)) in values.into_iter().zip(pairs) {
                assert_eq!(u64::from(actual), (integer << denominator) + fraction);
            }
        }
    } else {
        assert!(mapping.nlq.is_none());
    }
    assert_eq!(u64::from(mapping.id), expected.vdr_rpu_id);
    assert_eq!(
        u64::from(mapping.denominator),
        reference.header.coefficient_log2_denom
    );
    let combine = |i: i64, f: u64| i * (1_i64 << mapping.denominator) + f as i64;
    for (c, e) in mapping.curves.iter().zip(&expected.curves) {
        let mut sum = 0;
        let pivots: Vec<u16> = e
            .pivots
            .iter()
            .map(|delta| {
                sum += delta;
                sum
            })
            .collect();
        assert_eq!(c.pivots, pivots);
        assert_eq!(c.pieces.len(), e.num_pivots_minus2 as usize + 1);
        for (i, piece) in c.pieces.iter().enumerate() {
            match piece {
                mapping::Piece::Polynomial(coefficients) => {
                    assert_eq!(e.mapping_idc, DoviMappingMethod::Polynomial);
                    let poly = e.polynomial.as_ref().unwrap();
                    let mut expected = [0; 3];
                    for (j, value) in expected
                        .iter_mut()
                        .enumerate()
                        .take(poly.poly_order_minus1[i] as usize + 2)
                    {
                        *value = combine(poly.poly_coef_int[i][j], poly.poly_coef[i][j]);
                    }
                    assert_eq!(*coefficients, expected);
                }
                mapping::Piece::Mmr {
                    constant,
                    coefficients,
                } => {
                    assert_eq!(e.mapping_idc, DoviMappingMethod::MMR);
                    let mmr = e.mmr.as_ref().unwrap();
                    assert_eq!(
                        *constant,
                        combine(mmr.mmr_constant_int[i], mmr.mmr_constant[i])
                    );
                    assert_eq!(coefficients.len(), usize::from(mmr.mmr_order_minus1[i]) + 1);
                    for (j, row) in coefficients.iter().enumerate() {
                        for (k, value) in row.iter().enumerate() {
                            assert_eq!(
                                *value,
                                combine(mmr.mmr_coef_int[i][j][k], mmr.mmr_coef[i][j][k])
                            );
                        }
                    }
                }
            }
        }
    }
    let dm = ours.dm.as_ref().unwrap();
    let e = reference.vdr_dm_data.as_ref().unwrap();
    assert_eq!(
        dm.ids.map(u64::from),
        [e.affected_dm_metadata_id, e.current_dm_metadata_id]
    );
    assert_eq!(u64::from(dm.scene_refresh), e.scene_refresh_flag);
    assert_eq!(
        dm.ycc_to_rgb,
        [
            e.ycc_to_rgb_coef0,
            e.ycc_to_rgb_coef1,
            e.ycc_to_rgb_coef2,
            e.ycc_to_rgb_coef3,
            e.ycc_to_rgb_coef4,
            e.ycc_to_rgb_coef5,
            e.ycc_to_rgb_coef6,
            e.ycc_to_rgb_coef7,
            e.ycc_to_rgb_coef8
        ]
    );
    assert_eq!(
        dm.rgb_to_lms,
        [
            e.rgb_to_lms_coef0,
            e.rgb_to_lms_coef1,
            e.rgb_to_lms_coef2,
            e.rgb_to_lms_coef3,
            e.rgb_to_lms_coef4,
            e.rgb_to_lms_coef5,
            e.rgb_to_lms_coef6,
            e.rgb_to_lms_coef7,
            e.rgb_to_lms_coef8
        ]
    );
    assert_eq!(
        dm.offsets,
        [
            e.ycc_to_rgb_offset0,
            e.ycc_to_rgb_offset1,
            e.ycc_to_rgb_offset2
        ]
    );
    assert_eq!(dm.eotf, e.signal_eotf);
    assert_eq!(
        dm.eotf_parameters,
        [
            u32::from(e.signal_eotf_param0),
            u32::from(e.signal_eotf_param1),
            e.signal_eotf_param2
        ]
    );
    assert_eq!(
        [dm.signal_bits, dm.color_space, dm.chroma, dm.full_range],
        [
            e.signal_bit_depth,
            e.signal_color_space,
            e.signal_chroma_format,
            e.signal_full_range_flag
        ]
    );
    assert_eq!(dm.source_pq, [e.source_min_pq, e.source_max_pq]);
    assert_eq!(dm.diagonal, e.source_diagonal);
    use dolby_vision::rpu::extension_metadata::{DmData, WithExtMetadataBlocks};
    let mut envelopes = Vec::new();
    let mut expected_blocks = Vec::new();
    for (version, data) in [(29, &e.cmv29_metadata), (40, &e.cmv40_metadata)] {
        if let Some(data) = data {
            let blocks = match data {
                DmData::V29(m) => m.blocks_ref(),
                DmData::V40(m) => m.blocks_ref(),
            };
            for b in blocks {
                envelopes.push((version, b.level(), b.length_bytes() as u16));
                expected_blocks.push(b);
            }
        }
    }
    assert_eq!(
        dm.extensions
            .iter()
            .map(|b| (b.version, b.level, b.bytes))
            .collect::<Vec<_>>(),
        envelopes
    );
    for (block, reference) in dm.extensions.iter().zip(expected_blocks) {
        assert_extension_reference(&block.data, reference, block.bytes);
    }
}
#[test]
fn generated_single_layer_cores_match_pinned_syntax_oracle() {
    let config = GenerateConfig::default();
    for rpu in [
        DoviRpu::profile5_config(&config).unwrap(),
        DoviRpu::profile81_config(&config).unwrap(),
        DoviRpu::profile84_config(&config).unwrap(),
    ] {
        let data = rpu.write_hevc_unspec62_nalu().unwrap();
        assert_reference(&data);
        let mut props = BTreeMap::new();
        props.insert("DolbyVisionRPU".into(), MetadataValue::Data(data));
        let inspection = inspect(&props, true);
        assert!(matches!(
            &inspection,
            Inspection::Header { body: Ok(_), .. }
        ));
        assert!(inspection.describe(false).contains("UNAPPLIED"));
        assert!(inspection.describe(false).contains("NOT validated/applied"));
    }
}
#[test]
fn integrity_valid_body_mutations_remain_bounded_and_never_panic() {
    let raw = DoviRpu::profile84_config(&GenerateConfig::default())
        .unwrap()
        .write_rpu()
        .unwrap();
    let end = raw.len() - 5;
    for index in 1..end {
        for bit in 0..8 {
            let mut changed = raw.clone();
            changed[index] ^= 1 << bit;
            let checksum = crc(&changed[1..end]);
            changed[end..end + 4].copy_from_slice(&checksum.to_be_bytes());
            let _ = core(&changed);
        }
    }
}
#[test]
fn interpolation_and_reference_dependencies_are_explicit_not_panics_or_reuse() {
    let mut rpu = DoviRpu::profile81_config(&GenerateConfig::default()).unwrap();
    // Writer intentionally cannot encode interpolation either: construct just
    // the bounded mapping prefix directly to exercise this unsupported branch.
    let mut bits = vec![true, true, true]; // mapping ID, color and chroma UEs = 0
    fn write(out: &mut Vec<bool>, v: u16, n: usize) {
        for i in (0..n).rev() {
            out.push(v & (1 << i) != 0);
        }
    }
    for _ in 0..3 {
        bits.push(true);
        write(&mut bits, 0, 10);
        write(&mut bits, 1023, 10);
    }
    bits.extend([true, true, true, true, true]); // tile counts 0, method 0, order 1, interpolation true
    while !bits.len().is_multiple_of(8) {
        bits.push(false);
    }
    let bytes: Vec<_> = bits
        .chunks(8)
        .map(|b| b.iter().fold(0, |v, b| (v << 1) | u8::from(*b)))
        .collect();
    let h = parse(&rpu.write_rpu().unwrap()).unwrap();
    let mut b = Bits {
        bytes: &bytes,
        position: 0,
        end: bytes.len() * 8,
    };
    assert_eq!(
        mapping::Mapping::parse(&mut b, &h),
        Err(Error::UnsupportedInterpolation)
    );
    rpu.header.use_prev_vdr_rpu_flag = true;
    rpu.header.prev_vdr_rpu_id = 7;
    rpu.rpu_data_mapping = None;
    let body = core(&rpu.write_rpu().unwrap()).unwrap();
    assert!(body.mapping.is_none());
    assert!(body.describe(false).contains("unresolved"));
}
