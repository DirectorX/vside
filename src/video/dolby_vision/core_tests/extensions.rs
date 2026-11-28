use super::super::body::ExtensionData as Data;
use dolby_vision::rpu::extension_metadata::blocks::ExtMetadataBlock as E;

#[test]
fn generated_known_extension_fields_match_pinned_oracle() {
    use dolby_vision::rpu::{
        dovi_rpu::DoviRpu, extension_metadata::blocks::*, generate::GenerateConfig,
    };
    let mut blocks = vec![
        E::Level1(ExtMetadataBlockLevel1 {
            min_pq: 1,
            max_pq: 4095,
            avg_pq: 2048,
        }),
        E::Level2(ExtMetadataBlockLevel2 {
            target_max_pq: 3000,
            trim_slope: 0,
            trim_offset: 4095,
            trim_power: 2048,
            trim_chroma_weight: 1,
            trim_saturation_gain: 4094,
            ms_weight: -1,
        }),
        E::Level3(ExtMetadataBlockLevel3 {
            min_pq_offset: 0,
            max_pq_offset: 4095,
            avg_pq_offset: 1234,
        }),
        E::Level4(ExtMetadataBlockLevel4 {
            anchor_pq: 4095,
            anchor_power: 0,
        }),
        E::Level5(ExtMetadataBlockLevel5::from_offsets(8191, 4096, 1234, 1)),
        E::Level6(ExtMetadataBlockLevel6 {
            max_display_mastering_luminance: 10000,
            min_display_mastering_luminance: 0,
            max_content_light_level: 9999,
            max_frame_average_light_level: 4000,
        }),
        E::Level9(ExtMetadataBlockLevel9::default_dci_p3()),
        E::Level9(ExtMetadataBlockLevel9 {
            length: 17,
            source_primary_index: 255,
            source_primary_red_x: 1,
            source_primary_red_y: 2,
            source_primary_green_x: 3,
            source_primary_green_y: 4,
            source_primary_blue_x: 5,
            source_primary_blue_y: 6,
            source_primary_white_x: 7,
            source_primary_white_y: 8,
        }),
        E::Level10(ExtMetadataBlockLevel10 {
            target_display_index: 200,
            target_max_pq: 4095,
            target_min_pq: 0,
            ..Default::default()
        }),
        E::Level10(ExtMetadataBlockLevel10 {
            length: 21,
            target_display_index: 200,
            target_max_pq: 3000,
            target_min_pq: 7,
            target_primary_index: 255,
            target_primary_red_x: 1,
            target_primary_red_y: 2,
            target_primary_green_x: 3,
            target_primary_green_y: 4,
            target_primary_blue_x: 5,
            target_primary_blue_y: 6,
            target_primary_white_x: 7,
            target_primary_white_y: 8,
        }),
        E::Level11(ExtMetadataBlockLevel11 {
            content_type: 4,
            whitepoint: 11,
            reference_mode_flag: true,
            reserved_byte2: 37,
            reserved_byte3: 0,
        }),
        E::Level254(ExtMetadataBlockLevel254 {
            dm_mode: 3,
            dm_version_index: 7,
        }),
        E::Level255(ExtMetadataBlockLevel255 {
            dm_run_mode: 1,
            dm_run_version: 2,
            dm_debug0: 3,
            dm_debug1: 4,
            dm_debug2: 5,
            dm_debug3: 255,
        }),
    ];
    for length in [10, 12, 13, 19, 25] {
        blocks.push(E::Level8(ExtMetadataBlockLevel8 {
            length,
            target_display_index: 1,
            trim_slope: 3,
            trim_offset: 4051,
            trim_power: 1234,
            trim_chroma_weight: 17,
            trim_saturation_gain: 4001,
            ms_weight: 4095,
            target_mid_contrast: 19,
            clip_trim: 73,
            saturation_vector_field0: 0,
            saturation_vector_field1: 255,
            saturation_vector_field2: 1,
            saturation_vector_field3: 2,
            saturation_vector_field4: 3,
            saturation_vector_field5: 4,
            hue_vector_field0: 5,
            hue_vector_field1: 6,
            hue_vector_field2: 7,
            hue_vector_field3: 8,
            hue_vector_field4: 9,
            hue_vector_field5: 10,
        }));
    }
    for block in blocks {
        let mut rpu = DoviRpu::profile81_config(&GenerateConfig::default()).unwrap();
        rpu.vdr_dm_data
            .as_mut()
            .unwrap()
            .replace_metadata_block(block)
            .unwrap();
        let raw = rpu.write_rpu().unwrap();
        let escaped = rpu.write_hevc_unspec62_nalu().unwrap();
        assert_eq!(super::core(&raw).unwrap(), super::core(&escaped).unwrap());
        super::assert_reference(&escaped);
    }
}
pub(super) fn assert_reference(actual: &Data, expected: &E, length: u16) {
    match (actual, expected) {
        (Data::L1(v), E::Level1(e)) => assert_eq!(*v, [e.min_pq, e.max_pq, e.avg_pq]),
        (
            Data::L2 {
                target_max_pq,
                trim,
                ms_weight,
            },
            E::Level2(e),
        ) => {
            assert_eq!(*target_max_pq, e.target_max_pq);
            assert_eq!(*ms_weight, e.ms_weight);
            assert_eq!(
                [
                    trim.slope,
                    trim.offset,
                    trim.power,
                    trim.chroma_weight,
                    trim.saturation_gain
                ],
                [
                    e.trim_slope,
                    e.trim_offset,
                    e.trim_power,
                    e.trim_chroma_weight,
                    e.trim_saturation_gain
                ]
            );
        }
        (Data::L3(v), E::Level3(e)) => {
            assert_eq!(*v, [e.min_pq_offset, e.max_pq_offset, e.avg_pq_offset])
        }
        (Data::L4(v), E::Level4(e)) => assert_eq!(*v, [e.anchor_pq, e.anchor_power]),
        (
            Data::L5 {
                left,
                right,
                top,
                bottom,
            },
            E::Level5(e),
        ) => assert_eq!(
            [*left, *right, *top, *bottom],
            [
                e.active_area_left_offset,
                e.active_area_right_offset,
                e.active_area_top_offset,
                e.active_area_bottom_offset
            ]
        ),
        (
            Data::L6 {
                max_luminance,
                min_luminance,
                max_cll,
                max_fall,
            },
            E::Level6(e),
        ) => assert_eq!(
            [*max_luminance, *min_luminance, *max_cll, *max_fall],
            [
                e.max_display_mastering_luminance,
                e.min_display_mastering_luminance,
                e.max_content_light_level,
                e.max_frame_average_light_level
            ]
        ),
        (Data::L8(t), E::Level8(e)) => {
            assert_eq!(t.target, e.target_display_index);
            assert_eq!(t.ms_weight, e.ms_weight);
            assert_eq!(
                [
                    t.trim.slope,
                    t.trim.offset,
                    t.trim.power,
                    t.trim.chroma_weight,
                    t.trim.saturation_gain
                ],
                [
                    e.trim_slope,
                    e.trim_offset,
                    e.trim_power,
                    e.trim_chroma_weight,
                    e.trim_saturation_gain
                ]
            );
            assert_eq!(
                t.mid_contrast,
                (length > 10).then_some(e.target_mid_contrast)
            );
            assert_eq!(t.clip, (length > 12).then_some(e.clip_trim));
            assert_eq!(
                t.saturation,
                (length > 13).then_some([
                    e.saturation_vector_field0,
                    e.saturation_vector_field1,
                    e.saturation_vector_field2,
                    e.saturation_vector_field3,
                    e.saturation_vector_field4,
                    e.saturation_vector_field5
                ])
            );
            assert_eq!(
                t.hue,
                (length > 19).then_some([
                    e.hue_vector_field0,
                    e.hue_vector_field1,
                    e.hue_vector_field2,
                    e.hue_vector_field3,
                    e.hue_vector_field4,
                    e.hue_vector_field5
                ])
            );
        }
        (
            Data::L9 {
                primary_index,
                xy_codes,
            },
            E::Level9(e),
        ) => {
            assert_eq!(*primary_index, e.source_primary_index);
            assert_eq!(
                *xy_codes,
                (length == 17).then_some([
                    e.source_primary_red_x,
                    e.source_primary_red_y,
                    e.source_primary_green_x,
                    e.source_primary_green_y,
                    e.source_primary_blue_x,
                    e.source_primary_blue_y,
                    e.source_primary_white_x,
                    e.source_primary_white_y
                ])
            );
        }
        (
            Data::L10 {
                target,
                max_pq,
                min_pq,
                primary_index,
                xy_codes,
            },
            E::Level10(e),
        ) => {
            assert_eq!(*target, e.target_display_index);
            assert_eq!(*max_pq, e.target_max_pq);
            assert_eq!(*min_pq, e.target_min_pq);
            assert_eq!(*primary_index, e.target_primary_index);
            assert_eq!(
                *xy_codes,
                (length == 21).then_some([
                    e.target_primary_red_x,
                    e.target_primary_red_y,
                    e.target_primary_green_x,
                    e.target_primary_green_y,
                    e.target_primary_blue_x,
                    e.target_primary_blue_y,
                    e.target_primary_white_x,
                    e.target_primary_white_y
                ])
            );
        }
        (
            Data::L11 {
                content_type,
                packed_flags,
                reserved,
            },
            E::Level11(e),
        ) => {
            assert_eq!(*content_type, e.content_type);
            assert_eq!(*reserved, [e.reserved_byte2, e.reserved_byte3]);
            // Compare this parser's decoded bits, not normative semantics. Raw
            // flag byte stays retained; orientation disagreement is unresolved.
            assert_eq!(
                *packed_flags & 0x1f,
                e.whitepoint | (u8::from(e.reference_mode_flag) << 4)
            );
        }
        (
            Data::L254 {
                mode,
                version_index,
            },
            E::Level254(e),
        ) => {
            assert_eq!(*mode, e.dm_mode);
            assert_eq!(*version_index, e.dm_version_index);
        }
        (
            Data::L255 {
                run_mode,
                run_version,
                debug,
            },
            E::Level255(e),
        ) => {
            assert_eq!(*run_mode, e.dm_run_mode);
            assert_eq!(*run_version, e.dm_run_version);
            assert_eq!(*debug, [e.dm_debug0, e.dm_debug1, e.dm_debug2, e.dm_debug3]);
        }
        _ => panic!("Unexpected extension variant: {actual:?}, {expected:?}"),
    }
}
