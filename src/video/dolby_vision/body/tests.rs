use super::*;
#[derive(Default)]
struct Writer(Vec<bool>);
impl Writer {
    fn bits(&mut self, value: u32, count: usize) {
        for i in (0..count).rev() {
            self.0.push(value & (1 << i) != 0);
        }
    }
    fn ue(&mut self, value: u32) {
        let n = value + 1;
        let count = (32 - n.leading_zeros()) as usize;
        self.0.extend(std::iter::repeat_n(false, count - 1));
        self.bits(n, count);
    }
    fn align(&mut self) {
        while !self.0.len().is_multiple_of(8) {
            self.0.push(false);
        }
    }
    fn bytes(mut self) -> Vec<u8> {
        self.align();
        self.0
            .chunks(8)
            .map(|b| b.iter().fold(0, |v, b| (v << 1) | u8::from(*b)))
            .collect()
    }
}
fn decode(version: u8, level: u8, length: u16, data: &[u8]) -> Result<ExtensionData, Error> {
    let mut b = Bits {
        bytes: data,
        position: 0,
        end: data.len() * 8,
    };
    super::extension::decode(version, level, length, &mut b)
}
fn parse_group(version: u8, blocks: &[(u8, Vec<u8>)]) -> Result<Vec<Extension>, Error> {
    let mut w = Writer::default();
    w.ue(blocks.len() as u32);
    w.align();
    for (level, data) in blocks {
        w.ue(data.len() as u32);
        w.bits(u32::from(*level), 8);
        for byte in data {
            w.bits(u32::from(*byte), 8);
        }
    }
    let bytes = w.bytes();
    let mut b = Bits {
        bytes: &bytes,
        position: 0,
        end: bytes.len() * 8,
    };
    let mut out = Vec::new();
    Dm::extensions(&mut b, version, &mut out)?;
    Ok(out)
}
fn l2(target: u32, weight: u32) -> Vec<u8> {
    let mut w = Writer::default();
    w.bits(target, 12);
    for _ in 0..5 {
        w.bits(2048, 12);
    }
    w.bits(weight, 13);
    w.bytes()
}
#[test]
fn known_lengths_padding_and_signed_trim_weight_are_checked() {
    for (encoded, expected) in [(0, 0), (4095, 4095), (8191, -1)] {
        let ExtensionData::L2 { ms_weight, .. } = decode(29, 2, 11, &l2(3000, encoded)).unwrap()
        else {
            panic!("Expected L2")
        };
        assert_eq!(ms_weight, expected);
    }
    for encoded in [4096, 8190] {
        assert_eq!(
            decode(29, 2, 11, &l2(3000, encoded)),
            Err(Error::InvalidValue)
        );
    }
    let mut padded = l2(3000, 0);
    *padded.last_mut().unwrap() |= 1;
    assert_eq!(decode(29, 2, 11, &padded), Err(Error::InvalidValue));
    assert!(decode(29, 2, 11, &[0; 10]).is_err());
    assert_eq!(decode(29, 2, 12, &[0; 12]), Err(Error::InvalidValue));
    for length in 0..=30 {
        let data = vec![0; length];
        assert_eq!(
            decode(40, 8, length as u16, &data).is_ok(),
            [10, 12, 13, 19, 25].contains(&length)
        );
    }
    assert_eq!(decode(40, 1, 5, &[0; 5]), Err(Error::InvalidValue));
    assert_eq!(decode(29, 8, 10, &[0; 10]), Err(Error::InvalidValue));
}
#[test]
fn known_groups_reject_ambiguous_targets_and_excess_counts() {
    assert!(parse_group(29, &[(1, vec![0; 5]), (1, vec![0; 5])]).is_err());
    assert!(parse_group(29, &[(2, l2(3000, 0)), (2, l2(3000, 0))]).is_err());
    let mut blocks: Vec<_> = (0..8).map(|i| (2, l2(i, 0))).collect();
    assert_eq!(parse_group(29, &blocks).unwrap().len(), 8);
    blocks.push((2, l2(8, 0)));
    assert!(parse_group(29, &blocks).is_err());
    let mut blocks: Vec<_> = (0..5)
        .map(|i| {
            let mut b = vec![0; 10];
            b[0] = i;
            (8, b)
        })
        .collect();
    assert!(
        parse_group(40, &blocks).is_err(),
        "CM4 group requires version block"
    );
    blocks.push((254, vec![0, 2]));
    assert_eq!(parse_group(40, &blocks).unwrap().len(), 6);
    blocks.push((8, vec![7, 0, 0, 0, 0, 0, 0, 0, 0, 0]));
    assert!(parse_group(40, &blocks).is_err());
    assert!(parse_group(40, &[(254, vec![0, 2]), (254, vec![0, 2])]).is_err());
    let mut out = vec![
        Extension {
            version: 29,
            level: 200,
            bytes: 0,
            data: ExtensionData::Opaque
        };
        MAX_BLOCKS + 1
    ];
    assert_eq!(group(&encoded(&[0]), &mut out), Err(Error::TooLarge));
}
#[test]
fn custom_primary_codes_keep_sign_bit_without_claiming_signal_gamut() {
    let codes = [1u16, 32767, 32768, 65535, 16384, 25000, 100, 40000];
    let mut source = vec![255];
    for value in codes {
        source.extend(value.to_be_bytes());
    }
    let fact = decode(40, 9, 17, &source).unwrap();
    assert_eq!(
        fact,
        ExtensionData::L9 {
            primary_index: 255,
            xy_codes: Some(codes)
        }
    );
    assert!(fact.describe().contains("mastering-display"));
    assert!(fact.describe().contains("not encoded signal primaries"));
    let mut target = Writer::default();
    target.bits(200, 8);
    target.bits(3000, 12);
    target.bits(7, 12);
    target.bits(255, 8);
    for value in codes {
        target.bits(u32::from(value), 16);
    }
    let fact = decode(40, 10, 21, &target.bytes()).unwrap();
    assert_eq!(
        fact,
        ExtensionData::L10 {
            target: 200,
            max_pq: 3000,
            min_pq: 7,
            primary_index: 255,
            xy_codes: Some(codes)
        }
    );
    assert!(fact.describe().contains("not measured panel capabilities"));
}
#[test]
fn unknown_bodies_and_packed_flag_semantics_are_not_invented() {
    assert_eq!(
        decode(29, 200, 3, &[255; 3]).unwrap(),
        ExtensionData::Opaque
    );
    let fields = decode(40, 11, 4, &[4, 0xe7, 37, 0]).unwrap();
    assert_eq!(
        fields,
        ExtensionData::L11 {
            content_type: 4,
            packed_flags: 0xe7,
            reserved: [37, 0]
        }
    );
    assert!(fields.describe().contains("uninterpreted"));
    assert!(!ExtensionData::Opaque.core_compatible());
    assert!(
        !ExtensionData::L254 {
            mode: 3,
            version_index: 7
        }
        .core_compatible()
    );
    assert!(
        ExtensionData::L254 {
            mode: 0,
            version_index: 2
        }
        .core_compatible()
    );
    let ExtensionData::L8(trim) = decode(40, 8, 10, &[0; 10]).unwrap() else {
        panic!("Expected L8")
    };
    assert_eq!(
        (trim.mid_contrast, trim.clip, trim.saturation, trim.hue),
        (None, None, None, None)
    );
    assert!(decode(40, 9, 1, &[255]).is_err());
    assert!(decode(40, 9, 17, &[0; 17]).is_err());
    assert!(decode(40, 11, 4, &[4, 0, 0, 1]).is_err());
    assert!(decode(29, 6, 8, &[255; 8]).is_err());
    let area = decode(29, 5, 7, &[0; 7]).unwrap();
    assert!(area.describe().contains("no automatic crop"));
}
fn encoded(values: &[u32]) -> Vec<u8> {
    let mut bits = Vec::new();
    for &v in values {
        let n = u64::from(v) + 1;
        let count = 64 - n.leading_zeros() as usize;
        bits.extend(std::iter::repeat_n(false, count - 1));
        for i in (0..count).rev() {
            bits.push(n & (1 << i) != 0);
        }
    }
    while !bits.len().is_multiple_of(8) {
        bits.push(false);
    }
    bits.chunks(8)
        .map(|b| b.iter().fold(0, |v, b| (v << 1) | u8::from(*b)))
        .collect()
}
fn group(bytes: &[u8], out: &mut Vec<Extension>) -> Result<(), Error> {
    let mut bits = Bits {
        bytes,
        position: 0,
        end: bytes.len() * 8,
    };
    Dm::extensions(&mut bits, 29, out)
}
#[test]
fn extension_count_length_sections_and_alignment_are_bounded() {
    let mut out = Vec::new();
    assert_eq!(group(&encoded(&[65]), &mut out), Err(Error::Unsupported));
    assert!(out.is_empty());
    assert_eq!(group(&[0xff], &mut out), Err(Error::InvalidValue));
    let mut bytes = encoded(&[1]);
    bytes.extend(encoded(&[4097]));
    assert_eq!(group(&bytes, &mut out), Err(Error::Unsupported));
    let mut bytes = encoded(&[1]);
    bytes.extend(encoded(&[4096]));
    bytes.push(2);
    assert!(group(&bytes, &mut out).is_err());
    assert!(out.is_empty());
    out.resize(
        MAX_BLOCKS,
        Extension {
            version: 29,
            level: 2,
            bytes: 0,
            data: ExtensionData::Opaque,
        },
    );
    assert_eq!(group(&encoded(&[1]), &mut out), Err(Error::TooLarge));
    assert_eq!(out.len(), MAX_BLOCKS);
}
