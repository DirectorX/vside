use super::{Rope, hover::signature_hover, suggest};

#[test]
fn direct_members_complete_without_touching_surrounding_text() {
    let catalog = [(
        "std".into(),
        [("BlankClip".into(), "width:int:opt".into())].into(),
    )]
    .into();
    let items = |source: &str| {
        let offset = source.find('|').unwrap();
        suggest(&Rope::from_str(&source.replace('|', "")), offset, &catalog)
    };
    assert_eq!(items("core.|")[0].label, "std");
    let filter = &items("é = core.std.Bl|ank()")[0];
    assert_eq!(filter.label, "BlankClip");
    let Some(lsp_types::CompletionTextEdit::Edit(edit)) = &filter.text_edit else {
        panic!("missing edit")
    };
    assert_eq!(edit.range.start.character, 13);
    assert_eq!(edit.range.end.character, 18);
    for source in [
        "# core.std.Bl|",
        "'core.std.Bl|'",
        "'core.std.Bl|",
        "object.core.std.Bl|",
        "écore.std.Bl|",
        "core.other.|",
        "core.std.Bl.foo|",
    ] {
        assert!(items(source).is_empty(), "{source}");
    }
}

#[test]
fn keyword_completion_uses_the_direct_argument_slot() {
    let catalog = [(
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
    .into();
    let items = |marked: &str| {
        let offset = marked.find('|').unwrap();
        suggest(&Rope::from_str(&marked.replace('|', "")), offset, &catalog)
    };
    assert_eq!(items("core.std.Trim(clip, fi|")[0].label, "first");
    assert_eq!(
        items("import vapoursynth as vs\nengine = vs.core\nengine.std.Trim(clip, fi|")[0].label,
        "first"
    );
    assert_eq!(
        items("import vapoursynth as vs\nvs.core.std.Trim(clip, la|")[0].label,
        "last"
    );
    let nested = items("core.std.Trim(core.std.BlankClip(wi|");
    assert_eq!(nested[0].label, "width");
    assert_eq!(nested[0].detail.as_deref(), Some("int (optional)"));
    let labels = items("core.std.Trim(clip, last=3, |)")
        .into_iter()
        .map(|item| item.label)
        .collect::<Vec<_>>();
    assert_eq!(labels, ["first"]);
    assert_eq!(items("core.std.Trim(clip, |, last=3)")[0].label, "first");
    for (marked, insertion) in [
        ("é = core.std.Trim(clip, fi|rst)", "first="),
        ("é = core.std.Trim(clip, fi|rst = 4)", "first"),
    ] {
        let item = &items(marked)[0];
        let Some(lsp_types::CompletionTextEdit::Edit(edit)) = &item.text_edit else {
            panic!("missing keyword edit")
        };
        assert_eq!(edit.new_text, insertion);
        assert_eq!(edit.range.start.character, 24);
        assert_eq!(edit.range.end.character, 29);
    }
    for marked in [
        "core.std.Trim(clip, c|)",
        "core.std.Trim(clip, first=3, fi|",
        "core.std.Trim(clip, first=fi|)",
        "core.std.Trim(clip, 5 + fi|)",
        "core.std.Trim(clip, fi|, 4)",
        "core.std.Trim(clip, fi| + 5",
        "core.std.Trim(clip, f(fi|",
        "core.std.Trim(clip, [fi|",
        "core.std.Trim(clip, 'fi|",
        "core.std.Trim(clip, # fi|",
        "core.std.Trim(*args, fi|)",
        "core.std.Unknown(fi|",
    ] {
        assert!(
            items(marked)
                .iter()
                .all(|item| item.kind != Some(lsp_types::CompletionItemKind::FIELD)),
            "{marked}"
        );
    }
}

#[test]
fn filter_card_summarizes_long_signatures() {
    let summary = super::filter_summary(
        "core.bs.AudioSource",
        "source:data;track:int:opt;threads:int:opt;cachepath:data:opt;",
    );
    assert_eq!(
        summary,
        "`core.bs.AudioSource`\n\n`source`: `data`\n\n3 optional"
    );
    let summary = super::filter_summary("core.test.Filter", "a:int;b:int;c:int;d:int;");
    assert_eq!(
        summary,
        "`core.test.Filter`\n\n`a`: `int`\n\n`b`: `int`\n\n+2 more required"
    );
}

#[test]
fn filter_hover_shows_runtime_argument_types_and_optionality() {
    use lsp_types::{HoverContents, MarkedString};
    let catalog = [(
        "std".into(),
        [(
            "Trim".into(),
            "clip:vnode;first:int:opt;last:int:opt;".into(),
        )]
        .into(),
    )]
    .into();
    let source = Rope::from_str("core.std.Trim(clip)");
    let hover = signature_hover(&source, 10, &catalog, None).unwrap();
    assert_eq!(hover.range.unwrap().start.character, 9);
    assert_eq!(hover.contents, HoverContents::Scalar(MarkedString::String(
        "core.std.Trim(\n    clip: vnode,\n    first: int (optional),\n    last: int (optional)\n)".into()
    )));
    assert!(signature_hover(&Rope::from_str("# core.std.Trim"), 11, &catalog, None).is_none());
    assert!(signature_hover(&source, 6, &catalog, None).is_none());
}

#[test]
fn hover_uses_runtime_returns_and_documentation_for_alias() {
    let catalog = [("std".into(), [("Trim".into(), "clip:vnode;".into())].into())].into();
    let runtime = super::VideoNodeCatalog {
        filter_info: [(
            "core.std.Trim".into(),
            crate::services::vapoursynth::RuntimeFilterInfo {
                returns: "clip:vnode;".into(),
                accepts_video_receiver: true,
                accepts_audio_receiver: false,
                doc: Some("Runtime-supplied documentation".into()),
            },
        )]
        .into(),
        ..Default::default()
    };
    let source = "import vapoursynth as vs\nengine = vs.core\nengine.std.Trim()";
    let hover = signature_hover(
        &Rope::from_str(source),
        source.find("Trim").unwrap(),
        &catalog,
        Some(&runtime),
    )
    .unwrap();
    assert_eq!(hover.contents, lsp_types::HoverContents::Scalar(lsp_types::MarkedString::String(
        "engine.std.Trim(\n    clip: vnode\n)\n\n**Returns:** clip: vnode\n\nRuntime\\-supplied documentation".into()
    )));
}

#[test]
fn script_variables_complete_without_a_runtime_and_stay_in_scope() {
    let items = |marked: &str| {
        let offset = marked.find('|').unwrap();
        suggest(
            &Rope::from_str(&marked.replace('|', "")),
            offset,
            &Default::default(),
        )
    };
    let items_in_scope = items(
        "clip = make()\ndef f():\n    clip_local, second = pair()\n    result = cl|ip_old\nclip_future = make()",
    );
    let names: Vec<_> = items_in_scope
        .iter()
        .filter(|item| item.kind == Some(lsp_types::CompletionItemKind::VARIABLE))
        .map(|item| item.label.as_str())
        .collect();
    assert_eq!(names, ["clip_local", "clip"]);
    let Some(lsp_types::CompletionTextEdit::Edit(edit)) = &items_in_scope[1].text_edit else {
        panic!("missing variable edit")
    };
    assert_eq!(edit.range.start.character, 13);
    assert_eq!(edit.range.end.character, 21);
    assert_eq!(edit.new_text, "clip");
    let outer = items("clip = make()\ndef f():\n    clip_local = make()\ncl|");
    assert_eq!(
        outer
            .iter()
            .filter(|item| item.kind == Some(lsp_types::CompletionItemKind::VARIABLE))
            .count(),
        1
    );
    assert_eq!(outer[0].label, "clip");
    for marked in [
        "clip = 1\n# cl|",
        "clip = 1\n'cl|",
        "clip = 1\nobj.cl|",
        "cl|\nclip = 1",
    ] {
        assert!(
            items(marked)
                .iter()
                .all(|item| item.kind != Some(lsp_types::CompletionItemKind::VARIABLE)),
            "{marked}"
        );
    }
}

#[test]
fn members_complete_only_for_recognized_node_assignments() {
    let nodes = super::VideoNodeCatalog {
        filters: ["core.std.BlankClip".into()].into(),
        members: [("set_output".into(), true), ("width".into(), false)].into(),
        module_members: [("core".into(), false)].into(),
        ..Default::default()
    };
    for (source, labels) in [
        (
            "clip = core.std.BlankClip()\nclip.",
            vec!["set_output", "width"],
        ),
        ("clip = core.std.BlankClip()\nclip.set", vec!["set_output"]),
        ("clip = core.std.BlankClip()\nclip = 123\nclip.", vec![]),
        ("clip = core.std.BlankClip()\n# clip.", vec![]),
        ("other = core.std.BlankClip()\nclip.", vec![]),
        ("import vapoursynth as vs\nvs.", vec!["core"]),
        ("import vapoursynth as video\nvideo.", vec!["core"]),
        ("import vapoursynth\nvapoursynth.", vec!["core"]),
        ("import other as vs\nvs.", vec![]),
        (
            "import vapoursynth as v\nengine = v.core\noriginal = engine.std.BlankClip()\nrenamed = original\nrenamed.",
            vec!["set_output", "width"],
        ),
        (
            "import vapoursynth as v\nrenamed = v.core.std.BlankClip()\nrenamed.",
            vec!["set_output", "width"],
        ),
    ] {
        let items = super::member_items(
            &Rope::from_str(source),
            source.len(),
            &nodes,
            &Default::default(),
        );
        assert_eq!(
            items
                .iter()
                .map(|item| item.label.as_str())
                .collect::<Vec<_>>(),
            labels,
            "{source}"
        );
    }
}

#[gpui_kit::test]
fn completion_popup_inserts_variable_without_catalog(gpui: &mut gpui_kit::TestAppContext) {
    accepts_completion(
        gpui,
        "clip = make()\nresult = c",
        "l",
        "clip = make()\nresult = clip",
        false,
    );
}

#[gpui_kit::test]
fn tab_accepts_open_completion_and_indents_when_closed(gpui: &mut gpui_kit::TestAppContext) {
    use crate::editor::signature::ScriptEditor;
    use gpui_kit::{
        AppContext, WindowOptions, component::input::EditorState, open_window, test::TestWindowExt,
    };
    let (handle, editor) = gpui.update(|cx| {
        gpui_kit::init(cx);
        let mut state = None;
        let (handle, _) = open_window(WindowOptions::default(), cx, |window, cx| {
            let editor = cx.new(|cx| {
                let mut editor = EditorState::new(window, cx);
                editor.lsp_mut().completion_provider =
                    Some(std::rc::Rc::new(super::VapourSynthCompletion::default()));
                editor.focus(window, cx);
                editor
            });
            state = Some(editor.clone());
            cx.new(|cx| ScriptEditor::new(editor, cx))
        })
        .unwrap();
        (handle, state.unwrap())
    });
    handle
        .update(gpui, |_, window, cx| window.press("tab", cx))
        .unwrap();
    gpui.update(|cx| {
        assert!(
            editor.read(cx).value().chars().all(char::is_whitespace)
                && !editor.read(cx).value().is_empty()
        )
    });
    handle
        .update(gpui, |_, window, cx| window.input("d", cx))
        .unwrap();
    handle
        .update(gpui, |_, window, cx| window.input("i", cx))
        .unwrap();
    gpui.run_until_parked();
    handle
        .update(gpui, |_, window, cx| {
            window.render_frame(cx);
            assert!(!window.find_all("completion-menu").is_empty());
            window.press("tab", cx);
        })
        .unwrap();
    gpui.run_until_parked();
    gpui.update(|cx| assert_eq!(editor.read(cx).value().trim(), "dict"));
}

#[gpui_kit::test]
fn import_keyword_offers_installed_vapoursynth(gpui: &mut gpui_kit::TestAppContext) {
    accepts_completion(gpui, "impor", "t", "import vapoursynth", true);
}

#[gpui_kit::test]
fn import_space_offers_installed_vapoursynth(gpui: &mut gpui_kit::TestAppContext) {
    accepts_completion(gpui, "import", " ", "import vapoursynth", true);
}

#[gpui_kit::test]
fn dot_completes_vapoursynth_core_on_assignment_rhs(gpui: &mut gpui_kit::TestAppContext) {
    accepts_completion(
        gpui,
        "import vapoursynth as vs\ncore = vs",
        ".",
        "import vapoursynth as vs\ncore = vs.core",
        true,
    );
}

#[gpui_kit::test]
fn dot_opens_video_node_completion_and_enter_accepts(gpui: &mut gpui_kit::TestAppContext) {
    accepts_completion(
        gpui,
        "clip = core.std.BlankClip()\nclip",
        ".",
        "clip = core.std.BlankClip()\nclip.set_output",
        true,
    );
}

#[gpui_kit::test]
fn completion_popup_inserts_filter(gpui: &mut gpui_kit::TestAppContext) {
    accepts_completion(gpui, "core.std.Bl", "a", "core.std.BlankClip", true);
}

#[gpui_kit::test]
fn completion_popup_inserts_keyword_assignment(gpui: &mut gpui_kit::TestAppContext) {
    accepts_completion(
        gpui,
        "core.std.BlankClip(w",
        "i",
        "core.std.BlankClip(width=",
        true,
    );
}

fn accepts_completion(
    gpui: &mut gpui_kit::TestAppContext,
    source: &str,
    input: &str,
    expected: &str,
    with_catalog: bool,
) {
    use gpui_kit::{
        AppContext, WindowOptions,
        component::input::{Editor, EditorState},
        open_window,
        test::TestWindowExt,
    };
    use std::rc::Rc;
    let (handle, editor) = gpui.update(|cx| {
        gpui_kit::init(cx);
        if with_catalog {
            cx.set_global(super::VideoNodeCatalog {
                filters: ["core.std.BlankClip".into()].into(),
                members: [("set_output".into(), true)].into(),
                module_members: [("core".into(), false)].into(),
                ..Default::default()
            });
            cx.set_global(super::Catalog(
                [(
                    "std".into(),
                    [("BlankClip".into(), "width:int:opt".into())].into(),
                )]
                .into(),
            ));
        }
        open_window(WindowOptions::default(), cx, |window, cx| {
            let editor = cx.new(|cx| {
                let mut editor = EditorState::new(window, cx).default_value(source);
                editor.lsp_mut().completion_provider =
                    Some(Rc::new(super::VapourSynthCompletion::default()));
                editor
            });
            cx.new(|_| CompletionTestEditor(editor))
        })
        .map(|(h, view)| (h, view.read(cx).0.clone()))
        .unwrap()
    });
    handle
        .update(gpui, |_, window, cx| {
            editor.update(cx, |editor, cx| {
                editor.set_selected_range(source.len()..source.len(), cx);
                editor.focus(window, cx);
            });
            window.input(input, cx);
        })
        .unwrap();
    gpui.run_until_parked();
    handle
        .update(gpui, |_, window, cx| {
            window.render_frame(cx);
            assert!(!window.find_all("completion-menu").is_empty());
            window.press("enter", cx);
        })
        .unwrap();
    gpui.run_until_parked();
    gpui.update(|cx| assert_eq!(editor.read(cx).value().as_ref(), expected));

    struct CompletionTestEditor(gpui_kit::Entity<EditorState>);
    impl gpui_kit::Render for CompletionTestEditor {
        fn render(
            &mut self,
            _: &mut gpui_kit::Window,
            _: &mut gpui_kit::Context<Self>,
        ) -> impl gpui_kit::IntoElement {
            Editor::new(&self.0)
        }
    }
}

#[gpui_kit::test]
fn preview_facts_supply_local_plugins_and_do_not_survive_unrelated_edits(
    gpui: &mut gpui_kit::TestAppContext,
) {
    use std::sync::Arc;
    let provider = super::VapourSynthCompletion::default();
    let source = "clip = make_clip()\nclip.set_output()\n";
    provider.learn(crate::preview::PreviewCompletionReady {
        snapshot: Arc::new(crate::services::vapoursynth::ScriptSnapshot {
            path: "/example.vpy".into(),
            source: source.into(),
        }),
        facts: Arc::new(crate::services::vapoursynth::PreviewCompletionFacts {
            bindings: [("clip".into(), "VideoNode".into())].into(),
            plugins: [(
                "local".into(),
                [(
                    "Transform".into(),
                    ("clip:vnode;".into(), "clip:vnode;".into()),
                )]
                .into(),
            )]
            .into(),
        }),
    });
    gpui.update(|cx| {
        cx.set_global(super::VideoNodeCatalog {
            members: [("width".into(), false)].into(),
            ..Default::default()
        });
        for (suffix, expected) in [
            ("clip.", "width"),
            ("core.local.", "Transform"),
            ("clip.local.", "Transform"),
        ] {
            let text = Rope::from_str(&format!("{source}{suffix}"));
            let (catalog, runtime) = provider.context(cx, &text, text.len());
            let items =
                super::member_items(&text, text.len(), runtime.as_deref().unwrap(), &catalog);
            assert!(items.iter().any(|item| item.label == expected));
        }
        let edited = Rope::from_str("clip = 4\nclip.set_output()\nclip.");
        let (catalog, runtime) = provider.context(cx, &edited, edited.len());
        assert!(catalog.is_empty());
        assert!(runtime.unwrap().observed.is_empty());
    });
}

#[test]
#[ignore = "requires installed VapourSynth/VSScript"]
fn installed_catalog_contains_std_blank_clip() {
    let (catalog, nodes) = super::discover_filters().unwrap();
    assert!(catalog["std"]["BlankClip"].contains("width:int"));
    assert!(nodes.filters.contains("core.std.BlankClip"));
    let source = "vid_alpha = core.std.BlankClip()\nvid_number = 1\nclip = core.std.BlankClip()\nclip.set_output(alpha=vid)";
    let text = Rope::from_str(source);
    let offset = source.len() - 1;
    let mut items = super::suggest_with_runtime(&text, offset, &catalog, Some(&nodes));
    assert_eq!(items[0].label, "vid_number");
    super::rank_argument_matches(&mut items, &text, offset, &catalog, &nodes);
    assert_eq!(items[0].label, "vid_alpha");
    assert_eq!(items[1].label, "vid_number");
    let source = "import vapoursynth as vs\nvs.core.resize.Bicubic(format=vs.R)";
    let text = Rope::from_str(source);
    let offset = source.len() - 1;
    let mut items = super::member_items(&text, offset, &nodes, &catalog);
    items.sort_by_key(|item| item.label.starts_with("RGB"));
    assert!(!items[0].label.starts_with("RGB"));
    super::rank_argument_matches(&mut items, &text, offset, &catalog, &nodes);
    assert!(items[0].label.starts_with("RGB"));
    for (args, expected) in [
        ("al", vec!["alpha", "alt_output"]),
        ("1, ", vec!["alpha", "alt_output"]),
        ("index=1, al", vec!["alpha", "alt_output"]),
    ] {
        let source = format!("clip = core.std.BlankClip()\nclip.set_output({args})");
        let items = super::suggest_with_runtime(
            &Rope::from_str(&source),
            source.len() - 1,
            &catalog,
            Some(&nodes),
        );
        let labels: Vec<_> = items
            .iter()
            .filter(|item| item.kind == Some(lsp_types::CompletionItemKind::FIELD))
            .map(|item| item.label.as_str())
            .collect();
        assert_eq!(labels, expected, "{source}");
    }
    assert!(
        nodes.filter_info["core.std.BlankClip"]
            .returns
            .contains(":vnode")
    );
    assert_eq!(nodes.members.get("set_output"), Some(&true));
    assert_eq!(nodes.members.get("width"), Some(&false));
    for (probe, expected) in [
        ("vs.", "core"),
        ("vs.ColorFamily.R", "RGB"),
        ("vs.PresetVideoFormat.YUV420P1", "YUV420P10"),
        ("renamed.format.bits", "bits_per_sample"),
        ("renamed.get_frame(0).pr", "props"),
        ("renamed.get_frame(0).format.num_", "num_planes"),
        ("renamed.get_frame(0).props.ge", "get"),
        ("frame = renamed.get_frame(0)\nframe.copy().fo", "format"),
        ("with renamed.get_frame(0) as frame:\n    frame.pr", "props"),
        (
            "fmt = engine.query_video_format(vs.RGB, vs.INTEGER, 8)\nfmt.re",
            "replace",
        ),
        (
            "audio = engine.std.BlankAudio()\naudio.get_frame(0).num_",
            "num_channels",
        ),
        ("vs.get_out", "get_outputs"),
        ("engine.query_video_f", "query_video_format"),
        ("core = vs.", "core"),
        ("vs.core.std.Bl", "BlankClip"),
        ("engine.std.Bl", "BlankClip"),
        ("renamed.", "set_output"),
        ("renamed.st", "std"),
        ("renamed.std.Tr", "Trim"),
        ("renamed.std.Trim(first=1).", "set_output"),
        ("renamed[1:].std.Tr", "Trim"),
        ("engine.std.BlankClip().", "set_output"),
    ] {
        let source = format!(
            "import vapoursynth as vs\nengine = vs.core\nrenamed = engine.std.BlankClip()\n{probe}"
        );
        let items = super::member_items(&Rope::from_str(&source), source.len(), &nodes, &catalog);
        assert!(items.iter().any(|item| item.label == expected), "{source}");
    }
    let source = "from vapoursynth import core as engine\nengine.std.Bl";
    let items = super::member_items(&Rope::from_str(source), source.len(), &nodes, &catalog);
    assert!(items.iter().any(|item| item.label == "BlankClip"));
    let source = "core = object()\ncore.std.Bl";
    assert!(
        super::member_items(&Rope::from_str(source), source.len(), &nodes, &catalog).is_empty()
    );
    let source = "clip = core.std.BlankClip()\nclip.std.Trim(fi";
    let items = super::suggest_with_runtime(
        &Rope::from_str(source),
        source.len(),
        &catalog,
        Some(&nodes),
    );
    assert!(items.iter().any(|item| item.label == "first"));
    let source = "clip = core.std.BlankClip()\nclip.std.Trim( ";
    let items = super::suggest_with_runtime(
        &Rope::from_str(source),
        source.len(),
        &catalog,
        Some(&nodes),
    );
    assert!(items.iter().any(|item| item.label == "first"));
    assert!(!items.iter().any(|item| item.label == "clip"));
    let item = lsp_types::CompletionItem {
        label: "set_output".into(),
        ..Default::default()
    };
    assert!(super::highlight_prefix("renamed.", &item).is_empty());
    let ranges = super::highlight_prefix("renamed.set", &item);
    assert_eq!(ranges.len(), 1);
    assert_eq!(ranges[0], 0..3);
}
