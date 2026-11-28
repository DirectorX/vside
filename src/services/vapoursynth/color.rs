use crate::video::{
    ColorMetadata, ColorTag, MetadataValue, SampleKind, SourceFamily, SourceFormat,
};
use vapoursynth::prelude::*;

pub(super) fn source_format(frame: &Frame<'_>) -> anyhow::Result<SourceFormat> {
    let format = frame.format();
    let family = match format.color_family() {
        ColorFamily::RGB => SourceFamily::Rgb,
        ColorFamily::YUV => SourceFamily::Yuv,
        ColorFamily::Gray => SourceFamily::Gray,
        _ => anyhow::bail!("Unsupported source color family"),
    };
    Ok(SourceFormat {
        family,
        sample: match format.sample_type() {
            SampleType::Integer => SampleKind::Integer,
            SampleType::Float => SampleKind::Float,
        },
        bits: format.bits_per_sample(),
        subsampling: (format.sub_sampling_w(), format.sub_sampling_h()),
    })
}

pub(super) fn metadata(frame: &Frame<'_>) -> ColorMetadata {
    let props = frame.props();
    let keys: Vec<_> = props.keys().collect();
    let tag = |key: &str| {
        if !keys.contains(&key) {
            ColorTag::Missing
        } else if props.value_count(key).ok() != Some(1) {
            ColorTag::Invalid
        } else {
            props
                .get_int(key)
                .map(ColorTag::Value)
                .unwrap_or(ColorTag::Invalid)
        }
    };
    let mut color = ColorMetadata {
        transfer: tag("_Transfer"),
        primaries: tag("_Primaries"),
        matrix: tag("_Matrix"),
        range: tag("_Range"),
        legacy_range: tag("_ColorRange"),
        ..Default::default()
    };
    color.range_defaulted =
        color.range == ColorTag::Missing && color.legacy_range == ColorTag::Missing;
    // Detect names before bounded payload capture: empty/invalid/oversized
    // evidence must not silently enable automatic base-layer processing.
    color.dolby_vision_present = keys
        .iter()
        .any(|key| ColorMetadata::is_dolby_vision_property(key));
    let mut remaining = 64 * 1024;
    for key in keys.into_iter().filter(|key| ancillary_key(key)) {
        if color.ancillary.len() >= 64 || key.len() > 256 {
            color.ancillary_truncated = true;
            break;
        }
        let value = if let Ok(values) = props.get_int_array(key) {
            if values.len().saturating_mul(8) > remaining {
                None
            } else {
                remaining -= values.len() * 8;
                Some(MetadataValue::Integers(values.to_vec()))
            }
        } else if let Ok(values) = props.get_float_array(key) {
            if values.len().saturating_mul(8) > remaining {
                None
            } else {
                remaining -= values.len() * 8;
                Some(MetadataValue::Floats(values.to_vec()))
            }
        } else if let Ok(data) = props.get_data(key) {
            if props.value_count(key).ok() != Some(1) || data.len() > remaining {
                None
            } else {
                remaining -= data.len();
                Some(MetadataValue::Data(data.to_vec()))
            }
        } else {
            Some(MetadataValue::Unavailable)
        };
        if value.is_none() {
            color.ancillary_truncated = true;
        }
        color
            .ancillary
            .insert(key.into(), value.unwrap_or(MetadataValue::Unavailable));
    }
    color
}

fn ancillary_key(key: &str) -> bool {
    ColorMetadata::is_dolby_vision_property(key) || ColorMetadata::is_hdr_property(key)
}

#[cfg(test)]
mod tests {
    use super::ancillary_key;
    #[test]
    fn capture_known_metadata_families_without_guessing_units_or_decoding_rpu() {
        for key in [
            "_MasteringDisplayPrimariesX",
            "_MasteringDisplayMaxLuminance",
            "_MaxCLL",
            "_MaxFALL",
            "DolbyVisionRPU",
            "Dolby_Vision_RPU",
            "_DolbyVisionRPU",
            "_DoviProfile",
            "_HDR10Plus",
        ] {
            assert!(ancillary_key(key));
        }
        assert!(!ancillary_key("_DurationNum"));
    }
}
