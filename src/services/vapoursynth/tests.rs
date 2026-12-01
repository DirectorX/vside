use super::*;

fn source_fixture() -> SourceFrame {
    use crate::video::{ColorMetadata, SampleKind, SourceFamily, SourceFormat};
    let precision = Arc::new(
        VideoFrame::new(
            2,
            1,
            vec![[1.5, -0.1, 0.25], [0.5, 0.75, 1.]],
            SourceFormat {
                family: SourceFamily::Rgb,
                sample: SampleKind::Float,
                bits: 32,
                subsampling: (0, 0),
            },
            ColorMetadata::default(),
        )
        .unwrap(),
    );
    SourceFrame {
        width: 2,
        height: 1,
        crop_alignment: (2, 2),
        precision,
        properties: "original source properties".into(),
    }
}
#[test]
fn binary_dv_properties_are_reported_as_unapplied_not_rendered_as_text() {
    let data = [0, 255, 27, 10, 13, 1];
    let text = format_data_property("DolbyVisionRPU", &data);
    assert_eq!(text, "6 bytes (opaque Dolby Vision metadata; unapplied)");
    assert!(!text.chars().any(char::is_control));
    assert_eq!(
        format_data_property("_DurationLabel", b"ordinary"),
        "ordinary"
    );
}
#[test]
fn deferred_presentation_retains_source_identity_and_properties() {
    let source = source_fixture();
    let precision = source.precision.clone();
    let expected = present(&precision, DisplayMode::Auto, DisplayTarget::platform()).unwrap();
    let frame = source.present(DisplayMode::Auto).unwrap();
    assert!(Arc::ptr_eq(&precision, &frame.precision));
    assert_eq!(frame.rgba, expected.rgba);
    assert_eq!(frame.presentation, expected.presentation);
    assert_eq!(frame.crop_alignment, (2, 2));
    assert_eq!(frame.properties, "original source properties");
    assert_eq!(frame.precision.rgb()[0], [1.5, -0.1, 0.25]);
}
#[test]
fn deferred_presentation_rejects_mismatched_dimensions() {
    let mut source = source_fixture();
    source.width = 3;
    assert_eq!(
        source.present(DisplayMode::Auto).err().unwrap().to_string(),
        "Mismatched source frame dimensions"
    );
}
#[test]
fn source_request_uses_one_decode_reply_without_presentation() {
    use std::{
        future::Future,
        task::{Context, Poll, Waker},
    };
    let (requests, receiver) = mpsc::channel::<FrameRequest>();
    let session = RuntimeSession {
        requests,
        completion: None,
    };
    let source = {
        let mut future = std::pin::pin!(session.source_frame(7, 11, DisplayMode::DoviCore));
        let mut cx = Context::from_waker(Waker::noop());
        assert!(future.as_mut().poll(&mut cx).is_pending());
        let request = receiver.try_recv().unwrap();
        assert_eq!((request.output, request.frame), (7, 11));
        let FrameReply::Source { mode, reply } = request.reply else {
            panic!("Unexpected presentation request");
        };
        assert_eq!(mode, DisplayMode::DoviCore);
        assert!(reply.send_blocking(Ok(source_fixture())).is_ok());
        let Poll::Ready(Ok(source)) = future.as_mut().poll(&mut cx) else {
            panic!("Missing source reply");
        };
        source
    };
    assert_eq!(source.precision.dimensions(), (2, 1));
    assert_eq!(source.properties, "original source properties");
    drop(session);
    assert!(receiver.recv().is_err(), "Unexpected second decode request");
}
#[test]
fn cancelling_frame_futures_closes_both_reply_kinds() {
    use std::{
        future::Future,
        task::{Context, Waker},
    };
    for source in [false, true] {
        let (requests, receiver) = mpsc::channel::<FrameRequest>();
        let session = RuntimeSession {
            requests,
            completion: None,
        };
        let request = {
            let mut future = std::pin::pin!(async {
                if source {
                    session
                        .source_frame(0, 0, DisplayMode::Auto)
                        .await
                        .map(|_| ())
                } else {
                    session.frame(0, 0, DisplayMode::Auto).await.map(|_| ())
                }
            });
            let mut cx = Context::from_waker(Waker::noop());
            assert!(future.as_mut().poll(&mut cx).is_pending());
            let request = receiver.try_recv().unwrap();
            assert!(!request.reply.is_closed());
            request
        };
        assert!(
            request.reply.is_closed(),
            "Cancelled requests must skip queued/late presentation work"
        );
    }
}
#[gpui_kit::test]
async fn source_request_reports_disconnected_worker(_cx: &mut gpui_kit::TestAppContext) {
    let result = RuntimeSession::disconnected()
        .source_frame(0, 0, DisplayMode::Auto)
        .await;
    assert_eq!(
        result.err().unwrap().to_string(),
        "VapourSynth worker stopped"
    );
}
#[test]
fn planar_float_rgb_preserves_excursions_and_sub_byte_steps() {
    let mut output = Vec::with_capacity(2);
    append_row(&[1.5, 1. / 1023.], &[-0.1, 0.5], &[0., 0.75], &mut output).unwrap();
    assert_eq!(output, [[1.5, -0.1, 0.], [1. / 1023., 0.5, 0.75]]);
}

