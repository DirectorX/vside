use super::{
    completion::{
        Catalog, VapourSynthCompletion, bound_filter, filter_path, method_path,
        signature_parameters, without_receiver,
    },
    python::PythonAnalyzer,
};
use crate::services::vapoursynth::{FilterCatalog, MethodParameter, VideoNodeCatalog};
use gpui_kit::{
    base::{Popup, input::Rope},
    component::{
        ActiveTheme, ThemeStyled,
        input::{Editor, EditorState, Enter, IndentInline},
    },
    prelude::FluentBuilder,
    *,
};
use tree_sitter::{Node, Tree};

#[cfg(test)]
mod tests;

#[derive(Debug)]
struct Signature {
    opening: usize,
    name: String,
    arguments: Vec<String>,
    active: Option<usize>,
    hint: Option<ArgumentHint>,
}

impl Signature {
    fn label(&self) -> (String, Option<std::ops::Range<usize>>) {
        let mut label = format!("{}(", self.name);
        let mut active = None;
        for (index, argument) in self.arguments.iter().enumerate() {
            if index != 0 {
                label.push_str(", ");
            }
            let start = label.len();
            if let Some(optional) = argument.strip_suffix(" (optional)")
                && let Some((name, kind)) = optional.split_once(": ")
            {
                label.push_str(name);
                label.push_str("?: ");
                label.push_str(kind);
            } else {
                label.push_str(argument);
            }
            if self.active == Some(index) {
                active = Some(start..label.len());
            }
        }
        label.push(')');
        (label, active)
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) enum ArgumentHint {
    VideoNode,
    AudioNode,
    VideoFormat,
}

pub(super) fn argument_hint(
    source: &str,
    caret: usize,
    catalog: &FilterCatalog,
    runtime: &VideoNodeCatalog,
) -> Option<ArgumentHint> {
    signature_at(
        &mut PythonAnalyzer::new(),
        source,
        caret,
        catalog,
        Some(runtime),
    )?
    .hint
}

fn signature_at(
    analyzer: &mut PythonAnalyzer,
    source: &str,
    caret: usize,
    catalog: &FilterCatalog,
    runtime: Option<&VideoNodeCatalog>,
) -> Option<Signature> {
    with_call(analyzer, source, caret, catalog, runtime, call_signature)
}

#[derive(Clone, Copy)]
pub(super) enum CallParameters<'a> {
    Filter(&'a str),
    Method(&'a [MethodParameter]),
}

pub(super) struct Parameter<'a> {
    pub name: &'a str,
    pub detail: String,
    pub label: String,
    pub positional: bool,
    pub keyword: bool,
}

impl CallParameters<'_> {
    pub(super) fn parameters(&self) -> Vec<Parameter<'_>> {
        match self {
            Self::Filter(raw) => signature_parameters(raw)
                .map(|(name, detail)| Parameter {
                    name,
                    label: format!("{name}: {detail}"),
                    detail,
                    positional: true,
                    keyword: true,
                })
                .collect(),
            Self::Method(params) => params
                .iter()
                .map(|(name, kind, default)| {
                    let prefix = match kind.as_str() {
                        "VAR_POSITIONAL" => "*",
                        "VAR_KEYWORD" => "**",
                        _ => "",
                    };
                    let label = default.as_ref().map_or_else(
                        || format!("{prefix}{name}"),
                        |default| format!("{prefix}{name}={default}"),
                    );
                    Parameter {
                        name,
                        label,
                        detail: default
                            .as_ref()
                            .map_or_else(String::new, |value| format!("Default: {value}")),
                        positional: matches!(
                            kind.as_str(),
                            "POSITIONAL_ONLY" | "POSITIONAL_OR_KEYWORD"
                        ),
                        keyword: matches!(kind.as_str(), "POSITIONAL_OR_KEYWORD" | "KEYWORD_ONLY"),
                    }
                })
                .collect(),
        }
    }
}

type CallMapper<T> = fn(&str, CallParameters<'_>, Node<'_>, &str, usize) -> T;

