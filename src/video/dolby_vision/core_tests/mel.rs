use super::*;
use dolby_vision::rpu::ConversionMode;

fn mel() -> DoviRpu {
    let mut rpu = DoviRpu::profile84_config(&GenerateConfig::default()).unwrap();
    rpu.convert_with_mode(ConversionMode::ToMel).unwrap();
    rpu
}

#[test]
fn canonical_mel_matches_mit_syntax_oracle_without_dropping_nlq() {
    let rpu = mel();
    let data = rpu.write_hevc_unspec62_nalu().unwrap();
    assert_reference(&data);
    let header = parse(&data).unwrap();
    assert_eq!(header.profile_hint, 7);
    assert!(header.residual_enabled);
    let decoded = core(&data).unwrap();
    assert!(decoded.mapping.as_ref().unwrap().canonical_mel);
    assert_eq!(core(&rpu.write_rpu().unwrap()).unwrap(), decoded);
}

#[test]
fn only_nlq_components_that_change_pixels_count_as_a_missing_residual() {
    for component in 0..3 {
        for field in 0..8 {
            let mut rpu = mel();
            let nlq = rpu.rpu_data_mapping.as_mut().unwrap().nlq.as_mut().unwrap();
            match field {
                0 => nlq.nlq_offset[component] = 1,
                1 => nlq.vdr_in_max_int[component] = 0,
                2 => nlq.vdr_in_max_int[component] = 2,
                3 => nlq.vdr_in_max[component] = 1,
                4 => nlq.linear_deadzone_slope_int[component] = 1,
                5 => nlq.linear_deadzone_slope[component] = 1,
                6 => nlq.linear_deadzone_threshold_int[component] = 1,
                _ => nlq.linear_deadzone_threshold[component] = 1,
            }
            assert!(!nlq.is_mel());
            // Known generated fields only; do not pass mutated packets to the oracle.
            let data = rpu.write_hevc_unspec62_nalu().unwrap();
            if let Ok(body) = core(&data) {
                let mapping = body.mapping.unwrap();
                assert!(!mapping.canonical_mel);
                let mut properties = BTreeMap::new();
                properties.insert("DolbyVisionRPU".into(), MetadataValue::Data(data));
                assert!(inspect(&properties, true).core_rejection().is_none());
                // Offset or maximum alone still yield zero for every code, and
                // so does the smallest threshold: it rounds below one step.
                let nlq = mapping.nlq.unwrap();
                for (c, n) in nlq.into_iter().enumerate() {
                    let changes = (0..1024).any(|code| n.residual(code) != Ok(0));
                    assert_eq!(n.contributes(), changes);
                    assert_eq!(
                        changes,
                        c == component && matches!(field, 4..=6),
                        "{component}/{field}"
                    );
                }
            }
        }
    }
    for pivots in [[1, 1022], [2, 1021]] {
        let mut rpu = mel();
        rpu.rpu_data_mapping.as_mut().unwrap().nlq_pred_pivot_value = Some(pivots);
        assert!(core(&rpu.write_hevc_unspec62_nalu().unwrap()).is_err());
    }
}

#[test]
fn integrity_valid_mel_mutations_remain_bounded_and_never_panic() {
    let raw = mel().write_rpu().unwrap();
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
