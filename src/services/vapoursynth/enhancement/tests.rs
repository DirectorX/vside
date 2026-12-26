use super::super::*;
use crate::video::dovi_fixtures::{paired_fel, paired_mmr};
use dolby_vision::rpu::{ConversionMode, dovi_rpu::DoviRpu};

#[test]
#[ignore = "Requires installed VSScript/stdlib; synthetic paired FEL, no plugin/media/window"]
fn paired_fel_auto_uses_explicit_frame_property_and_rejects_stale_or_invalid_pairs() {
    check_family(paired_fel(), false);
}

#[test]
#[ignore = "Requires installed VSScript/stdlib; synthetic MMR FEL, no plugin/media/window"]
fn paired_mmr_fel_auto_preserves_native_prediction_and_declared_ownership() {
    for order in 1..=3 {
        check_family(paired_mmr(order), true);
    }
}

#[gpui_kit::test]
#[ignore = "Requires installed VSScript/stdlib; paired contract session isolation, no window"]
async fn paired_mmr_session_requires_transport_after_detection_until_reload(
    cx: &mut gpui_kit::TestAppContext,
) {
    cx.background_executor.allow_parking();
    let rpu = paired_mmr(3);
    let data = hex(&rpu);
    let mut canonical = rpu.clone();
    canonical.convert_with_mode(ConversionMode::ToMel).unwrap();
    let zero = hex(&canonical);
    let directory = tempfile::tempdir().unwrap();
    let snapshot = make_script(
        directory.path(),
        "drop_transport",
        &data,
        &data,
        &zero,
        true,
    );
    let (session, _) = RuntimeSession::open(snapshot.clone(), true).await.unwrap();
    let held = session.source_frame(7, 0, DisplayMode::Auto).await.unwrap();
    let before = held.precision.rgb().to_vec();
    let error = session
        .source_frame(7, 1, DisplayMode::Auto)
        .await
        .err()
        .unwrap();
    assert!(
        error
            .to_string()
            .contains("Paired enhancement contract missing")
    );
    // Explicit raw Diagnostic is allowed, but cannot clear Auto's requirement.
    assert!(
        session
            .source_frame(7, 1, DisplayMode::Diagnostic)
            .await
            .is_ok()
    );
    assert!(session.source_frame(7, 1, DisplayMode::Auto).await.is_err());
    assert_eq!(held.precision.dovi_fidelity(), Some(DoviFidelity::Complete));
    assert!(
        session
            .source_frame(7, 2, DisplayMode::Auto)
            .await
            .unwrap()
            .precision
            .dovi_reconstructed()
    );
    // A different output remains a valid unpaired canonical MEL core source.
    assert!(
        session
            .source_frame(8, 1, DisplayMode::Auto)
            .await
            .unwrap()
            .precision
            .dovi_reconstructed()
    );
    drop(session);
    let (reloaded, _) = RuntimeSession::open(snapshot, true).await.unwrap();
    assert!(
        reloaded
            .source_frame(7, 1, DisplayMode::Auto)
            .await
            .unwrap()
            .precision
            .dovi_reconstructed()
    );
    assert_eq!(held.precision.rgb(), before);
}