pub(super) fn with_call<T>(
    analyzer: &mut PythonAnalyzer,
    source: &str,
    caret: usize,
    catalog: &FilterCatalog,
    runtime: Option<&VideoNodeCatalog>,
    map: CallMapper<T>,
) -> Option<T> {
    let prefix = source.get(..caret)?;
    if (catalog.is_empty() && runtime.is_none())
        || !prefix.contains('(')
        || source.len() > 256 * 1024
    {
        return None;
    }
    let tree = analyzer.parse(source)?;
    let original = find_call(&tree, source, caret, catalog, runtime, map);
    if !tree.root_node().has_error() {
        return original.map(|(_, signature)| signature);
    }
    // Recover argument-list nodes even when the user hasn't typed the closing
    // delimiters yet. Never apply the repair to the editor buffer.
    let repaired = repair_prefix(analyzer, prefix).and_then(|(repaired, offset)| {
        let tree = analyzer.parse(&repaired)?;
        find_call(&tree, &repaired, offset, catalog, runtime, map)
    });
    match (original, repaired) {
        (Some((start, _)), Some((other, repair))) if other > start => Some(repair),
        (Some((_, signature)), _) | (None, Some((_, signature))) => Some(signature),
        _ => None,
    }
}

fn repair_prefix(analyzer: &mut PythonAnalyzer, prefix: &str) -> Option<(String, usize)> {
    let tree = analyzer.parse(prefix)?;
    let mut nodes = vec![tree.root_node()];
    let mut closers = Vec::new();
    let mut end = prefix.len();
    let mut unfinished_string = false;
    while let Some(node) = nodes.pop() {
        match node.kind() {
            "string" | "comment" => continue,
            "string_start" => {
                let quote = &prefix[node.byte_range()];
                if quote.ends_with("\"\"\"")
                    || quote.ends_with("'''")
                    || !prefix[node.end_byte()..].contains('\n')
                {
                    end = node.start_byte();
                    unfinished_string = true;
                    break;
                }
            }
            "(" => closers.push(')'),
            "[" => closers.push(']'),
            "{" => closers.push('}'),
            ")" | "]" | "}"
                if !node.is_missing() && closers.last().copied() == node.kind().chars().next() =>
            {
                closers.pop();
            }
            _ => {}
        }
        let mut cursor = node.walk();
        let start = nodes.len();
        nodes.extend(node.children(&mut cursor));
        nodes[start..].reverse();
    }
    if !closers.contains(&')') {
        return None;
    }
    let mut repaired = prefix[..end].to_owned();
    if unfinished_string || repaired.trim_end().ends_with('=') {
        repaired.push_str("__vside_argument");
    }
    // A newline keeps synthesized delimiters out of a trailing comment.
    repaired.push('\n');
    repaired.extend(closers.into_iter().rev());
    Some((repaired, end))
}

fn find_call<T>(
    tree: &Tree,
    source: &str,
    caret: usize,
    catalog: &FilterCatalog,
    runtime: Option<&VideoNodeCatalog>,
    map: CallMapper<T>,
) -> Option<(usize, T)> {
    let mut nodes = vec![tree.root_node()];
    let mut best = None;
    while let Some(node) = nodes.pop() {
        if !(node.start_byte()..=node.end_byte()).contains(&caret) {
            continue;
        }
        if node.kind() == "call"
            && let Some(args) = node.child_by_field_name("arguments")
            && args.kind() == "argument_list"
            && args.start_byte() < caret
            && caret < args.end_byte()
            && let Some(function) = node.child_by_field_name("function")
            && let Some(parameters) =
                call_parameters(source, tree.root_node(), function, catalog, runtime)
        {
            best = Some((
                args.start_byte(),
                map(
                    &source[function.byte_range()],
                    parameters,
                    args,
                    source,
                    caret,
                ),
            ));
        }
        let mut cursor = node.walk();
        nodes.extend(node.named_children(&mut cursor));
    }
    best
}

fn call_parameters<'a>(
    source: &str,
    root: Node<'_>,
    function: Node<'_>,
    catalog: &'a FilterCatalog,
    runtime: Option<&'a VideoNodeCatalog>,
) -> Option<CallParameters<'a>> {
    let name = &source[function.byte_range()];
    if let Some((ns, filter)) = filter_path(name, source, root, function) {
        return Some(CallParameters::Filter(catalog.get(ns)?.get(filter)?));
    }
    let runtime = runtime?;
    if let Some((ns, filter, receiver)) = bound_filter(function, source, root, runtime) {
        return Some(CallParameters::Filter(without_receiver(
            catalog.get(ns)?.get(filter)?,
            receiver,
        )?));
    }
    Some(CallParameters::Method(method_path(
        name, source, root, function, runtime,
    )?))
}

