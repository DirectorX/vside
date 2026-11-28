use super::{Catalog, FilterCatalog, PythonAnalyzer, ScriptEditor, signature_at};
use gpui_kit::{
    AppContext, Focusable, TestAppContext, WindowOptions, component::input::EditorState,
    open_window,
};

fn catalog() -> FilterCatalog {
    [(
        "std".into(),
        [
            (
                "Trim".into(),
                "clip:vnode;first:int:opt;last:int:opt;".into(),
            ),
            (
                "BlankClip".into(),
                "clip:vnode:opt;width:int:opt;height:int:opt;".into(),
            ),
        ]
        .into(),
    )]
    .into()
}

#[test]
fn tracks_active_arguments_in_complete_and_unfinished_calls() {
    let catalog = catalog();
    let mut analyzer = PythonAnalyzer::new();
    for (marked, name, active) in [
        ("core.std.Trim(|", "Trim", Some(0)),
        ("core.std.Trim(clip, |", "Trim", Some(1)),
        ("core.std.Trim(clip, last=|", "Trim", Some(2)),
        ("core.std.Trim(clip, last=|42)", "Trim", Some(2)),
        ("core.std.Trim(clip, unknown=|1)", "Trim", None),
        (
            "core.std.Trim(clip, core.std.BlankClip(width=|",
            "BlankClip",
            Some(1),
        ),
        (
            "core.std.Trim(core.std.BlankClip(width=1), |",
            "Trim",
            Some(1),
        ),
        ("core.std.Trim(clip, fn('a,b', [1,2]), |)", "Trim", Some(2)),
        ("core.std.Trim(clip, fn('a,b|", "Trim", Some(1)),
        ("core.std.Trim(clip, # a,b\n |", "Trim", Some(1)),
        ("é = core.std.Trim(clip, last=|1, first=2)", "Trim", Some(2)),
        ("core.std.Trim(clip, lambda x,y: x, |)", "Trim", Some(2)),
        ("core.std.Trim(*args, |)", "Trim", None),
    ] {
        let source = marked.replace('|', "");
        let result = signature_at(
            &mut analyzer,
            &source,
            marked.find('|').unwrap(),
            &catalog,
            None,
        )
        .unwrap_or_else(|| panic!("no signature: {marked}"));
        assert_eq!(result.name, format!("core.std.{name}"), "{marked}");
        assert_eq!(result.active, active, "{marked}");
    }
}

#[test]
fn signature_uses_the_actual_core_alias_in_unfinished_calls() {
    let catalog = catalog();
    let mut analyzer = PythonAnalyzer::new();
    for call in ["vs.core.std.Trim", "engine.std.Trim", "renamed.std.Trim"] {
        let source = format!(
            "import vapoursynth as vs\nengine = vs.core\nrenamed = engine\n{call}(clip, last="
        );
        let result = signature_at(&mut analyzer, &source, source.len(), &catalog, None).unwrap();
        assert_eq!(result.name, call);
        assert_eq!(result.active, Some(2));
    }
}

#[test]
#[ignore = "requires installed VapourSynth/VSScript"]
fn video_node_methods_use_installed_python_signatures() {
    let (catalog, runtime) = crate::services::vapoursynth::discover_filters().unwrap();
    let mut analyzer = PythonAnalyzer::new();
    let source = "clip = core.std.BlankClip()\nclip.set_output()";
    let result = signature_at(
        &mut analyzer,
        source,
        source.len() - 1,
        &catalog,
        Some(&runtime),
    )
    .unwrap();
    assert_eq!(result.arguments, ["index=0", "alpha=None", "alt_output=0"]);
    let chain = "clip = core.std.BlankClip()\nclip[1:].std.Trim(first=0).resize.Bicubic(";
    let bound = signature_at(&mut analyzer, chain, chain.len(), &catalog, Some(&runtime)).unwrap();
    assert!(bound.arguments[0].starts_with("width:"));
    assert!(!bound.arguments.iter().any(|arg| arg.starts_with("clip:")));
    assert_eq!(bound.active, Some(0));
    assert_eq!(result.active, Some(0));
    let audio = "audio = core.std.BlankAudio()\naudio.std.AudioTrim(";
    let bound = signature_at(&mut analyzer, audio, audio.len(), &catalog, Some(&runtime)).unwrap();
    assert!(bound.arguments[0].starts_with("first:"));
    let core_call = "import vapoursynth as vs\nvs.core.query_video_format(";
    let core_help = signature_at(
        &mut analyzer,
        core_call,
        core_call.len(),
        &catalog,
        Some(&runtime),
    )
    .unwrap();
    assert_eq!(core_help.arguments[0], "color_family");
    let format_call = "clip = core.std.BlankClip()\nclip.get_frame(0).format.replace(";
    let format_help = signature_at(
        &mut analyzer,
        format_call,
        format_call.len(),
        &catalog,
        Some(&runtime),
    )
    .unwrap();
    // Some releases only expose **kwargs. Match the installed signature rather
    // than assuming VapourSynth supplies named arguments for this method.
    let format = runtime
        .objects
        .iter()
        .find(|object| object.name == "VideoFormat")
        .unwrap();
    let expected: Vec<_> = super::CallParameters::Method(&format.methods["replace"])
        .parameters()
        .into_iter()
        .map(|arg| arg.label)
        .collect();
    assert_eq!(format_help.arguments, expected);
    let source = "clip = core.std.BlankClip()\nclip.get_frame(";
    let result = signature_at(
        &mut analyzer,
        source,
        source.len(),
        &catalog,
        Some(&runtime),
    )
    .unwrap();
    assert_eq!(result.active, Some(0));
}