#[gpui_kit::test]
#[ignore = "Requires installed VSScript/stdlib; approximate policy, no plugin/media/window"]
async fn unpaired_fel_is_approximate_by_default_and_an_error_in_strict_sessions(
    cx: &mut gpui_kit::TestAppContext,
) {
    cx.background_executor.allow_parking();
    let rpu = paired_mmr(3);
    let mut canonical = rpu.clone();
    canonical.convert_with_mode(ConversionMode::ToMel).unwrap();
    let directory = tempfile::tempdir().unwrap();
    let data = hex(&rpu);
    let script = |fault| {
        make_script(
            directory.path(),
            fault,
            &data,
            &data,
            &hex(&canonical),
            true,
        )
    };
    // Frame 1 is MEL: it needs no enhancement pixels, so it stays complete.
    for approximate in [true, false] {
        let (session, _) = RuntimeSession::open(script("absent"), approximate)
            .await
            .unwrap();
        for (number, missing) in [(0, true), (1, false), (2, true), (0, true)] {
            let frame = session.source_frame(7, number, DisplayMode::Auto).await;
            if missing && !approximate {
                let error = frame.err().unwrap().to_string();
                assert!(error.contains("turned off in Settings"), "{error}");
                continue;
            }
            let expected = if missing {
                DoviFidelity::MissingEnhancement
            } else {
                DoviFidelity::Complete
            };
            assert_eq!(frame.unwrap().precision.dovi_fidelity(), Some(expected));
        }
        let (paired, _) = RuntimeSession::open(script("valid"), approximate)
            .await
            .unwrap();
        for number in 0..4 {
            let frame = paired.source_frame(7, number, DisplayMode::Auto).await;
            assert_eq!(
                frame.unwrap().precision.dovi_fidelity(),
                Some(DoviFidelity::Complete)
            );
        }
    }
}

#[test]
#[ignore = "Requires installed VSScript/stdlib; synthetic half-grid FEL, no plugin/media/window"]
fn paired_half_grid_matches_prefiltered_same_grid_and_rejects_invalid_transport() {
    let directory = tempfile::tempdir().unwrap();
    for rpu in [paired_fel(), paired_mmr(3)] {
        let data = hex(&rpu);
        let script = |mode: &str| ScriptSnapshot {
            path: directory.path().join("half_grid.vpy"),
            source: format!("MODE='{mode}'\nRPU=bytes.fromhex('{data}')\n")
                + r#"
import vapoursynth as vs
core=vs.core
base=core.std.BlankClip(width=4,height=4,length=3,format=vs.YUV420P10,color=[512,512,512])
size=4 if MODE in ('prefiltered','top_left_full','v2_full') else 2
el=core.std.BlankClip(width=size,height=size,length=3,format=vs.YUV420P10,color=[512,511,513])
def pair(n,f):
    b,e=[p.copy() for p in f]
    for p in b,e:
        p.props.DolbyVisionRPU=RPU
        p.props['_FieldBased']=0
        p.props['_ChromaLocation']=1 if MODE=='phase' else 2 if MODE in ('top_left','top_left_full') else 0
    b.props['_Transfer']=16
    e.props['_VSIDE_DoviFrameNumber']=n
    e.props['_VSIDE_DoviOutputIndex']=7
    if MODE in ('prefiltered','top_left_full'):
        pattern=[[497,507,517,519],[508,518,528,530],[532,542,552,554],[543,553,563,565]]
    elif MODE=='overshoot':
        pattern=[[1023,0],[0,0]]
    else:
        pattern=[[500,520],[540,560]]
    if MODE!='v2_full':
        for y,row in enumerate(pattern):
            for x,v in enumerate(row):e[0][y,x]=v+(n if MODE!='overshoot' else 0)
    b.props['_VSIDE_DoviEnhancementVersion']=1 if MODE in ('prefiltered','top_left_full','v1_half') else 2
    b.props['_VSIDE_DoviEnhancement']=e
    return b
core.std.ModifyFrame(base,clips=[base,el],selector=pair).set_output(7)
"#,
        };
        let (half, _) = evaluate(&script("half"), || false).unwrap();
        let (full, _) = evaluate(&script("prefiltered"), || false).unwrap();
        let mut first = None;
        for n in [0, 2, 1, 0] {
            let actual = decode_frame(&half, 7, n, DisplayMode::Auto).unwrap();
            let expected = decode_frame(&full, 7, n, DisplayMode::Auto).unwrap();
            assert!(actual.precision.dovi_reconstructed());
            assert_eq!(actual.precision.rgb(), expected.precision.rgb());
            if let Some(first) = &first {
                if n == 0 {
                    assert_eq!(actual.precision.rgb(), first);
                } else {
                    assert_ne!(actual.precision.rgb(), first);
                }
            } else {
                first = Some(actual.precision.rgb().to_vec());
            }
        }
        let (native, _) = evaluate(&script("top_left"), || false).unwrap();
        let (native_full, _) = evaluate(&script("top_left_full"), || false).unwrap();
        for n in 0..3 {
            let actual = decode_frame(&native, 7, n, DisplayMode::Auto).unwrap();
            let expected = decode_frame(&native_full, 7, n, DisplayMode::Auto).unwrap();
            assert_eq!(
                actual.precision.dovi_fidelity(),
                Some(DoviFidelity::Complete)
            );
            assert_eq!(actual.precision.rgb(), expected.precision.rgb());
        }
        for (mode, message) in [
            ("v1_half", "already match the base grid"),
            ("v2_full", "exactly half the base width and height"),
            ("phase", "requires chroma location 0"),
            ("overshoot", "exceeds the qualified 10-bit NLQ input range"),
        ] {
            let (env, _) = evaluate(&script(mode), || false).unwrap();
            let error = decode_frame(&env, 7, 0, DisplayMode::Auto).err().unwrap();
            assert!(format!("{error:#}").contains(message), "{mode}: {error:#}");
        }
    }
}