fn call_signature(
    name: &str,
    spec: CallParameters<'_>,
    args: Node<'_>,
    source: &str,
    caret: usize,
) -> Signature {
    // Commas inside child expressions, strings, comments, and nested calls
    // never count as separators in this argument list.
    let mut cursor = args.walk();
    let mut position = Some(0);
    let mut current = None;
    for child in args.children(&mut cursor) {
        if child.start_byte() > caret {
            break;
        }
        match child.kind() {
            "," if child.end_byte() <= caret => {
                position = match current.map(|arg: Node<'_>| arg.kind()) {
                    Some("keyword_argument" | "dictionary_splat" | "list_splat") => None,
                    _ => position.map(|index| index + 1),
                };
                current = None;
            }
            "comment" => {}
            _ if child.is_named() => current = Some(child),
            _ => {}
        }
    }
    let parameters = spec.parameters();
    let active = match current.map(|arg| arg.kind()) {
        Some("keyword_argument") => current
            .and_then(|arg| arg.child_by_field_name("name"))
            .and_then(|name| {
                let name = &source[name.byte_range()];
                parameters
                    .iter()
                    .position(|arg| arg.keyword && arg.name == name)
            }),
        Some("dictionary_splat" | "list_splat") => None,
        _ => position.and_then(|index| {
            parameters
                .iter()
                .enumerate()
                .filter(|(_, arg)| arg.positional)
                .nth(index)
                .map(|(index, _)| index)
        }),
    };
    let hint = active.and_then(|index| {
        let arg = &parameters[index];
        let kind = arg.detail.split_whitespace().next().unwrap_or_default();
        match (spec, arg.name, kind) {
            (CallParameters::Filter(_), _, "vnode" | "vnode[]") => Some(ArgumentHint::VideoNode),
            (CallParameters::Filter(_), _, "anode" | "anode[]") => Some(ArgumentHint::AudioNode),
            // The core resize API's `format` takes a preset VideoFormat ID.
            (CallParameters::Filter(_), "format", "int")
                if name.rsplit('.').nth(1) == Some("resize") =>
            {
                Some(ArgumentHint::VideoFormat)
            }
            (CallParameters::Method(_), "alpha", _) if name.ends_with(".set_output") => {
                Some(ArgumentHint::VideoNode)
            }
            _ => None,
        }
    });
    Signature {
        opening: args.start_byte(),
        name: name.to_owned(),
        arguments: parameters.into_iter().map(|arg| arg.label).collect(),
        active,
        hint,
    }
}

pub(super) struct ScriptEditor {
    completion: std::rc::Rc<VapourSynthCompletion>,
    editor: Entity<EditorState>,
    analyzer: PythonAnalyzer,
    cache: Option<(Rope, usize, Option<Signature>)>,
    _observers: [Subscription; 4],
}

impl ScriptEditor {
    #[cfg(test)]
    pub(super) fn new(editor: Entity<EditorState>, cx: &mut Context<Self>) -> Self {
        Self::with_completion(editor, Default::default(), cx)
    }

    pub(super) fn learn_preview(
        &mut self,
        event: crate::preview::PreviewCompletionReady,
        cx: &mut Context<Self>,
    ) {
        self.completion.learn(event);
        self.cache = None;
        cx.notify();
    }

    pub(super) fn forget_moved_source(&mut self, path: &std::path::Path, cx: &mut Context<Self>) {
        if self.completion.forget_moved_source(path) {
            self.cache = None;
            cx.notify();
        }
    }

    pub(super) fn with_completion(
        editor: Entity<EditorState>,
        completion: std::rc::Rc<VapourSynthCompletion>,
        cx: &mut Context<Self>,
    ) -> Self {
        let editor_observer = cx.observe(&editor, |_, _, cx| cx.notify());
        let catalog_observer = cx.observe_global::<Catalog>(|this, cx| {
            this.cache = None;
            cx.notify();
        });
        Self {
            editor,
            completion,
            analyzer: PythonAnalyzer::new(),
            cache: None,
            _observers: [
                editor_observer,
                catalog_observer,
                cx.observe_global::<crate::settings::Preferences>(|_, cx| cx.notify()),
                cx.observe_global::<crate::settings::EditorZoom>(|_, cx| cx.notify()),
            ],
        }
    }
}

