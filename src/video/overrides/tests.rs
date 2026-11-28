use super::*;
use crate::video::SignalRange;
#[test]
fn overrides_are_explicit_bounded_and_leave_original_declarations_intact() {
    let original = ColorMetadata {
        range: ColorTag::Value(1),
        legacy_range: ColorTag::Value(1),
        ..Default::default()
    };
    assert_eq!(original.range_kind(), SignalRange::Conflict);
    let changed = ColorOverrides {
        range: Some(0),
        transfer: Some(16),
        primaries: Some(9),
        ..Default::default()
    }
    .apply(&original)
    .unwrap();
    assert_eq!(changed.range_kind(), SignalRange::Limited);
    assert_eq!(changed.transfer, ColorTag::Value(16));
    assert_eq!(original.range_kind(), SignalRange::Conflict);
    assert_eq!(original.transfer, ColorTag::Missing);
    for invalid in [
        ColorOverrides {
            matrix: Some(15),
            ..Default::default()
        },
        ColorOverrides {
            transfer: Some(8),
            ..Default::default()
        },
        ColorOverrides {
            range: Some(2),
            ..Default::default()
        },
        ColorOverrides {
            primaries: Some(999),
            ..Default::default()
        },
    ] {
        assert!(invalid.apply(&original).is_err());
    }
}