fn hex(rpu: &DoviRpu) -> String {
    rpu.write_hevc_unspec62_nalu()
        .unwrap()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn check_family(mut rpu: DoviRpu, mmr: bool) {
    let data = hex(&rpu);
    let mut canonical = rpu.clone();
    canonical.convert_with_mode(ConversionMode::ToMel).unwrap();
    let zero_data = hex(&canonical);
    rpu.rpu_data_mapping
        .as_mut()
        .unwrap()
        .nlq
        .as_mut()
        .unwrap()
        .linear_deadzone_threshold[0] += 1;
    let other = hex(&rpu);
    let directory = tempfile::tempdir().unwrap();
    let script = |fault: &str| make_script(directory.path(), fault, &data, &other, &zero_data, mmr);
    run_family(script, mmr);
}

fn make_script(
    root: &std::path::Path,
    fault: &str,
    data: &str,
    other: &str,
    zero_data: &str,
    mmr: bool,
) -> ScriptSnapshot {
    ScriptSnapshot {
        path: root.join("paired.vpy"),
        source: format!(
            "FAULT='{fault}'\nRPU=bytes.fromhex('{data}')\nOTHER=bytes.fromhex('{other}')\nZERO_RPU=bytes.fromhex('{zero_data}')\nMMR={}\n",
            if mmr { "True" } else { "False" }
        ) + r#"
import vapoursynth as vs
core=vs.core
base=core.std.BlankClip(width=4,height=2,length=4,format=vs.YUV420P10,color=[512,512,512])
el=core.std.BlankClip(width=2 if FAULT=='grid' else 4,height=2,length=4,format=vs.YUV420P10,color=[512,512,512])
def pair(n,f):
    b=f[0].copy()
    e=f[1].copy()
    for target in [b,e]:
        target.props['_Transfer']=16
        target.props['_Matrix']=9
        target.props['_Primaries']=9
        target.props['_FieldBased']=0
        target.props['_ChromaLocation']=0
        target.props['_Range']=1
        target.props['_ColorRange']=0
        target.props['DolbyVisionRPU']=ZERO_RPU if MMR and n==1 else RPU
    e.props['_VSIDE_DoviFrameNumber']=n+(1 if FAULT=='number' else 0)
    e.props['_VSIDE_DoviOutputIndex']=8 if FAULT=='output' else 7
    if MMR:
        for y in range(b[0].shape[0]):
            for x in range(b[0].shape[1]):b[0][y,x]=480+16*((3*x+5*y)%5)
    if FAULT=='matched_phase':
        b.props['_ChromaLocation']=1
        e.props['_ChromaLocation']=1
    if FAULT=='phase':e.props['_ChromaLocation']=1
    if FAULT=='phase_array':e.props['_ChromaLocation']=[0,0]
    if FAULT=='progressive_array':e.props['_FieldBased']=[0,0]
    if FAULT=='binding_array':e.props['_VSIDE_DoviFrameNumber']=[n,n]
    if FAULT=='rpu':e.props['DolbyVisionRPU']=OTHER
    if FAULT=='nested':e.props['_VSIDE_DoviEnhancement']=f[1]
    if FAULT=='nested_version':e.props['_VSIDE_DoviEnhancementVersion']=2
    if FAULT=='progressive':e.props['_FieldBased']=1
    if FAULT=='missing_binding':del e.props['_VSIDE_DoviFrameNumber']
    if FAULT=='missing_rpu':del b.props['DolbyVisionRPU']
    if FAULT=='transfer':b.props['_Transfer']=1
    if FAULT=='missing_transfer':del b.props['_Transfer']
    value=[513,512,511,513][n]
    for y in range(e[0].shape[0]):
        for x in range(e[0].shape[1]):e[0][y,x]=value
    if FAULT=='code':e[0][0,0]=1024
    if FAULT!='absent':
        b.props['_VSIDE_DoviEnhancement']=42 if FAULT=='type' else ([e,e] if FAULT=='multiple' else e)
        if FAULT!='missing_version':b.props['_VSIDE_DoviEnhancementVersion']=3 if FAULT=='version' else 1
    if FAULT=='orphan_version':
        del b.props['_VSIDE_DoviEnhancement']
        b.props['_VSIDE_DoviEnhancementVersion']=1
    if FAULT=='drop_transport' and n==1:
        del b.props['_VSIDE_DoviEnhancement']
        del b.props['_VSIDE_DoviEnhancementVersion']
    return b
core.std.ModifyFrame(base,clips=[base,el],selector=pair).set_output(7)
if FAULT=='drop_transport':
    base.std.SetFrameProps(DolbyVisionRPU=ZERO_RPU,_Transfer=16,_FieldBased=0,_ChromaLocation=0,_Range=1,_ColorRange=0).set_output(8)
"#,
    }
}

fn run_family(script: impl Fn(&str) -> ScriptSnapshot, mmr: bool) {
    let (environment, _) = evaluate(&script("valid"), || false).unwrap();
    let mut held = Vec::new();
    for number in [0, 2, 1, 0] {
        let frame = decode_frame(&environment, 7, number, DisplayMode::Auto).unwrap();
        assert!(frame.precision.dovi_reconstructed());
        held.push(frame.precision);
    }
    assert_eq!(held[0].rgb(), held[3].rgb());
    assert!(held[0].rgb()[0][0] > held[2].rgb()[0][0]);
    assert!(held[2].rgb()[0][0] > held[1].rgb()[0][0]);
    let before = held[0].rgb().to_vec();
    drop(environment);
    // Never paired: shown, but only as an approximation.
    let (environment, _) = evaluate(&script("absent"), || false).unwrap();
    let unpaired = decode_frame(&environment, 7, 0, DisplayMode::Auto).unwrap();
    assert_eq!(
        unpaired.precision.dovi_fidelity(),
        Some(DoviFidelity::MissingEnhancement)
    );
    drop(environment);
    for frame in &held {
        assert_eq!(frame.dovi_fidelity(), Some(DoviFidelity::Complete));
    }
    for fault in [
        "version",
        "missing_version",
        "orphan_version",
        "number",
        "output",
        "phase",
        "phase_array",
        "progressive_array",
        "binding_array",
        "multiple",
        "rpu",
        "nested",
        "nested_version",
        "progressive",
        "missing_binding",
        "missing_rpu",
        "transfer",
        "missing_transfer",
        "code",
        "type",
        "grid",
    ]
    .into_iter()
    .chain(mmr.then_some("matched_phase"))
    {
        let (environment, _) = evaluate(&script(fault), || false).unwrap();
        assert!(
            decode_frame(&environment, 7, 0, DisplayMode::Auto).is_err(),
            "fault={fault}"
        );
        assert_eq!(held[0].rgb(), before);
    }
    // Owned source and enhancement data survive the originating VSScript session.
    let shown = present(&held[0], DisplayMode::Auto, DisplayTarget::DisplayP3).unwrap();
    assert_eq!(shown.rgba.len(), 4 * 2 * 4);
}
