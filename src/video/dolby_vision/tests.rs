use super::*;
#[test]
fn core_rejections_are_actionable_bounded_and_never_echo_payload_or_property_names() {
    for (error, reason) in [
        (Error::TooLarge, "bound"),
        (Error::Truncated, "ends before"),
        (Error::Framing, "framing"),
        (Error::Crc, "CRC-32/MPEG-2"),
        (Error::Unsupported, "Unsupported"),
        (
            Error::UnsupportedDepth {
                bl_bits: 11,
                el_code: 2,
            },
            "10-bit",
        ),
        (Error::NeedsSequence, "no cross-frame"),
        (Error::InvalidValue, "padding"),
        (Error::UnsupportedResidual, "residual"),
        (Error::UnsupportedInterpolation, "interpolation"),
    ] {
        let invalid = Inspection::Invalid(error);
        let rejection = invalid.core_rejection().unwrap();
        assert!(rejection.contains(reason));
        assert!(rejection.len() < 256);
        assert!(invalid.describe(false).contains(reason));
        let body = Inspection::Header {
            property: "DO_NOT_ECHO_EDITABLE_PROPERTY".repeat(2048),
            header: parse(&fixture(8, true, false)).unwrap(),
            body: Err(error),
        };
        let rejection = body.core_rejection().unwrap();
        assert!(rejection.contains(reason));
        assert!(rejection.contains("mapping/DM body rejected"));
        assert!(!rejection.contains("DO_NOT_ECHO"));
        assert!(rejection.len() < 256);
    }
    for inspection in [
        Inspection::NotObserved,
        Inspection::IndicatorOnly,
        Inspection::Unavailable,
        Inspection::Conflicting,
    ] {
        assert!(inspection.core_rejection().unwrap().len() < 256);
    }
    let rpu = dolby_vision::rpu::dovi_rpu::DoviRpu::profile81_config(
        &dolby_vision::rpu::generate::GenerateConfig::default(),
    )
    .unwrap()
    .write_rpu()
    .unwrap();
    let mut props = BTreeMap::new();
    props.insert("DolbyVisionRPU".into(), MetadataValue::Data(rpu));
    assert!(
        inspect(&props, false).core_rejection().is_none(),
        "Supported facts must still reach existing independent reconstruction gates"
    );
    props.insert(
        "DolbyVisionRPU".into(),
        MetadataValue::Data(b"SECRET_BINARY_PAYLOAD_MUST_NOT_APPEAR".to_vec()),
    );
    let rejection = inspect(&props, false).core_rejection().unwrap();
    assert!(!rejection.contains("SECRET_BINARY"));
}
// Re-encode only trusted fixture header depth/pivot widths. For these two
// alternate widths, total change is byte-aligned, preserving DM/tail padding.
// Never submit the resulting nonstandard fixture to the dev-only oracle.
pub(super) fn alternate_bl_depth(depth: u8) -> Vec<u8> {
    assert!(matches!(depth, 11 | 16));
    let raw = dolby_vision::rpu::dovi_rpu::DoviRpu::profile81_config(
        &dolby_vision::rpu::generate::GenerateConfig::default(),
    )
    .unwrap()
    .write_rpu()
    .unwrap();
    let end = raw.len() - 5;
    let payload = &raw[1..end];
    let h = header(payload, Framing::Unescaped).unwrap();
    let original = Body::parse(payload, &h).unwrap();
    let mut b = Bits {
        bytes: payload,
        position: 0,
        end: payload.len() * 8,
    };
    b.read(6 + 11 + 4 + 4).unwrap();
    assert!(b.flag().unwrap());
    b.flag().unwrap();
    assert_eq!(b.read(2).unwrap(), 0);
    b.ue(23).unwrap();
    b.read(2).unwrap();
    b.flag().unwrap();
    let start = b.position;
    assert_eq!(b.ue(8).unwrap(), 2);
    let mut encoded = Vec::new();
    ue(&mut encoded, u32::from(depth - 8));
    let header_growth = encoded.len() - (b.position - start);
    let mut edits = vec![(start, b.position, encoded)];
    b.position = h.body_offset;
    b.ue(15).unwrap();
    b.ue(0).unwrap();
    b.ue(0).unwrap();
    for _ in 0..3 {
        assert_eq!(b.ue(7).unwrap(), 0);
        for _ in 0..2 {
            let start = b.position;
            let pivot = b.read(10).unwrap();
            let mut encoded = Vec::new();
            bits(&mut encoded, pivot, usize::from(depth));
            edits.push((start, b.position, encoded));
        }
    }
    let source: Vec<_> = payload
        .iter()
        .flat_map(|v| (0..8).rev().map(move |i| v & (1 << i) != 0))
        .collect();
    let mut changed = Vec::new();
    let mut cursor = 0;
    for (start, end, replacement) in edits {
        changed.extend_from_slice(&source[cursor..start]);
        changed.extend(replacement);
        cursor = end;
    }
    changed.extend_from_slice(&source[cursor..]);
    assert!(changed.len().is_multiple_of(8));
    let mut output = vec![0x19];
    output.extend(
        changed
            .chunks(8)
            .map(|b| b.iter().fold(0, |v, b| (v << 1) | u8::from(*b))),
    );
    let checksum = crc(&output[1..]);
    output.extend(checksum.to_be_bytes());
    output.push(0x80);
    with_payload(&output, |payload, framing| {
        assert_eq!(
            header(payload, framing),
            Err(Error::UnsupportedDepth {
                bl_bits: depth,
                el_code: 2
            })
        );
        // Test-only bypass proves the body was coherently re-encoded, not
        // merely rejected because pivot widths/tail padding became corrupt.
        let mut declared = h;
        declared.bl_bits = depth;
        declared.body_offset += header_growth;
        assert_eq!(Body::parse(payload, &declared).unwrap(), original);
        Ok(())
    })
    .unwrap();
    output
}
#[test]
fn unsupported_el_depth_is_not_a_generic_header_failure() {
    let mut raw = dolby_vision::rpu::dovi_rpu::DoviRpu::profile81_config(
        &dolby_vision::rpu::generate::GenerateConfig::default(),
    )
    .unwrap()
    .write_rpu()
    .unwrap();
    let end = raw.len() - 5;
    let mut b = Bits {
        bytes: &raw[1..end],
        position: 0,
        end: (end - 1) * 8,
    };
    b.read(6 + 11 + 4 + 4).unwrap();
    assert!(b.flag().unwrap());
    b.flag().unwrap();
    assert_eq!(b.read(2).unwrap(), 0);
    b.ue(23).unwrap();
    b.read(2).unwrap();
    b.flag().unwrap();
    assert_eq!(b.ue(8).unwrap(), 2);
    assert_eq!(b.ue(65535).unwrap(), 2);
    let bit = b.position - 1;
    raw[1 + bit / 8] ^= 1 << (7 - bit % 8); // EL UE 2 (011) -> 1 (010).
    let checksum = crc(&raw[1..end]);
    raw[end..end + 4].copy_from_slice(&checksum.to_be_bytes());
    assert_eq!(
        parse(&raw),
        Err(Error::UnsupportedDepth {
            bl_bits: 10,
            el_code: 1
        })
    );
}
fn bits(out: &mut Vec<bool>, v: u32, n: usize) {
    for i in (0..n).rev() {
        out.push(v & (1 << i) != 0);
    }
}
fn ue(out: &mut Vec<bool>, v: u32) {
    let value = u64::from(v) + 1;
    let n = 64 - value.leading_zeros() as usize;
    out.extend(std::iter::repeat_n(false, n - 1));
    for i in (0..n).rev() {
        out.push(value & (1 << i) != 0);
    }
}
fn finish(mut bits: Vec<bool>) -> Vec<u8> {
    while !bits.len().is_multiple_of(8) {
        bits.push(false);
    }
    let mut data = vec![0x19];
    data.extend(
        bits.chunks(8)
            .map(|b| b.iter().fold(0, |v, b| (v << 1) | u8::from(*b))),
    );
    data.resize(40, 0);
    let checksum = crc(&data[1..]);
    data.extend(checksum.to_be_bytes());
    data.push(0x80);
    data
}
fn fixture(profile: u8, sequence: bool, previous: bool) -> Vec<u8> {
    // Construct only a synthetic header with opaque filler, NOT a valid mapping.
    let mut b = Vec::new();
    bits(&mut b, 2, 6);
    bits(&mut b, 18, 11);
    bits(&mut b, u32::from(profile != 5), 4);
    bits(&mut b, 0, 4);
    bits(&mut b, u32::from(sequence), 1);
    if sequence {
        bits(&mut b, 0, 1);
        bits(&mut b, 0, 2);
        ue(&mut b, 23);
        bits(&mut b, 1, 2);
        bits(&mut b, u32::from(profile == 5), 1);
        ue(&mut b, 2);
        ue(&mut b, 2);
        ue(&mut b, 4);
        bits(&mut b, 0, 1);
        bits(&mut b, 0, 3);
        bits(&mut b, u32::from(profile == 7), 1);
        bits(&mut b, u32::from(profile != 7), 1);
    }
    bits(&mut b, 1, 1);
    bits(&mut b, u32::from(previous), 1);
    if previous {
        ue(&mut b, 7);
    }
    finish(b)
}
fn escape(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut zeros = 0;
    for &b in data {
        if zeros >= 2 && b <= 3 {
            out.push(3);
            zeros = 0;
        }
        out.push(b);
        zeros = if b == 0 { zeros + 1 } else { 0 };
    }
    out
}
#[test]
fn bounded_header_hints_preserve_unapplied_and_unknown_container_provenance() {
    assert_eq!(crc(b"123456789"), 0x0376e6e7);
    for profile in [5, 7, 8] {
        let raw = fixture(profile, true, false);
        let copy = raw.clone();
        let h = parse(&raw).unwrap();
        assert_eq!(h.profile_hint, profile);
        assert_eq!(h.bl_bits, 10);
        assert_eq!(raw, copy);
        let escaped = escape(&raw);
        assert_eq!(parse(&escaped).unwrap().framing, Framing::Escaped);
        let mut nal = vec![0, 0, 0, 1, 0x7c, 1];
        nal.extend(&escaped);
        assert_eq!(parse(&nal).unwrap().profile_hint, profile);
        let mut props = BTreeMap::new();
        props.insert("DolbyVisionRPU".into(), MetadataValue::Data(raw));
        let text = inspect(&props, true).describe(false);
        assert!(text.contains("NOT validated/applied"));
        assert!(text.contains("CCID"));
        assert!(text.contains("script-editable"));
    }
}
#[test]
fn successful_core_inspection_never_authorizes_color_rendering() {
    use crate::video::{
        ColorMetadata, ColorTag, DisplayMode, DisplayTarget, SampleKind, SourceFamily,
        SourceFormat, VideoFrame, present,
    };
    let mut color = ColorMetadata {
        transfer: ColorTag::Value(16),
        primaries: ColorTag::Value(9),
        range: ColorTag::Value(1),
        ..Default::default()
    };
    color.ancillary.insert(
        "DolbyVisionRPU".into(),
        MetadataValue::Data(
            dolby_vision::rpu::dovi_rpu::DoviRpu::profile81_config(&Default::default())
                .unwrap()
                .write_rpu()
                .unwrap(),
        ),
    );
    assert!(matches!(
        color.dolby_vision_rpu(),
        Inspection::Header { body: Ok(_), .. }
    ));
    assert!(color.describe().contains("NOT validated/applied"));
    let frame = VideoFrame::new(
        1,
        1,
        vec![[0.75; 3]],
        SourceFormat {
            family: SourceFamily::Rgb,
            sample: SampleKind::Float,
            bits: 32,
            subsampling: (0, 0),
        },
        color,
    )
    .unwrap();
    let display = present(&frame, DisplayMode::Auto, DisplayTarget::platform()).unwrap();
    assert_eq!(display.presentation.badge(&frame.color), "DV · unapplied");
    assert_eq!(display.rgba, frame.diagnostic_rgba8().unwrap());
    assert!(present(&frame, DisplayMode::DoviCore, DisplayTarget::DisplayP3).is_err());
    #[cfg(target_os = "macos")]
    {
        assert!(crate::video::HdrTransform::new(&frame, 4.).is_err());
        assert!(crate::video::HdrTransform::for_mode(&frame, DisplayMode::DoviCore, 4.).is_err());
    }
}
#[test]
fn prior_sequence_and_mapping_are_not_silently_resolved() {
    assert_eq!(parse(&fixture(8, false, false)), Err(Error::NeedsSequence));
    let header = parse(&fixture(8, true, true)).unwrap();
    assert_eq!(header.previous_mapping_id, Some(7));
}
#[test]
fn reject_truncated_corrupt_oversized_and_conflicting_payloads() {
    assert_eq!(parse(&vec![0; MAX_RPU_BYTES + 1]), Err(Error::TooLarge));
    let data = fixture(5, true, false);
    for end in 0..data.len() {
        assert!(parse(&data[..end]).is_err());
    }
    let mut corrupt = data.clone();
    corrupt[20] ^= 1;
    assert_eq!(parse(&corrupt), Err(Error::Crc));
    let mut props = BTreeMap::new();
    props.insert("DolbyVisionRPU".into(), MetadataValue::Data(data));
    props.insert(
        "_DoviRPU".into(),
        MetadataValue::Data(fixture(8, true, false)),
    );
    assert_eq!(inspect(&props, true), Inspection::Conflicting);
    props.clear();
    props.insert("_DoviRPU".into(), MetadataValue::Unavailable);
    assert_eq!(inspect(&props, true), Inspection::Unavailable);
    props.clear();
    assert_eq!(inspect(&props, false), Inspection::NotObserved);
    assert_eq!(inspect(&props, true), Inspection::IndicatorOnly);
}
#[test]
fn malformed_inputs_have_bounded_work_and_do_not_panic() {
    let mut seed = 17u32;
    for n in 0..512 {
        let bytes: Vec<_> = (0..n)
            .map(|_| {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                (seed >> 24) as u8
            })
            .collect();
        let _ = parse(&bytes);
    }
    let mut b = Vec::new();
    bits(&mut b, 2, 6);
    bits(&mut b, 18, 11);
    bits(&mut b, 1, 4);
    bits(&mut b, 0, 4);
    bits(&mut b, 1, 1);
    bits(&mut b, 0, 1);
    bits(&mut b, 0, 2);
    b.extend(std::iter::repeat_n(false, 64));
    assert!(parse(&finish(b)).is_err());
}