#[test]
fn appended_rows_preserve_all_float_bits_and_reject_mismatched_planes() {
    let bits = [
        0, 0x80000000, 1, 0x7f800000, 0xff800000, 0x7fc12345, 0xffc54321,
    ];
    let r = bits.map(f32::from_bits);
    let g = r.map(|v| f32::from_bits(v.to_bits() ^ 0x80000000));
    let b = r;
    let mut output = vec![[0.25; 3]];
    append_row(&r, &g, &b, &mut output).unwrap();
    append_row(&r[..3], &g[..3], &b[..3], &mut output).unwrap();
    for (i, pixel) in output[1..].iter().enumerate() {
        let n = if i < r.len() { i } else { i - r.len() };
        assert_eq!(
            pixel.map(f32::to_bits),
            [r[n].to_bits(), g[n].to_bits(), b[n].to_bits()]
        );
    }
    let before: Vec<_> = output.iter().map(|p| p.map(f32::to_bits)).collect();
    assert!(append_row(&r, &g[..2], &b, &mut output).is_err());
    assert_eq!(
        output
            .iter()
            .map(|p| p.map(f32::to_bits))
            .collect::<Vec<_>>(),
        before
    );
}
#[test]
#[ignore = "requires installed VapourSynth/VSScript"]
fn script_evaluation_error_exposes_original_line() {
    let directory = tempfile::tempdir().unwrap();
    let snapshot = ScriptSnapshot {
        path: directory.path().join("owner.vpy"),
        source: "def fail():\n    raise RuntimeError('example failure')\nfail()\n".into(),
    };
    let error = evaluate(&snapshot, || false).unwrap_err();
    assert_eq!(
        error
            .downcast_ref::<ScriptErrorLocation>()
            .map(|location| location.line),
        Some(2),
        "{error:#}"
    );
    assert!(format!("{error:#}").contains("example failure"));
}

#[test]
#[ignore = "requires installed VapourSynth/VSScript"]
fn preview_completion_collects_real_types_without_reexecuting_script() {
    let dir = tempfile::tempdir().unwrap();
    let snapshot = ScriptSnapshot {
        path: dir.path().join("completion.vpy"),
        source: "import vapoursynth as vs\ndef make_clip():\n    return vs.core.std.BlankClip()\nclip = make_clip()\nclip.set_output()\nnumber = 42\nexec = None\nglobals = None\n".into(),
    };
    let (mut environment, _) = evaluate(&snapshot, || false).unwrap();
    let facts = super::preview_completion_facts(&mut environment).unwrap();
    assert_eq!(
        facts.bindings.get("clip").map(String::as_str),
        Some("VideoNode")
    );
    assert!(!facts.bindings.contains_key("number"));
    assert!(facts.plugins["std"]["BlankClip"].0.contains("width:int"));
}

#[test]
#[ignore = "requires installed VapourSynth/VSScript"]
fn deferred_frame_error_exposes_original_line() {
    let directory = tempfile::tempdir().unwrap();
    let snapshot = ScriptSnapshot {
        path: directory.path().join("owner.vpy"),
        source: "import vapoursynth as vs\nclip = vs.core.std.BlankClip(width=4, height=4, length=2)\ndef select(n, f):\n    if n == 1:\n        raise RuntimeError('selector failure')\n    return f\nclip.std.ModifyFrame(clips=clip, selector=select).set_output()\n".into(),
    };
    let (environment, _) = evaluate(&snapshot, || false).unwrap();
    let error = decode_frame_observed(
        (&environment, Some(&snapshot)),
        0,
        1,
        DisplayMode::Auto,
        ColorOverrides::default(),
        false,
        |_| {},
    )
    .err()
    .expect("selector should fail on frame 1");
    let location = error
        .downcast_ref::<ScriptErrorLocation>()
        .unwrap_or_else(|| panic!("{error:#}"));
    assert_eq!(location.line, 5);
    assert_eq!(location.snapshot, snapshot);
    assert!(format!("{error:#}").contains("selector failure"));
}

#[test]
fn traceback_location_uses_innermost_owned_frame_only() {
    let snapshot = ScriptSnapshot {
        path: PathBuf::from("/tmp/own.vpy"),
        source: "first\nsecond\nthird".into(),
    };
    let traceback = "Traceback (most recent call last):\n  File \"/tmp/own.vpy\", line 1, in <module>\n  File \"/tmp/own.vpy\", line 3, in run\n  File \"/tmp/helper.py\", line 5, in fail";
    assert_eq!(traceback_line(traceback, &snapshot), Some(3));
    assert_eq!(
        traceback_line("  File \"/tmp/other/own.vpy\", line 1, in run", &snapshot),
        None
    );
    assert_eq!(
        traceback_line("  File \"/tmp/own.vpy\", line 9, in run", &snapshot),
        None
    );
}

#[test]
fn cancelled_queued_preview_does_not_initialize_runtime_or_write_files() {
    let directory = tempfile::tempdir().unwrap();
    let snapshot = ScriptSnapshot {
        source: "raise Exception('must not execute')".into(),
        path: directory.path().join("test.vpy"),
    };
    let error = evaluate(&snapshot, || true).unwrap_err().to_string();
    assert!(error.contains("cancelled"));
    assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 0);
}

#[test]
fn absent_runtime_returns_actionable_error_without_panicking() {
    if API::get().is_some() {
        return;
    }
    let directory = tempfile::tempdir().unwrap();
    let snapshot = ScriptSnapshot {
        source: String::new(),
        path: directory.path().join("test.vpy"),
    };
    let error = evaluate(&snapshot, || false).unwrap_err().to_string();
    assert!(error.contains("VSSCRIPT_PATH"));
}

#[test]
fn variable_fps_uses_playback_fallback() {
    let info = OutputInfo {
        index: 0,
        width: 0,
        height: 0,
        frames: 1,
        fps_num: 0,
        fps_den: 0,
        format: String::new(),
    };
    assert_eq!(info.fps(), 24.);
}
