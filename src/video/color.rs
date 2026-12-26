use std::collections::BTreeMap;

/// Original CICP property state. Missing, unspecified (code 2), unsupported,
/// and wrong-typed properties must not collapse into an assumed SDR value.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ColorTag {
    #[default]
    Missing,
    Value(i64),
    Invalid,
}
impl ColorTag {
    pub fn unspecified(self) -> bool {
        matches!(self, Self::Missing | Self::Value(2))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SignalRange {
    Full,
    Limited,
    Unknown,
    Conflict,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Transfer {
    Sdr,
    Linear,
    Pq,
    Hlg,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceFamily {
    Rgb,
    Yuv,
    Gray,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SampleKind {
    Integer,
    Float,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceFormat {
    pub family: SourceFamily,
    pub sample: SampleKind,
    pub bits: u8,
    pub subsampling: (u8, u8),
}

/// Ancillary properties are retained as supplied, without guessing their units
/// or treating Dolby Vision RPU data as an applied display transform.
#[derive(Clone, Debug, PartialEq)]
pub enum MetadataValue {
    Integers(Vec<i64>),
    Floats(Vec<f64>),
    Data(Vec<u8>),
    Unavailable,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ColorMetadata {
    pub transfer: ColorTag,
    pub primaries: ColorTag,
    pub matrix: ColorTag,
    /// API 4.2+ `_Range`: 1=full, 0=limited.
    pub range: ColorTag,
    /// Legacy `_ColorRange`: 0=full, 1=limited. Keep the raw tag separately.
    pub legacy_range: ColorTag,
    pub ancillary: BTreeMap<String, MetadataValue>,
    pub ancillary_truncated: bool,
    pub matrix_assumed_709: bool,
    pub range_defaulted: bool,
    pub dolby_vision_present: bool,
}
impl ColorMetadata {
    pub fn transfer_kind(&self) -> Transfer {
        match self.transfer {
            ColorTag::Value(16) => Transfer::Pq,
            ColorTag::Value(18) => Transfer::Hlg,
            ColorTag::Value(8) => Transfer::Linear,
            ColorTag::Value(1 | 4 | 5 | 6 | 7 | 13 | 14 | 15) => Transfer::Sdr,
            _ => Transfer::Unknown,
        }
    }

    pub fn range_kind(&self) -> SignalRange {
        let decode = |tag, legacy| match (tag, legacy) {
            (ColorTag::Value(1), false) | (ColorTag::Value(0), true) => SignalRange::Full,
            (ColorTag::Value(0), false) | (ColorTag::Value(1), true) => SignalRange::Limited,
            _ => SignalRange::Unknown,
        };
        if self.range == ColorTag::Missing {
            return decode(self.legacy_range, true);
        }
        let modern = decode(self.range, false);
        if self.legacy_range == ColorTag::Missing {
            return modern;
        }
        let legacy = decode(self.legacy_range, true);
        if modern == SignalRange::Unknown || legacy == SignalRange::Unknown {
            SignalRange::Unknown
        } else if modern != legacy {
            SignalRange::Conflict
        } else {
            modern
        }
    }

    pub(crate) fn is_hdr_property(key: &str) -> bool {
        let key = key.to_ascii_lowercase();
        [
            "masteringdisplay",
            "contentlight",
            "maxcll",
            "maxfall",
            "hdr10plus",
        ]
        .iter()
        .any(|part| key.contains(part))
    }

    pub(crate) fn is_dolby_vision_property(key: &str) -> bool {
        let normalized: String = key
            .chars()
            .filter(|c| !matches!(c, '_' | '-' | ' '))
            .map(|c| c.to_ascii_lowercase())
            .collect();
        normalized.contains("dolbyvision") || normalized.contains("dovi")
    }
    pub fn has_dolby_vision_metadata(&self) -> bool {
        self.matrix == ColorTag::Value(15)
            || self.dolby_vision_present
            || self
                .ancillary
                .keys()
                .any(|key| Self::is_dolby_vision_property(key))
    }
    pub(crate) fn dolby_vision_rpu(&self) -> super::dolby_vision::Inspection {
        super::dolby_vision::inspect(&self.ancillary, self.has_dolby_vision_metadata())
    }
    pub fn dolby_vision_notice(&self) -> &'static str {
        if self.has_dolby_vision_metadata() {
            "Dolby Vision indicators observed; RPU reshaping/dynamic metadata and enhancement-layer composition are not applied. Profile and base-layer compatibility are not established from these frame properties. Diagnostic pixels are not a valid Dolby Vision color view."
        } else {
            "No Dolby Vision indicators observed in frame properties. Missing or stripped metadata cannot rule out Dolby Vision; PQ/HLG tags alone do not establish Dolby Vision compatibility."
        }
    }

    pub fn display_badge(&self) -> &'static str {
        if self.has_dolby_vision_metadata() {
            return "DV · unapplied";
        }
        match self.transfer_kind() {
            Transfer::Pq => "PQ · diagnostic",
            Transfer::Hlg => "HLG · diagnostic",
            Transfer::Linear => "Linear · diagnostic",
            Transfer::Unknown => "Unknown · diagnostic",
            Transfer::Sdr => "8-bit · unmanaged",
        }
    }

    pub fn display_notice(&self) -> &'static str {
        if self.has_dolby_vision_metadata() {
            return "DV unapplied · 8-bit diagnostic";
        }
        match self.transfer_kind() {
            Transfer::Pq => "PQ · 8-bit diagnostic",
            Transfer::Hlg => "HLG · 8-bit diagnostic",
            Transfer::Linear => "Linear · 8-bit diagnostic",
            Transfer::Unknown => "Transfer unknown · 8-bit diagnostic",
            Transfer::Sdr => "8-bit unmanaged",
        }
    }

    pub fn describe(&self) -> String {
        self.describe_as(None)
    }
    /// Source tags of a reconstructed frame, stating what its pixels applied.
    pub(crate) fn describe_as(&self, reconstructed: Option<super::DoviFidelity>) -> String {
        format!(
            "Original color tags: transfer={:?}, primaries={:?}, matrix={:?}, range={:?} (legacy {:?}, resolved {:?})\nTransfer interpretation: {}{}{}{}\n{}{}",
            self.transfer,
            self.primaries,
            self.matrix,
            self.range,
            self.legacy_range,
            self.range_kind(),
            match self.transfer_kind() {
                Transfer::Sdr => "SDR",
                Transfer::Pq => "PQ",
                Transfer::Hlg => "HLG",
                Transfer::Linear => "Linear",
                Transfer::Unknown => "Unknown",
            },
            if self.matrix_assumed_709 {
                "\nUnspecified YUV matrix: BT.709 assumed for diagnostic conversion"
            } else {
                ""
            },
            if self.range_defaulted {
                "\nSource range absent: resize defaults used"
            } else {
                ""
            },
            if self.ancillary_truncated {
                "\nAncillary metadata exceeds capture limit"
            } else {
                ""
            },
            match reconstructed {
                None => self.dolby_vision_notice(),
                Some(super::DoviFidelity::Complete) => {
                    "Dolby Vision mapping applied, with every residual this frame declares."
                }
                Some(super::DoviFidelity::MissingEnhancement) => {
                    "Dolby Vision mapping applied to the base layer only; the enhancement layer this frame declares is missing."
                }
            },
            if self.has_dolby_vision_metadata() {
                format!(
                    "\n{}",
                    self.dolby_vision_rpu().describe(reconstructed.is_some())
                )
            } else {
                String::new()
            }
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dv_evidence_is_shared_fail_closed_and_absence_is_not_clearance() {
        for key in [
            "DolbyVisionRPU",
            "_DolbyVisionRPU",
            "_DoViProfile",
            "Dolby_Vision_RPU",
            "dolby-vision-rpu",
        ] {
            assert!(ColorMetadata::is_dolby_vision_property(key));
            let mut color = ColorMetadata::default();
            color
                .ancillary
                .insert(key.into(), MetadataValue::Unavailable);
            assert!(color.has_dolby_vision_metadata());
            assert_eq!(color.display_badge(), "DV · unapplied");
            assert!(
                color
                    .describe()
                    .contains("compatibility are not established")
            );
        }
        for key in ["_Transfer", "_Matrix", "_HDR10Plus", "_DurationNum", "RPU"] {
            assert!(!ColorMetadata::is_dolby_vision_property(key));
        }
        let unknown = ColorMetadata::default();
        assert!(!unknown.has_dolby_vision_metadata());
        assert!(unknown.describe().contains("cannot rule out Dolby Vision"));
        let matrix = ColorMetadata {
            matrix: ColorTag::Value(15),
            ..Default::default()
        };
        assert!(matrix.has_dolby_vision_metadata());
    }
    #[test]
    fn transfer_codes_do_not_treat_unknown_as_sdr() {
        for (tag, kind) in [
            (ColorTag::Missing, Transfer::Unknown),
            (ColorTag::Invalid, Transfer::Unknown),
            (ColorTag::Value(2), Transfer::Unknown),
            (ColorTag::Value(100), Transfer::Unknown),
            (ColorTag::Value(16), Transfer::Pq),
            (ColorTag::Value(18), Transfer::Hlg),
            (ColorTag::Value(8), Transfer::Linear),
            (ColorTag::Value(1), Transfer::Sdr),
        ] {
            assert_eq!(
                ColorMetadata {
                    transfer: tag,
                    ..Default::default()
                }
                .transfer_kind(),
                kind
            );
        }
        assert!(ColorTag::Missing.unspecified());
        assert!(ColorTag::Value(2).unspecified());
        assert!(!ColorTag::Invalid.unspecified());
    }

    #[test]
    fn modern_and_legacy_range_tags_use_opposite_numbering() {
        for (modern, legacy, expected) in [
            (ColorTag::Value(1), ColorTag::Missing, SignalRange::Full),
            (ColorTag::Value(0), ColorTag::Missing, SignalRange::Limited),
            (ColorTag::Missing, ColorTag::Value(0), SignalRange::Full),
            (ColorTag::Missing, ColorTag::Value(1), SignalRange::Limited),
            (ColorTag::Value(1), ColorTag::Value(0), SignalRange::Full),
            (ColorTag::Value(0), ColorTag::Value(1), SignalRange::Limited),
            (
                ColorTag::Value(1),
                ColorTag::Value(1),
                SignalRange::Conflict,
            ),
            (ColorTag::Invalid, ColorTag::Value(0), SignalRange::Unknown),
            (ColorTag::Value(2), ColorTag::Value(0), SignalRange::Unknown),
            (ColorTag::Missing, ColorTag::Missing, SignalRange::Unknown),
        ] {
            assert_eq!(
                ColorMetadata {
                    range: modern,
                    legacy_range: legacy,
                    ..Default::default()
                }
                .range_kind(),
                expected
            );
        }
    }

    #[test]
    fn changing_frame_metadata_changes_description_and_keeps_unsupported_values() {
        let mut color = ColorMetadata {
            transfer: ColorTag::Value(16),
            primaries: ColorTag::Value(9),
            ..Default::default()
        };
        let previous = color.clone();
        color.transfer = ColorTag::Value(18);
        assert_ne!(previous, color);
        assert!(color.display_notice().starts_with("HLG"));
        color
            .ancillary
            .insert("_DolbyVisionRPU".into(), MetadataValue::Data(vec![1, 2, 3]));
        assert!(color.has_dolby_vision_metadata());
        assert!(color.display_notice().contains("unapplied"));
        color.matrix = ColorTag::Value(99);
        assert!(color.describe().contains("99"));
    }
}
