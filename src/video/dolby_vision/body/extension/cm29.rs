//! CM2.9 scalar *encoding*, not an artistic transform or pixel-domain choice.
//!
//! Original Rust implementation of mathematical field encodings described in
//! public ETSI TS 103 572 V1.2.1, §4.3 equations 4–8. Raw syntax/neutral defaults
//! also use the existing MIT dolby_vision 3.4.0 reference and notice.
//! No GPL renderer algorithm is ported here. These units do not authorize
//! applying SOP, choosing a target, inferring L8 semantics or rendering trims.
use super::{Error, Trim};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Coefficients {
    slope: f64,
    offset: f64,
    power: f64,
    chroma_weight: f64,
    saturation_gain: f64,
}

impl Coefficients {
    pub(super) fn describe(self) -> String {
        format!(
            "CM2.9 encoded coefficients: slope={}, offset={}, power={}, chroma_weight={}, saturation_gain={} (UNAPPLIED; pixel domain/order unspecified)",
            self.slope, self.offset, self.power, self.chroma_weight, self.saturation_gain
        )
    }
}

pub(super) fn decode(raw: &Trim) -> Result<Coefficients, Error> {
    let words = [
        raw.slope,
        raw.offset,
        raw.power,
        raw.chroma_weight,
        raw.saturation_gain,
    ];
    if words.iter().any(|word| *word > 4095) {
        return Err(Error::InvalidValue);
    }
    // A signed intermediate avoids underflow. Division is exactly representable
    // in binary64 for all 12-bit words; no LUT, rounding, clamp or source mutation.
    let centered = |word: u16| f64::from(i32::from(word) - 2048) / 4096.;
    Ok(Coefficients {
        slope: 1. + centered(raw.slope),
        offset: centered(raw.offset),
        power: 1. + centered(raw.power),
        chroma_weight: centered(raw.chroma_weight),
        saturation_gain: centered(raw.saturation_gain),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::video::dolby_vision::body::extension::{Data, Trim8};

    fn raw(words: [u16; 5]) -> Trim {
        let [slope, offset, power, chroma_weight, saturation_gain] = words;
        Trim {
            slope,
            offset,
            power,
            chroma_weight,
            saturation_gain,
        }
    }

    #[test]
    fn neutral_and_endpoints_have_exact_encoded_units() {
        assert_eq!(
            decode(&raw([2048; 5])).unwrap(),
            Coefficients {
                slope: 1.,
                offset: 0.,
                power: 1.,
                chroma_weight: 0.,
                saturation_gain: 0.,
            }
        );
        assert_eq!(
            decode(&raw([0; 5])).unwrap(),
            Coefficients {
                slope: 0.5,
                offset: -0.5,
                power: 0.5,
                chroma_weight: -0.5,
                saturation_gain: -0.5,
            }
        );
        assert_eq!(
            decode(&raw([4095; 5])).unwrap(),
            Coefficients {
                slope: 1.499755859375,
                offset: 0.499755859375,
                power: 1.499755859375,
                chroma_weight: 0.499755859375,
                saturation_gain: 0.499755859375,
            }
        );
    }

    #[test]
    fn every_control_word_has_exact_integer_numerator_and_no_cross_field_effect() {
        for field in 0..5 {
            for word in 0..=4095 {
                let mut words = [2048; 5];
                words[field] = word;
                let original = raw(words);
                let unchanged = original.clone();
                let c = decode(&original).unwrap();
                let values = [
                    c.slope,
                    c.offset,
                    c.power,
                    c.chroma_weight,
                    c.saturation_gain,
                ];
                let neutral = [1., 0., 1., 0., 0.];
                for (index, value) in values.into_iter().enumerate() {
                    let numerator = if matches!(index, 0 | 2) {
                        i32::from(words[index]) + 2048
                    } else {
                        i32::from(words[index]) - 2048
                    };
                    assert_eq!(value * 4096., f64::from(numerator));
                    assert!(value.is_finite());
                    if index != field {
                        assert_eq!(value, neutral[index]);
                    }
                }
                assert_eq!(original, unchanged);
            }
        }
    }

    #[test]
    fn out_of_range_fields_fail_without_clamping_or_mutating_raw_words() {
        for field in 0..5 {
            for bad in [4096, u16::MAX] {
                let mut words = [2048; 5];
                words[field] = bad;
                let original = raw(words);
                let unchanged = original.clone();
                assert_eq!(decode(&original), Err(Error::InvalidValue));
                assert_eq!(original, unchanged);
            }
        }
    }

    #[test]
    fn inspection_preserves_raw_target_detail_and_explicit_unapplied_status() {
        let original = Data::L2 {
            target_max_pq: 2081,
            trim: raw([3072, 2304, 0, 2048, 4095]),
            ms_weight: -1,
        };
        let unchanged = original.clone();
        let text = original.describe();
        for expected in [
            "target PQ 2081",
            "raw trims",
            "signed ms_weight -1",
            "slope=1.25",
            "offset=0.0625",
            "power=0.5",
            "chroma_weight=0",
            "saturation_gain=0.499755859375",
            "UNAPPLIED",
            "pixel domain/order unspecified",
        ] {
            assert!(text.contains(expected), "{text}");
        }
        assert_eq!(original, unchanged);
    }

    #[test]
    fn invalid_inspection_cannot_panic_or_report_a_clamped_valid_coefficient() {
        let text = Data::L2 {
            target_max_pq: 2081,
            trim: raw([u16::MAX, 2048, 2048, 2048, 2048]),
            ms_weight: -1,
        }
        .describe();
        assert!(text.contains("Invalid CM2.9 control words (UNAPPLIED)"));
        assert!(!text.contains("encoded coefficients:"));
    }

    #[test]
    fn shared_raw_storage_does_not_assign_cm29_units_to_cm4_controls() {
        let text = Data::L8(Trim8 {
            target: 1,
            trim: raw([2048; 5]),
            ms_weight: 2048,
            mid_contrast: None,
            clip: None,
            saturation: None,
            hue: None,
        })
        .describe();
        assert!(text.starts_with("L8 raw target/trims"));
        assert!(!text.contains("CM2.9"));
        assert!(!text.contains("encoded coefficients"));
    }
}