impl Render for ScriptEditor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let editor = self.editor.read(cx);
        let bounds = editor.cursor_layout().map(|(bounds, _)| bounds);
        let mut origin = bounds.map_or(point(px(0.), px(0.)), |bounds| {
            bounds.origin - editor.input_bounds().origin
        });
        let mut panel = None;
        if editor.focus_handle(cx).is_focused(window)
            && !editor.completion_menu_state().open
            && !editor.code_action_menu_state().open
            && editor.hover_popover().is_none()
            && editor.diagnostic_popover().is_none()
            && bounds.is_some_and(|bounds| editor.input_bounds().contains(&bounds.origin))
        {
            let caret = editor.cursor();
            let text = editor.text();
            if self
                .cache
                .as_ref()
                .is_none_or(|(cached, at, _)| *at != caret || cached != text)
            {
                let signature = if text.len() <= 256 * 1024 {
                    let (catalog, runtime) = self.completion.context(cx, text, caret);
                    signature_at(
                        &mut self.analyzer,
                        &text.to_string(),
                        caret,
                        &catalog,
                        runtime.as_deref(),
                    )
                } else {
                    None
                };
                self.cache = Some((text.clone(), caret, signature));
            }
            if let Some(signature) = self.cache.as_ref().and_then(|(_, _, s)| s.as_ref()) {
                // Hold horizontal placement at the opening parenthesis. Keep
                // vertical placement with the caret for multiline calls.
                if let Some(anchor) =
                    editor.range_to_bounds(&(signature.opening..signature.opening + 1))
                    && editor.input_bounds().contains(&anchor.origin)
                {
                    origin.x = anchor.origin.x - editor.input_bounds().origin.x;
                }
                let (label, active) = signature.label();
                let theme = cx.theme();
                let emphasized = HighlightStyle {
                    color: Some(theme.popover_foreground),
                    font_weight: Some(FontWeight::SEMIBOLD),
                    ..Default::default()
                };
                let mut highlights = Vec::with_capacity(2);
                if let Some(dot) = signature.name.rfind('.') {
                    highlights.push((dot + 1..signature.name.len(), emphasized));
                }
                if let Some(range) = active {
                    highlights.push((
                        range,
                        HighlightStyle {
                            background_color: Some(theme.accent),
                            color: Some(theme.accent_foreground),
                            ..emphasized
                        },
                    ));
                }
                let viewport = window.viewport_size();
                let width = (viewport.width - px(24.)).clamp(px(96.), px(480.));
                let rightmost_anchor =
                    viewport.width - width - px(12.) - editor.input_bounds().origin.x;
                origin.x = origin.x.min(rightmost_anchor.max(px(0.)));
                let content = div()
                    .id("signature-help")
                    .debug_selector(|| "signature-help".into())
                    .popover_style(cx)
                    .px_2()
                    .py_1p5()
                    .max_w(width)
                    .max_h((viewport.height * 0.33).clamp(px(84.), px(180.)))
                    .overflow_y_scroll()
                    .font_family(theme.mono_font_family.clone())
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child(StyledText::new(label).with_highlights(highlights));
                panel = Some(content);
            }
        }
        // Mount the trigger even while closed so GPUI can measure its anchor.
        let mut popup = Popup::new(
            "signature-anchor",
            div()
                .w(px(1.))
                .h(bounds.map_or(px(0.), |bounds| bounds.size.height)),
        )
        .anchor(if bounds.is_some_and(|bounds| bounds.origin.y > px(200.)) {
            gpui_kit::Anchor::BottomLeft
        } else {
            gpui_kit::Anchor::TopLeft
        })
        .offset(px(8.))
        .absolute()
        .left(origin.x)
        .top(origin.y);
        if let Some(panel) = panel {
            popup = popup.content(panel);
        }
        let editor = self.editor.clone();
        div()
            .relative()
            .size_full()
            .capture_action(move |_: &IndentInline, window, cx| {
                let state = editor.read(cx);
                if state.focus_handle(cx).is_focused(window) && state.completion_menu_state().open {
                    cx.stop_propagation();
                    window.dispatch_action(
                        Box::new(Enter {
                            secondary: false,
                            shift: false,
                        }),
                        cx,
                    );
                    cx.stop_propagation();
                }
            })
            .child(
                Editor::new(&self.editor)
                    .bordered(false)
                    .size_full()
                    .when_some(
                        crate::settings::custom_editor_foreground(cx),
                        |editor, color| editor.text_color(color),
                    )
                    .text_size(px(f32::from(crate::settings::EditorZoom::font_size(cx)))),
            )
            .child(popup)
    }
}
