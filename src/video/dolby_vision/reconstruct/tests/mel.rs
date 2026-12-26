use super::*;
use dolby_vision::rpu::ConversionMode;

#[test]
fn fel_after_mel_is_approximate_without_changing_retained_frame_or_reusing_its_rpu() {
    let mut rpu = DoviRpu::profile84_config(&GenerateConfig::default()).unwrap();
    rpu.convert_with_mode(ConversionMode::ToMel).unwrap();
    let mut input = original((1, 1), 0);
    input.color.ancillary.insert(
        "DolbyVisionRPU".into(),
        MetadataValue::Data(rpu.write_hevc_unspec62_nalu().unwrap()),
    );
    let input = Arc::new(input);
    let held = input.clone().reconstruct().unwrap();
    let bits: Vec<_> = held.rgb().iter().map(|rgb| rgb.map(f32::to_bits)).collect();
    rpu.rpu_data_mapping
        .as_mut()
        .unwrap()
        .nlq
        .as_mut()
        .unwrap()
        .linear_deadzone_threshold[2] = 1 << 15;
    let mut fel = original((1, 1), 0);
    fel.color.ancillary.insert(
        "DolbyVisionRPU".into(),
        MetadataValue::Data(rpu.write_hevc_unspec62_nalu().unwrap()),
    );
    assert_eq!(held.dovi_fidelity(), Some(DoviFidelity::Complete));
    let fel = Arc::new(fel).reconstruct().unwrap();
    assert_eq!(fel.dovi_fidelity(), Some(DoviFidelity::MissingEnhancement));
    assert_eq!(
        held.rgb()
            .iter()
            .map(|rgb| rgb.map(f32::to_bits))
            .collect::<Vec<_>>(),
        bits
    );
    assert_eq!(input.reconstruct().unwrap().rgb(), held.rgb());
}

#[test]
fn mel_camera_matches_same_core_render_and_keeps_original_source_export_guard() {
    let mut rpu = DoviRpu::profile84_config(&GenerateConfig::default()).unwrap();
    let input = |data| {
        let mut input = original((0, 0), 0);
        input
            .color
            .ancillary
            .insert("DolbyVisionRPU".into(), MetadataValue::Data(data));
        Arc::new(input).reconstruct().unwrap()
    };
    let baseline = input(rpu.write_hevc_unspec62_nalu().unwrap());
    rpu.convert_with_mode(ConversionMode::ToMel).unwrap();
    let mel = input(rpu.write_hevc_unspec62_nalu().unwrap());
    let directory = tempfile::tempdir().unwrap();
    for extension in ["png", "tiff"] {
        assert!(
            mel.save_snapshot(&directory.path().join(format!("source.{extension}")), None)
                .is_err()
        );
    }
    assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 0);
    for (i, headroom) in [None, Some(4.)].into_iter().enumerate() {
        let paths = [
            directory.path().join(format!("baseline-{i}.png")),
            directory.path().join(format!("mel-{i}.png")),
        ];
        for (frame, path) in [&baseline, &mel].into_iter().zip(&paths) {
            let shown = present(frame, DisplayMode::Auto, DisplayTarget::DisplayP3).unwrap();
            let raster = image::RgbaImage::from_raw(4, 2, shown.rgba).unwrap();
            frame
                .save_preview_snapshot(path, DisplayMode::Auto, headroom, &raster)
                .unwrap();
        }
        assert_eq!(
            std::fs::read(&paths[0]).unwrap(),
            std::fs::read(&paths[1]).unwrap()
        );
    }
}

#[test]
fn canonical_mel_preserves_core_pixels_originals_and_frame_ownership() {
    for mut rpu in [
        DoviRpu::profile81_config(&GenerateConfig::default()).unwrap(),
        DoviRpu::profile84_config(&GenerateConfig::default()).unwrap(),
    ] {
        let single = rpu.write_hevc_unspec62_nalu().unwrap();
        rpu.convert_with_mode(ConversionMode::ToMel).unwrap();
        let mel = rpu.write_hevc_unspec62_nalu().unwrap();
        for subsampling in [(0, 0), (1, 0), (1, 1)] {
            for location in 0..6 {
                let input = |data: Vec<u8>| {
                    let mut input = original(subsampling, location);
                    input.planes[0] =
                        vec![128, 256, 512, 768, 320, 480, 640, 900].into_boxed_slice();
                    for (p, plane) in input.planes.iter_mut().enumerate().skip(1) {
                        for (i, value) in plane.iter_mut().enumerate() {
                            *value = 480 + ((i + p) % 4) as u16 * 16;
                        }
                    }
                    input
                        .color
                        .ancillary
                        .insert("DolbyVisionRPU".into(), MetadataValue::Data(data));
                    Arc::new(input)
                };
                let baseline = input(single.clone()).reconstruct().unwrap();
                let input = input(mel.clone());
                let planes = input.planes.clone();
                let color = input.color.clone();
                let frame = input.clone().reconstruct().unwrap();
                assert_eq!(input.planes, planes);
                assert_eq!(input.color, color);
                assert_eq!(input.output, 3);
                assert_eq!(input.number, 900);
                assert!(frame.dovi_reconstructed());
                assert_eq!(frame.rgb(), baseline.rgb());
                let auto = present(&frame, DisplayMode::Auto, DisplayTarget::DisplayP3).unwrap();
                let expected =
                    present(&baseline, DisplayMode::Auto, DisplayTarget::DisplayP3).unwrap();
                assert_eq!(auto.rgba, expected.rgba);
                assert!(frame.diagnostic_rgba8().is_err());
            }
        }
    }
}