#[test]
fn no_signature_outside_known_direct_calls() {
    let catalog = catalog();
    let mut analyzer = PythonAnalyzer::new();
    for marked in [
        "core.std.Trim()|",
        "core.std.Trim|()",
        "# core.std.Trim(|",
        "text = 'core.std.Trim(|'",
        "text = 'core.std.Trim(|",
        "object.core.std.Trim(|",
        "core.std.Unknown(|",
        "core = object()\ncore.std.Trim(|",
        "import another as vs\nvs.core.std.Trim(|",
    ] {
        let source = marked.replace('|', "");
        assert!(
            signature_at(
                &mut analyzer,
                &source,
                marked.find('|').unwrap(),
                &catalog,
                None
            )
            .is_none(),
            "{marked}"
        );
    }
}

#[gpui_kit::test]
fn popup_follows_caret_without_taking_focus(gpui: &mut TestAppContext) {
    use gpui_kit::test::TestWindowExt;
    let (window, view) = gpui.update(|cx| {
        gpui_kit::init(cx);
        cx.set_global(Catalog(catalog()));
        open_window(WindowOptions::default(), cx, |window, cx| {
            let editor = cx.new(|cx| EditorState::new(window, cx).default_value("core.std.Trim"));
            editor.update(cx, |editor, cx| {
                editor.set_selected_range(13..13, cx);
                editor.focus(window, cx);
            });
            cx.new(|cx| ScriptEditor::new(editor, cx))
        })
        .unwrap()
    });
    let check = |gpui: &mut TestAppContext, input: &str, active: Option<&str>| {
        let mut visual = gpui_kit::VisualTestContext::from_window(window, gpui);
        window
            .update(gpui, |_, window, cx| window.input(input, cx))
            .unwrap();
        gpui.run_until_parked();
        window
            .update(gpui, |_, window, cx| {
                window.render_frame(cx);
                window.render_frame(cx);
            })
            .unwrap();
        let panel = visual.debug_bounds("signature-help");
        let panel_visible = panel.is_some();
        window
            .update(gpui, |_, window, cx| {
                assert!(
                    view.read(cx)
                        .editor
                        .read(cx)
                        .focus_handle(cx)
                        .is_focused(window)
                );
                if let Some(panel) = panel {
                    let (caret, _) = view.read(cx).editor.read(cx).cursor_layout().unwrap();
                    assert!(
                        panel.top() >= caret.bottom() || panel.bottom() <= caret.top(),
                        "signature overlaps caret: {panel:?} vs {caret:?}"
                    );
                }
                assert_eq!(
                    panel_visible,
                    active.is_some(),
                    "input={input:?}, cache={:?}, text={}, layout={:?}, bounds={:?}",
                    view.read(cx)
                        .cache
                        .as_ref()
                        .map(|(_, pos, signature)| (pos, signature)),
                    view.read(cx).editor.read(cx).value(),
                    view.read(cx).editor.read(cx).cursor_layout(),
                    view.read(cx).editor.read(cx).input_bounds()
                );
                if let Some(expected) = active {
                    let (_, _, signature) = view.read(cx).cache.as_ref().unwrap();
                    let signature = signature.as_ref().unwrap();
                    assert_eq!(signature.arguments[signature.active.unwrap()], expected);
                    let (label, active) = signature.label();
                    let compact = expected
                        .strip_suffix(" (optional)")
                        .map_or_else(|| expected.to_owned(), |arg| arg.replacen(':', "?:", 1));
                    assert_eq!(&label[active.unwrap()], compact);
                    assert!(label.starts_with("core.std.Trim("));
                    assert!(label.ends_with(')'));
                }
            })
            .unwrap();
        panel.map(|bounds| bounds.origin.x)
    };
    let opening_x = check(gpui, "(", Some("clip: vnode")).unwrap();
    assert_eq!(
        check(gpui, "clip, ", Some("first: int (optional)")),
        Some(opening_x)
    );
    assert_eq!(
        check(gpui, "last=2", Some("last: int (optional)")),
        Some(opening_x)
    );
    check(gpui, ")", None);
}
