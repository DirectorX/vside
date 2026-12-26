use super::*;
use crate::video::{ColorOverrides, ColorTag};

#[gpui_kit::test]
#[ignore = "requires installed VSScript/resize; no native app window"]
async fn real_color_overrides_replace_property_precedence_without_mutating_source_or_dv(
    cx: &mut gpui_kit::TestAppContext,
) {
    cx.background_executor.allow_parking();
    let directory = tempfile::tempdir().unwrap();
    let source = r#"import vapoursynth as vs
core=vs.core
clip=core.std.BlankClip(width=16,height=8,length=3,format=vs.YUV444P10,color=[256,400,700]).std.SetFrameProps(_Matrix=1,_Transfer=1,_Primaries=1,_Range=0,_ColorRange=1)
clip.set_output(0)
core.std.BlankClip(width=16,height=8,length=3,format=vs.RGB24,color=[128,64,192]).std.SetFrameProps(_Matrix=0,_Transfer=13,_Primaries=1,_Range=1,_ColorRange=0).set_output(1)
clip.std.SetFrameProps(_Matrix=999).set_output(2)
clip.std.SetFrameProps(_Matrix=15).set_output(3)
core.std.BlankClip(width=16,height=8,length=3,format=vs.RGBS,color=[0.5,0.25,0.75]).std.SetFrameProps(_Matrix=0,_Transfer=13,_Primaries=1,_Range=1,_ColorRange=0).set_output(4)
"#;
    let (session, _) = RuntimeSession::open(
        ScriptSnapshot {
            path: directory.path().join("override.vpy"),
            source: source.into(),
        },
        true,
    )
    .await
    .unwrap();
    let baseline = session.source_frame(0, 0, DisplayMode::Auto).await.unwrap();
    let original = baseline.precision.rgb().to_vec();
    let overrides = ColorOverrides {
        transfer: Some(13),
        primaries: Some(9),
        matrix: Some(6),
        range: Some(1),
    };
    let changed = session
        .source_frame_with_overrides(0, 0, DisplayMode::Auto, overrides)
        .await
        .unwrap();
    assert_eq!(changed.precision.color_overrides(), overrides);
    assert_eq!(changed.precision.source_color(), &baseline.precision.color);
    assert_eq!(changed.precision.color.matrix, ColorTag::Value(6));
    assert_eq!(changed.precision.color.range, ColorTag::Value(1));
    assert_eq!(changed.precision.color.legacy_range, ColorTag::Value(0));
    // Independent full-range BT.601 formula, not a second call to our converter.
    let y = 256. / 1023.;
    let u = (400. - 512.) / 1023.;
    let v = (700. - 512.) / 1023.;
    let expected = [
        y + 1.402 * v,
        y - 2. * 0.114 * 0.886 / 0.587 * u - 2. * 0.299 * 0.701 / 0.587 * v,
        y + 1.772 * u,
    ];
    for (actual, expected) in changed.precision.rgb()[0].into_iter().zip(expected) {
        assert!(
            (f64::from(actual) - expected).abs() < 2e-6,
            "{actual} vs {expected}"
        );
    }
    assert_ne!(changed.precision.rgb(), original);
    assert!(!changed.precision.source_export_available());
    assert!(
        changed
            .precision
            .save_snapshot(&directory.path().join("not-source.tiff"), None)
            .is_err()
    );
    assert_eq!(
        session
            .source_frame(0, 0, DisplayMode::Auto)
            .await
            .unwrap()
            .precision
            .rgb(),
        original
    );
    let unchanged = session
        .source_frame_with_overrides(
            0,
            1,
            DisplayMode::Auto,
            ColorOverrides {
                transfer: Some(13),
                primaries: Some(12),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(
        unchanged.precision.rgb(),
        original,
        "Transfer/primaries overrides must not bake an EOTF/gamut conversion into retained samples"
    );
    assert!(unchanged.precision.source_export_available());
    let other = session.frame(1, 0, DisplayMode::Auto).await.unwrap();
    assert_eq!(other.precision.color.primaries, ColorTag::Value(1));
    assert!(other.precision.color_overrides().is_default());
    assert!(session.frame(2, 0, DisplayMode::Auto).await.is_err());
    assert!(
        session
            .frame_with_overrides(
                2,
                0,
                DisplayMode::Auto,
                ColorOverrides {
                    matrix: Some(1),
                    ..Default::default()
                }
            )
            .await
            .is_ok(),
        "Must override existing invalid property, not merely a missing one"
    );
    assert!(
        session
            .frame_with_overrides(3, 0, DisplayMode::Auto, overrides)
            .await
            .is_err(),
        "Matrix override cannot erase original DV cue"
    );
    assert!(
        session
            .frame_with_overrides(
                4,
                0,
                DisplayMode::Auto,
                ColorOverrides {
                    range: Some(0),
                    ..Default::default()
                }
            )
            .await
            .is_err(),
        "No invented limited-range scale for float RGB"
    );
}
