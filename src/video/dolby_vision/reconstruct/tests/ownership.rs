//! Ordinary immutable-frame/state regressions; no runtime, windows or timing.
use super::*;
fn input(rpu: &DoviRpu, output: i32, number: usize) -> Arc<OriginalCodes> {
    let mut source = original((0, 0), 0);
    source.output = output;
    source.number = number;
    source.color.ancillary.insert(
        "DolbyVisionRPU".into(),
        MetadataValue::Data(rpu.write_rpu().unwrap()),
    );
    Arc::new(source)
}
fn pixels(frame: &VideoFrame) -> Vec<[u32; 3]> {
    frame.rgb().iter().map(|v| v.map(f32::to_bits)).collect()
}
#[test]
fn seek_and_scene_order_use_only_owned_frame_metadata() {
    let config = GenerateConfig::default();
    let mut a = DoviRpu::profile81_config(&config).unwrap();
    a.vdr_dm_data.as_mut().unwrap().scene_refresh_flag = 0;
    let b = DoviRpu::profile84_config(&config).unwrap();
    let mut scene = a.clone();
    scene.vdr_dm_data.as_mut().unwrap().scene_refresh_flag = 1;
    let sources = [input(&a, 3, 0), input(&b, 3, 300), input(&scene, 7, 0)];
    let expected: Vec<_> = sources
        .iter()
        .map(|s| pixels(&s.clone().reconstruct().unwrap()))
        .collect();
    // Identical original planes with distinct mapping metadata must differ.
    assert_eq!(sources[0].planes, sources[1].planes);
    assert_ne!(expected[0], expected[1]);
    // Scene refresh is a fact, not an instruction to alter core pixel math.
    assert_eq!(expected[0], expected[2]);
    let colors: Vec<_> = sources.iter().map(|s| s.color.clone()).collect();
    for index in [0, 1, 2, 1, 0, 2, 0] {
        let source = &sources[index];
        let frame = source.clone().reconstruct().unwrap();
        assert_eq!(pixels(&frame), expected[index]);
        assert!(frame.describe().contains(&format!(
            "Output {}, frame {}",
            source.output, source.number
        )));
        assert_eq!(source.color, colors[index]);
    }
}
#[test]
fn successful_frames_never_supply_missing_mapping_dm_or_sequence() {
    let a = DoviRpu::profile81_config(&GenerateConfig::default()).unwrap();
    let source = input(&a, 3, 0);
    let held = source.clone().reconstruct().unwrap();
    let before = pixels(&held);
    let mut previous = a.clone();
    previous.header.use_prev_vdr_rpu_flag = true;
    // ID 0 was present on the successful frame: even a matching reference ID
    // must not opt into an unimplemented seek/state resolver.
    previous.header.prev_vdr_rpu_id = 0;
    previous.rpu_data_mapping = None;
    let mut no_dm = a.clone();
    no_dm.header.vdr_dm_metadata_present_flag = false;
    no_dm.vdr_dm_data = None;
    let mut no_sequence = a.clone();
    no_sequence.header.vdr_seq_info_present_flag = false;
    for (rpu, message) in [
        (previous, "no cross-frame reuse"),
        (no_dm, "no inherited matrix assumed"),
        (no_sequence, "complete supported RPU on this exact frame"),
    ] {
        let invalid = input(&rpu, 3, 1);
        assert!(
            invalid
                .clone()
                .reconstruct()
                .unwrap_err()
                .to_string()
                .contains(message)
        );
        assert!(
            invalid.reconstruct().is_err(),
            "Repeating failure must not resolve from a good frame"
        );
        assert_eq!(pixels(&held), before);
        assert_eq!(pixels(&source.clone().reconstruct().unwrap()), before);
    }
}
#[test]
fn opaque_extension_is_inspectable_but_cannot_seed_a_frame_after_success() {
    use dolby_vision::rpu::extension_metadata::blocks::{
        ExtMetadataBlock, ExtMetadataBlockLevel11,
    };
    let mut rpu = DoviRpu::profile81_config(&GenerateConfig::default()).unwrap();
    rpu.vdr_dm_data
        .as_mut()
        .unwrap()
        .replace_metadata_block(ExtMetadataBlock::Level11(ExtMetadataBlockLevel11 {
            content_type: 4,
            whitepoint: 11,
            reference_mode_flag: true,
            reserved_byte2: 37,
            reserved_byte3: 0,
        }))
        .unwrap();
    let good = input(&rpu, 3, 0).reconstruct().unwrap();
    let before = pixels(&good);
    let mut raw = rpu.write_rpu().unwrap();
    let end = raw.len() - 5;
    // Locate this unique encoded TLV, not a brittle byte offset. Preserve its
    // envelope/size/payload and change only known L11 into future level 201.
    let pattern: Vec<_> = [false, false, true, false, true]
        .into_iter()
        .chain(
            [11u8, 4, 27, 37, 0]
                .into_iter()
                .flat_map(|b| (0..8).rev().map(move |i| b & (1 << i) != 0)),
        )
        .collect();
    let bits: Vec<_> = raw[..end]
        .iter()
        .flat_map(|b| (0..8).rev().map(move |i| b & (1 << i) != 0))
        .collect();
    let matches: Vec<_> = bits
        .windows(pattern.len())
        .enumerate()
        .filter_map(|(i, b)| (b == pattern).then_some(i))
        .collect();
    assert_eq!(matches.len(), 1);
    for i in 0..8 {
        let position = matches[0] + 5 + i;
        let mask = 1 << (7 - position % 8);
        raw[position / 8] =
            (raw[position / 8] & !mask) | if 201 & (1 << (7 - i)) != 0 { mask } else { 0 };
    }
    let crc = super::super::super::crc(&raw[1..end]);
    raw[end..end + 4].copy_from_slice(&crc.to_be_bytes());
    let mut unknown = original((0, 0), 0);
    unknown
        .color
        .ancillary
        .insert("DolbyVisionRPU".into(), MetadataValue::Data(raw));
    let Inspection::Header { body: Ok(body), .. } = unknown.color.dolby_vision_rpu() else {
        panic!("Unknown envelope must remain inspectable")
    };
    assert!(body.describe(false).contains("201"));
    let error = Arc::new(unknown).reconstruct().unwrap_err().to_string();
    assert!(error.contains("CM40 L201"));
    assert_eq!(pixels(&good), before);
}
#[test]
fn alternate_bl_depths_reject_before_reconstruction_or_state_reuse() {
    let good = input(
        &DoviRpu::profile81_config(&GenerateConfig::default()).unwrap(),
        3,
        0,
    );
    let held = good.clone().reconstruct().unwrap();
    let before = pixels(&held);
    for depth in [11, 16] {
        let raw = super::super::super::tests::alternate_bl_depth(depth);
        let mut source = original((0, 0), 0);
        source
            .color
            .ancillary
            .insert("DolbyVisionRPU".into(), MetadataValue::Data(raw));
        assert!(matches!(
            source.color.dolby_vision_rpu(),
            Inspection::Invalid(_)
        ));
        let error = Arc::new(source).reconstruct().unwrap_err().to_string();
        assert!(error.contains("Only 10-bit BL/EL"));
        assert!(error.contains(&format!("bl_bits: {depth}")));
        assert_eq!(pixels(&held), before);
        assert_eq!(pixels(&good.clone().reconstruct().unwrap()), before);
    }
}
#[test]
fn reconstruction_rejections_keep_reason_and_do_not_echo_binary() {
    let rpu = DoviRpu::profile81_config(&GenerateConfig::default()).unwrap();
    let raw = rpu.write_rpu().unwrap();
    let good = input(&rpu, 3, 0);
    let held = good.clone().reconstruct().unwrap();
    let before = pixels(&held);
    for (case, reason) in [
        (0, "recognized RPU byte payload"),
        (1, "CRC-32/MPEG-2"),
        (2, "wrong-typed"),
        (3, "RPU properties disagree"),
        (4, "framing"),
    ] {
        let mut source = original((0, 0), 0);
        match case {
            0 => source.color.ancillary.clear(),
            1 => {
                let mut damaged = raw.clone();
                let offset = damaged.len() - 2;
                damaged[offset] ^= 1;
                source
                    .color
                    .ancillary
                    .insert("DolbyVisionRPU".into(), MetadataValue::Data(damaged));
            }
            2 => {
                source
                    .color
                    .ancillary
                    .insert("DolbyVisionRPU".into(), MetadataValue::Integers(vec![1]));
            }
            3 => {
                source.color.ancillary.insert(
                    "_DoviRPU".into(),
                    MetadataValue::Data(b"SECRET_BINARY_PAYLOAD_MUST_NOT_APPEAR".to_vec()),
                );
            }
            _ => {
                source.color.ancillary.insert(
                    "DolbyVisionRPU".into(),
                    MetadataValue::Data(b"SECRET_BINARY_PAYLOAD_MUST_NOT_APPEAR".to_vec()),
                );
            }
        }
        let error = Arc::new(source).reconstruct().unwrap_err().to_string();
        assert!(error.contains(reason), "{error}");
        assert!(!error.contains("SECRET_BINARY"));
        assert!(error.len() < 512);
        assert_eq!(pixels(&held), before);
        assert_eq!(pixels(&good.clone().reconstruct().unwrap()), before);
    }
}
#[test]
fn concurrent_sources_do_not_share_mapping_or_mutate_retained_frames() {
    let config = GenerateConfig::default();
    let sources = [
        input(&DoviRpu::profile5_config(&config).unwrap(), 3, 0),
        input(&DoviRpu::profile81_config(&config).unwrap(), 7, 0),
        input(&DoviRpu::profile84_config(&config).unwrap(), 7, 300),
    ];
    let expected: Vec<_> = sources
        .iter()
        .map(|s| pixels(&s.clone().reconstruct().unwrap()))
        .collect();
    std::thread::scope(|scope| {
        let handles: Vec<_> = [0, 1, 2, 2, 0, 1]
            .into_iter()
            .map(|i| {
                let source = sources[i].clone();
                scope.spawn(move || (i, source.reconstruct().unwrap()))
            })
            .collect();
        for handle in handles {
            let (i, frame) = handle.join().unwrap();
            assert_eq!(pixels(&frame), expected[i]);
            assert!(frame.describe().contains(&format!(
                "Output {}, frame {}",
                sources[i].output, sources[i].number
            )));
        }
    });
}
