//! Test-only synthetic RPU construction through the existing MIT dev oracle.
//! Not a production parser/renderer dependency or a real-media profile claim.
use dolby_vision::rpu::{
    ConversionMode,
    dovi_rpu::DoviRpu,
    generate::GenerateConfig,
    rpu_data_mapping::{DoviMMRCurve, DoviMappingMethod},
};

pub(crate) fn paired_fel() -> DoviRpu {
    let mut rpu = DoviRpu::profile81_config(&GenerateConfig::default()).unwrap();
    rpu.convert_with_mode(ConversionMode::ToMel).unwrap();
    let nlq = rpu.rpu_data_mapping.as_mut().unwrap().nlq.as_mut().unwrap();
    nlq.nlq_offset = [512; 3];
    nlq.vdr_in_max_int = [0; 3];
    nlq.vdr_in_max = [1 << 22; 3];
    nlq.linear_deadzone_slope[0] = 1 << 16;
    nlq.linear_deadzone_threshold[0] = 1 << 15;
    rpu
}

pub(crate) fn paired_mmr(order: u8) -> DoviRpu {
    assert!((1..=3).contains(&order));
    let mut rpu = paired_fel();
    let mapping = rpu.rpu_data_mapping.as_mut().unwrap();
    let unit = 1_u64 << 23;
    for component in [1, 2] {
        let curve = &mut mapping.curves[component];
        curve.mapping_idc = DoviMappingMethod::MMR;
        curve.polynomial = None;
        let mut mmr = DoviMMRCurve {
            mmr_order_minus1: vec![order - 1],
            mmr_constant_int: vec![0],
            mmr_constant: vec![0],
            ..Default::default()
        };
        mmr.mmr_coef_int
            .push((0..order).map(|_| [0; 7].into_iter().collect()).collect());
        let rows = [
            [unit / 4, unit / 2, unit / 4, 0, 0, 0, 0],
            [unit / 64, 0, 0, 0, 0, 0, 0],
            [0, 0, 0, 0, 0, 0, unit / 128],
        ];
        mmr.mmr_coef.push(
            rows.into_iter()
                .take(usize::from(order))
                .map(|r| r.into_iter().collect())
                .collect(),
        );
        curve.mmr = Some(mmr);
    }
    rpu
}
