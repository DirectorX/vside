//! Proof that "complete" and "approximate" Dolby Vision are never confused.
//! The expected answer comes from the independent MIT parser and from pixels,
//! not from the production classification.
use super::*;
use crate::video::dolby_vision::fixtures::{paired_fel, paired_mmr};
use dolby_vision::rpu::{ConversionMode, rpu_data_nlq::DoviELType};

fn codes(rpu: &DoviRpu, luma: u16) -> OriginalCodes {
    let mut input = original((1, 1), 0);
    input.color.transfer = ColorTag::Value(16);
    input.color.ancillary.insert(
        "DolbyVisionRPU".into(),
        MetadataValue::Data(rpu.write_hevc_unspec62_nalu().unwrap()),
    );
    input.planes[0] = (0..8).map(|i| luma + i * 3).collect();
    input
}
fn enhancement(rpu: &DoviRpu, luma: u16) -> Arc<OriginalCodes> {
    let mut input = codes(rpu, 512);
    input.planes[0] = vec![luma; 8].into_boxed_slice();
    Arc::new(input)
}
fn single(rpu: &DoviRpu) -> VideoFrame {
    Arc::new(codes(rpu, 512)).reconstruct().unwrap()
}
fn paired(rpu: &DoviRpu, luma: u16) -> VideoFrame {
    Arc::new(
        codes(rpu, 512)
            .with_enhancement(enhancement(rpu, luma))
            .unwrap(),
    )
    .reconstruct()
    .unwrap()
}
fn mel(mut rpu: DoviRpu) -> DoviRpu {
    rpu.convert_with_mode(ConversionMode::ToMel).unwrap();
    rpu
}
fn bits(frame: &VideoFrame) -> Vec<[u32; 3]> {
    frame.rgb().iter().map(|p| p.map(f32::to_bits)).collect()
}

/// (name, metadata, whether enhancement planes are supplied)
fn cases() -> Vec<(String, DoviRpu, bool)> {
    let config = GenerateConfig::default();
    let p5 = DoviRpu::profile5_config(&config).unwrap();
    let p81 = DoviRpu::profile81_config(&config).unwrap();
    let p84 = DoviRpu::profile84_config(&config).unwrap();
    let mut cases = vec![
        ("P7 MEL from P8.1".into(), mel(p81.clone()), false),
        ("P7 MEL from P8.4".into(), mel(p84.clone()), false),
        ("P5".into(), p5, false),
        ("P8.1".into(), p81, false),
        ("P8.4".into(), p84, false),
    ];
    let fel = [("polynomial".to_owned(), paired_fel())]
        .into_iter()
        .chain((1..=3).map(|n| (format!("MMR {n}"), paired_mmr(n))));
    for (name, rpu) in fel {
        cases.push((format!("P7 FEL {name} + EL"), rpu.clone(), true));
        cases.push((format!("P7 FEL {name}, no EL"), rpu, false));
    }
    cases
}

fn png_note(path: &std::path::Path) -> String {
    let file = std::io::BufReader::new(std::fs::File::open(path).unwrap());
    let reader = png::Decoder::new(file).read_info().unwrap();
    let text = &reader.info().uncompressed_latin1_text;
    assert_eq!(text.len(), 1);
    assert_eq!(text[0].keyword, "Description");
    text[0].text.clone()
}

#[test]
fn every_profile_is_labeled_complete_or_approximate_in_every_output() {
    let directory = tempfile::tempdir().unwrap();
    let mut approximate_cases = 0;
    for (name, rpu, has_enhancement) in cases() {
        // Independent oracle: the MIT library decides whether this is FEL.
        let data = rpu.write_hevc_unspec62_nalu().unwrap();
        let oracle = DoviRpu::parse_unspec62_nalu(&data).unwrap();
        let approximate = oracle.el_type == Some(DoviELType::FEL) && !has_enhancement;
        approximate_cases += usize::from(approximate);

        let frame = if has_enhancement {
            paired(&rpu, 530)
        } else {
            single(&rpu)
        };
        let fidelity = frame.dovi_fidelity().unwrap();
        let shown = present(&frame, DisplayMode::Auto, DisplayTarget::platform()).unwrap();
        let raster = image::RgbaImage::from_raw(4, 2, shown.rgba).unwrap();
        let mut texts = vec![
            shown.presentation.badge(&frame.color).to_owned(),
            shown.presentation.describe(&frame.color),
            fidelity.badge(true).to_owned(),
            fidelity.summary().to_owned(),
            frame.describe(),
        ];
        for headroom in [None, Some(4.)] {
            let path = directory.path().join("shot.png");
            frame
                .save_preview_snapshot(&path, DisplayMode::Auto, headroom, &raster)
                .unwrap();
            texts.push(png_note(&path));
        }
        for text in &texts {
            assert_eq!(
                text.to_lowercase().contains("approximate"),
                approximate,
                "{name}: {text}"
            );
            assert!(!text.contains("not applied"), "{name}: {text}");
        }
        assert!(!frame.describe().contains("core decoded, UNAPPLIED"));
        assert_eq!(fidelity.warning().is_some(), approximate, "{name}");
        println!("{name:<28} {:<26} {}", texts[0], texts[2]);
    }
    assert_eq!(approximate_cases, 4);
}

#[test]
fn complete_fel_used_the_enhancement_and_approximate_is_exactly_the_mapped_base() {
    for rpu in [paired_fel(), paired_mmr(1), paired_mmr(2), paired_mmr(3)] {
        // Complete: changing only enhancement pixels changes the picture.
        let low = paired(&rpu, 490);
        let high = paired(&rpu, 530);
        assert_ne!(bits(&low), bits(&high));
        // Approximate: bit-identical to the same metadata with a zero residual.
        let approximate = single(&rpu);
        let zero = single(&mel(rpu.clone()));
        assert_eq!(bits(&approximate), bits(&zero));
        assert_ne!(bits(&approximate), bits(&high));
        assert_eq!(
            [&low, &high, &approximate, &zero].map(|f| f.dovi_fidelity().unwrap()),
            [
                DoviFidelity::Complete,
                DoviFidelity::Complete,
                DoviFidelity::MissingEnhancement,
                DoviFidelity::Complete,
            ]
        );
    }
}

#[test]
fn damaged_or_conflicting_fel_metadata_is_an_error_not_an_approximation() {
    let raw = paired_fel().write_rpu().unwrap();
    let mut damaged = raw.clone();
    let offset = damaged.len() - 2;
    damaged[offset] ^= 1;
    let with = |entries: &[(&str, MetadataValue)]| {
        let mut input = codes(&paired_fel(), 512);
        input.color.ancillary.clear();
        for (key, value) in entries {
            input.color.ancillary.insert((*key).into(), value.clone());
        }
        Arc::new(input).reconstruct()
    };
    let good = MetadataValue::Data(raw);
    assert!(with(&[("DolbyVisionRPU", good.clone())]).is_ok());
    for entries in [
        vec![],
        vec![("DolbyVisionRPU", MetadataValue::Data(damaged.clone()))],
        vec![("DolbyVisionRPU", MetadataValue::Integers(vec![1]))],
        vec![
            ("DolbyVisionRPU", good),
            ("_DoviRPU", MetadataValue::Data(damaged)),
        ],
    ] {
        assert!(with(&entries).is_err());
    }
}
