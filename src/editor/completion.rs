use super::{
    python::{PythonAnalyzer, completion_node},
    signature::{ArgumentHint, CallParameters, argument_hint, with_call},
};
use crate::services::vapoursynth::{
    FilterCatalog, RuntimeFilterInfo, VideoNodeCatalog, discover_filters,
};
use gpui_kit::{
    App, Global, Task, Window,
    base::input::{CompletionProvider, HoverProvider, Rope, RopeExt},
};
use lsp_types::{
    CompletionContext, CompletionItem, CompletionItemKind, CompletionResponse, CompletionTextEdit,
    Documentation, Hover, HoverContents, MarkedString, Range, TextEdit,
};
use std::{borrow::Cow, cell::RefCell, collections::HashSet};
use tree_sitter::Node;

mod builtins;

pub(super) struct Catalog(pub(super) FilterCatalog);
impl Global for VideoNodeCatalog {}
impl Global for Catalog {}

pub(super) fn init(cx: &mut App) {
    let probe = cx.background_executor().spawn(async { discover_filters() });
    cx.spawn(async move |cx| {
        if let Ok((catalog, video_nodes)) = probe.await {
            cx.update(|cx| {
                cx.set_global(video_nodes);
                cx.set_global(Catalog(catalog));
            });
        }
    })
    .detach();
}

#[derive(Default)]
pub(super) struct VapourSynthCompletion {
    preview: RefCell<Option<crate::preview::PreviewCompletionReady>>,
    diagnostic_ranges: RefCell<Vec<std::ops::Range<usize>>>,
}

impl VapourSynthCompletion {
    pub(super) fn set_diagnostic_ranges(&self, ranges: Vec<std::ops::Range<usize>>) {
        self.diagnostic_ranges.replace(ranges);
    }

    pub(super) fn learn(&self, event: crate::preview::PreviewCompletionReady) {
        self.preview.replace(Some(event));
    }

    pub(super) fn forget_moved_source(&self, path: &std::path::Path) -> bool {
        let mut preview = self.preview.borrow_mut();
        if preview
            .as_ref()
            .is_some_and(|event| event.snapshot.path != path)
        {
            *preview = None;
            true
        } else {
            false
        }
    }

    pub(super) fn context<'a>(
        &self,
        cx: &'a App,
        text: &Rope,
        offset: usize,
    ) -> (Cow<'a, FilterCatalog>, Option<Cow<'a, VideoNodeCatalog>>) {
        let catalog = cx.try_global::<Catalog>().map_or_else(
            || Cow::Owned(FilterCatalog::new()),
            |catalog| Cow::Borrowed(&catalog.0),
        );
        let runtime = cx.try_global::<VideoNodeCatalog>();
        let preview = self.preview.borrow();
        let Some(event) = preview
            .as_ref()
            .filter(|event| compatible_with_preview(text, offset, &event.snapshot.source))
        else {
            return (catalog, runtime.map(Cow::Borrowed));
        };
        let mut runtime = runtime.cloned().unwrap_or_default();
        runtime.observed.clone_from(&event.facts.bindings);
        let mut catalog = catalog.into_owned();
        for (namespace, filters) in &event.facts.plugins {
            let signatures = catalog.entry(namespace.clone()).or_default();
            for (filter, (raw, returns)) in filters {
                signatures.insert(filter.clone(), raw.clone());
                let key = format!("core.{namespace}.{filter}");
                if let Some((_, kind, _)) = raw_parameters(returns).next()
                    && kind == "vnode"
                    && !returns.trim_end_matches(';').contains(';')
                {
                    runtime.filters.insert(key.clone());
                } else {
                    runtime.filters.remove(&key);
                }
                let doc = runtime
                    .filter_info
                    .get(&key)
                    .and_then(|info| info.doc.clone());
                let kind = raw_parameters(raw).next().map(|(_, kind, _)| kind);
                runtime.filter_info.insert(
                    key,
                    RuntimeFilterInfo {
                        returns: returns.clone(),
                        doc,
                        accepts_video_receiver: matches!(kind, Some("vnode" | "vnode[]")),
                        accepts_audio_receiver: matches!(kind, Some("anode" | "anode[]")),
                    },
                );
            }
        }
        (Cow::Owned(catalog), Some(Cow::Owned(runtime)))
    }
}

fn compatible_with_preview(text: &Rope, offset: usize, old: &str) -> bool {
    if offset > text.len() || !text.is_char_boundary(offset) || text.len() > 256 * 1024 {
        return false;
    }
    let current = text.to_string();
    if current == old {
        return true;
    }
    let start = current[..offset].rfind('\n').map_or(0, |i| i + 1);
    let end = current[offset..]
        .find('\n')
        .map_or(current.len(), |i| offset + i);
    let prefix = &current[..start];
    let suffix = &current[end..];
    // Only reuse learned facts while typing on a formerly blank line, or on
    // a new line appended to the exact evaluated source. Other edits require
    // a new explicit Preview run.
    if let Some(line) = old
        .strip_prefix(prefix)
        .and_then(|rest| rest.strip_suffix(suffix))
    {
        return !line.contains('\n') && line.trim().is_empty();
    }
    suffix.is_empty() && prefix.strip_suffix('\n') == Some(old)
}

impl CompletionProvider for VapourSynthCompletion {
    fn completions(
        &self,
        text: &Rope,
        offset: usize,
        _: CompletionContext,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<anyhow::Result<CompletionResponse>> {
        let (catalog, runtime) = self.context(cx, text, offset);
        let runtime = runtime.as_deref();
        let mut items = import_items(text, offset, cx.try_global::<VideoNodeCatalog>().is_some());
        if items.is_empty()
            && let Some(nodes) = runtime
        {
            items = member_items(text, offset, nodes, &catalog);
        }
        if items.is_empty() {
            items = suggest_with_runtime(text, offset, &catalog, runtime);
        }
        if items.is_empty() {
            items = builtins::member_items(text, offset);
        }
        if let Some(runtime) = runtime {
            rank_argument_matches(&mut items, text, offset, &catalog, runtime);
        }
        Task::ready(Ok(CompletionResponse::Array(items)))
    }

    fn is_completion_trigger(&self, _: usize, text: &str, _: &mut App) -> bool {
        text.len() == 1
            && text
                .bytes()
                .all(|b| matches!(b, b'.' | b' ') || identifier_byte(b))
    }
}

fn rank_argument_matches(
    items: &mut [CompletionItem],
    text: &Rope,
    offset: usize,
    catalog: &FilterCatalog,
    runtime: &VideoNodeCatalog,
) {
    if items.len() < 2
        || offset > text.len()
        || !text.is_char_boundary(offset)
        || text.len() > 256 * 1024
    {
        return;
    }
    let source = text.to_string();
    let Some(hint) = argument_hint(&source, offset, catalog, runtime) else {
        return;
    };
    match hint {
        ArgumentHint::VideoFormat => {
            let Some(presets) = runtime
                .objects
                .iter()
                .find(|object| object.name == "PresetVideoFormat")
            else {
                return;
            };
            items.sort_by_key(|item| !presets.members.contains_key(&item.label));
        }
        ArgumentHint::VideoNode | ArgumentHint::AudioNode => {
            let Some(tree) = PythonAnalyzer::new().parse(&source) else {
                return;
            };
            let Some(caret) = completion_node(&tree, &source, offset) else {
                return;
            };
            let start = member_start(text, offset);
            items.sort_by_cached_key(|item| {
                if item.kind != Some(CompletionItemKind::VARIABLE) {
                    return true;
                }
                let ty = receiver_type(
                    &item.label,
                    &source,
                    tree.root_node(),
                    caret,
                    start,
                    runtime,
                    32,
                );
                !matches!(
                    (hint, ty),
                    (ArgumentHint::VideoNode, Some(Receiver::VideoNode))
                        | (ArgumentHint::AudioNode, Some(Receiver::AudioNode))
                )
            });
        }
    }
}

fn import_items(text: &Rope, offset: usize, runtime_available: bool) -> Vec<CompletionItem> {
    if offset > text.len() || !text.is_char_boundary(offset) || text.len() > 256 * 1024 {
        return Vec::new();
    }
    let point = text.offset_to_point(offset);
    let line = text.slice(offset - point.column..offset).to_string();
    let line = line.trim_start_matches([' ', '\t']);
    let (label, insertion, kind, replace) =
        if !line.is_empty() && line != "import" && "import".starts_with(line) {
            ("import", "import ", CompletionItemKind::KEYWORD, line.len())
        } else if runtime_available
            && line == "import"
            && text
                .slice_line(point.row)
                .slice(point.column..)
                .chars()
                .find(|ch| !ch.is_whitespace())
                .is_none_or(|ch| ch == '#')
        {
            (
                "vapoursynth",
                "import vapoursynth",
                CompletionItemKind::MODULE,
                line.len(),
            )
        } else if let Some(prefix) = line.strip_prefix("import ")
            && runtime_available
            && "vapoursynth".starts_with(prefix)
            && prefix != "vapoursynth"
        {
            (
                "vapoursynth",
                "vapoursynth",
                CompletionItemKind::MODULE,
                prefix.len(),
            )
        } else {
            return Vec::new();
        };
    if !PythonAnalyzer::new().allows_completion(&text.to_string(), offset) {
        return Vec::new();
    }
    vec![CompletionItem {
        label: label.into(),
        kind: Some(kind),
        text_edit: Some(CompletionTextEdit::Edit(TextEdit::new(
            replacement_range(text, offset - replace, offset),
            insertion.into(),
        ))),
        ..CompletionItem::default()
    }]
}

pub(super) fn highlight_prefix(query: &str, item: &CompletionItem) -> Vec<std::ops::Range<usize>> {
    let prefix = query.rsplit('.').next().unwrap_or_default();
    if prefix.is_empty() || !item.label.starts_with(prefix) {
        Vec::new()
    } else {
        std::iter::once(0..prefix.len()).collect()
    }
}

fn identifier_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn member_char(c: char) -> bool {
    c == '.' || c.is_alphanumeric() || c == '_' || (!c.is_ascii() && !c.is_whitespace())
}

fn member_start(text: &Rope, offset: usize) -> usize {
    let mut chars = text.chars_at(offset);
    let mut start = offset;
    while let Some(c) = chars.prev().filter(|&c| member_char(c)) {
        start -= c.len_utf8();
    }
    start
}

#[cfg(test)]
fn suggest(text: &Rope, offset: usize, catalog: &FilterCatalog) -> Vec<CompletionItem> {
    suggest_with_runtime(text, offset, catalog, None)
}

fn suggest_with_runtime(
    text: &Rope,
    offset: usize,
    catalog: &FilterCatalog,
    runtime: Option<&VideoNodeCatalog>,
) -> Vec<CompletionItem> {
    if offset > text.len() || !text.is_char_boundary(offset) || text.len() > 256 * 1024 {
        return Vec::new();
    }
    let start = member_start(text, offset);
    let member = text.slice(start..offset).to_string();
    let Some(chain) = member.strip_prefix("core.") else {
        let mut items = keyword_items(text, offset, catalog, runtime);
        if !member.is_empty() && !member.contains('.') {
            items.extend(variable_items(text, start, offset));
            items.extend(builtins::type_items(text, start, offset, &items));
        }
        return items;
    };
    // With the installed catalog, member lookup already resolved the receiver.
    // Do not fall back to a spelling match for a shadowed `core` binding.
    if runtime.is_some() {
        return Vec::new();
    }
    let (namespace, prefix) = match chain.split_once('.') {
        Some((namespace, prefix)) => (Some(namespace), prefix),
        None => (None, chain),
    };
    if !prefix.bytes().all(identifier_byte)
        || !PythonAnalyzer::new().allows_completion(&text.to_string(), offset)
    {
        return Vec::new();
    }
    let suffix = text
        .bytes_at(offset)
        .take_while(|&b| identifier_byte(b))
        .count();
    let range = Range::new(
        text.offset_to_position(offset - prefix.len()),
        text.offset_to_position(offset + suffix),
    );
    let item = |label: &str, kind, detail| CompletionItem {
        label: label.into(),
        kind: Some(kind),
        detail,
        text_edit: Some(CompletionTextEdit::Edit(TextEdit::new(range, label.into()))),
        ..CompletionItem::default()
    };
    if let Some(namespace) = namespace {
        catalog
            .get(namespace)
            .into_iter()
            .flatten()
            .filter(|(name, _)| name.starts_with(prefix))
            .take(100)
            .map(|(name, signature)| {
                let qualified = format!("core.{namespace}.{name}");
                let mut completion =
                    item(name, CompletionItemKind::FUNCTION, Some(namespace.into()));
                completion.documentation =
                    Some(Documentation::String(filter_summary(&qualified, signature)));
                completion
            })
            .collect()
    } else {
        catalog
            .keys()
            .filter(|name| name.starts_with(prefix))
            .take(100)
            .map(|name| item(name, CompletionItemKind::MODULE, None))
            .collect()
    }
}

// Keep the selection card short. Full argument details belong in signature
// help after `(`, not in a competing wall of text beside the suggestions.
fn filter_summary(qualified: &str, signature: &str) -> String {
    let mut summary = format!("`{qualified}`");
    let mut required = 0;
    let mut optional = 0;
    for (name, kind, is_optional) in raw_parameters(signature) {
        if is_optional {
            optional += 1;
        } else {
            required += 1;
            if required <= 2 {
                summary.push_str(&format!("\n\n`{name}`: `{kind}`"));
            }
        }
    }
    if required > 2 {
        summary.push_str(&format!("\n\n+{} more required", required - 2));
    }
    if optional != 0 {
        summary.push_str(&format!("\n\n{optional} optional"));
    } else if required == 0 {
        summary.push_str("\n\nNo arguments");
    }
    summary
}

fn variable_items(text: &Rope, start: usize, offset: usize) -> Vec<CompletionItem> {
    let source = text.to_string();
    let prefix = &source[start..offset];
    if !prefix.bytes().all(identifier_byte) || prefix.as_bytes()[0].is_ascii_digit() {
        return Vec::new();
    }
    let Some(tree) = PythonAnalyzer::new().parse(&source) else {
        return Vec::new();
    };
    let root = tree.root_node();
    let Some(caret) = completion_node(&tree, &source, offset) else {
        return Vec::new();
    };
    let range = replacement_range(text, start, offset);
    let mut seen = HashSet::new();
    visible_bindings(root, caret, start)
        .into_iter()
        .filter_map(|binding| {
            let name = &source[binding.byte_range()];
            (name.starts_with(prefix) && seen.insert(name)).then(|| CompletionItem {
                label: name.into(),
                kind: Some(CompletionItemKind::VARIABLE),
                text_edit: Some(CompletionTextEdit::Edit(TextEdit::new(range, name.into()))),
                ..CompletionItem::default()
            })
        })
        .take(100)
        .collect()
}

fn replacement_range(text: &Rope, start: usize, offset: usize) -> Range {
    let suffix = text
        .bytes_at(offset)
        .take_while(|&b| identifier_byte(b))
        .count();
    Range::new(
        text.offset_to_position(start),
        text.offset_to_position(offset + suffix),
    )
}

fn visible_bindings<'tree>(
    root: Node<'tree>,
    caret: Node<'tree>,
    start: usize,
) -> Vec<Node<'tree>> {
    let mut scopes = Vec::new();
    let mut ancestor = Some(caret);
    while let Some(node) = ancestor {
        if node.kind() == "function_definition"
            && let Some(body) = node.child_by_field_name("body")
            && body.start_byte() <= start
            && caret.end_byte() <= body.end_byte()
        {
            scopes.push(body);
        }
        ancestor = node.parent();
    }
    scopes.push(root);
    let mut visible = Vec::new();
    for scope in scopes {
        let mut bindings = Vec::new();
        let mut nodes = vec![scope];
        while let Some(node) = nodes.pop() {
            if node.start_byte() >= start {
                continue;
            }
            match node.kind() {
                "class_definition" | "function_definition" | "lambda" => continue,
                "import_statement" | "import_from_statement" if node.end_byte() <= start => {
                    let mut cursor = node.walk();
                    bindings.extend(node.children_by_field_name("name", &mut cursor).filter_map(
                        |name| {
                            if name.kind() == "aliased_import" {
                                name.child_by_field_name("alias")
                            } else {
                                name.named_child(0)
                            }
                        },
                    ));
                }
                "as_pattern"
                    if node.end_byte() <= start
                        && node
                            .parent()
                            .is_some_and(|parent| parent.kind() == "with_item") =>
                {
                    if let Some(alias) = node
                        .child_by_field_name("alias")
                        .and_then(|alias| alias.named_child(0))
                        && alias.kind() == "identifier"
                    {
                        bindings.push(alias);
                    }
                }
                "assignment" | "augmented_assignment" if node.end_byte() <= start => {
                    if let Some(target) = node.child_by_field_name("left") {
                        collect_targets(target, &mut bindings);
                    }
                }
                _ => {}
            }
            let mut cursor = node.walk();
            nodes.extend(node.named_children(&mut cursor));
        }
        bindings.sort_unstable_by_key(|node| std::cmp::Reverse(node.start_byte()));
        visible.extend(bindings);
    }
    visible
}

#[derive(Clone, Copy)]
pub(super) enum Receiver {
    Module,
    Core,
    VideoNode,
    AudioNode,
    Object(usize),
}

fn receiver_type(
    name: &str,
    source: &str,
    root: Node<'_>,
    at: Node<'_>,
    before: usize,
    nodes: &VideoNodeCatalog,
    depth: usize,
) -> Option<Receiver> {
    if depth == 0 {
        return None;
    }
    let observed = || {
        let mut scope = Some(at);
        while let Some(node) = scope {
            if matches!(
                node.kind(),
                "class_definition" | "function_definition" | "lambda"
            ) {
                return None;
            }
            scope = node.parent();
        }
        match nodes.observed.get(name)?.as_str() {
            "VideoNode" => Some(Receiver::VideoNode),
            "AudioNode" => Some(Receiver::AudioNode),
            kind => object_type(kind, nodes),
        }
    };
    let Some(binding) = visible_bindings(root, at, before)
        .into_iter()
        .find(|node| &source[node.byte_range()] == name)
    else {
        return (name == "core").then_some(Receiver::Core);
    };
    let parent = binding.parent()?;
    if let Some(import) = parent.parent()
        && import.kind() == "import_from_statement"
    {
        let module = import.child_by_field_name("module_name")?;
        let name = if parent.kind() == "aliased_import" {
            parent.child_by_field_name("name")?
        } else {
            parent
        };
        return (&source[module.byte_range()] == "vapoursynth"
            && &source[name.byte_range()] == "core")
            .then_some(Receiver::Core);
    }
    match parent.kind() {
        "aliased_import" => (source[parent.child_by_field_name("name")?.byte_range()]
            == *"vapoursynth")
            .then_some(Receiver::Module),
        "dotted_name" if parent.parent()?.kind() == "import_statement" => {
            (source[parent.byte_range()] == *"vapoursynth").then_some(Receiver::Module)
        }
        "as_pattern_target" => {
            let pattern = parent.parent()?;
            if pattern.parent()?.kind() != "with_item" {
                return None;
            }
            expression_type(pattern.named_child(0)?, source, root, nodes, depth - 1)
        }
        "assignment" if parent.child_by_field_name("left") == Some(binding) => {
            let rhs = parent.child_by_field_name("right")?;
            expression_type(rhs, source, root, nodes, depth - 1).or_else(|| {
                let inferred = observed()?;
                let last = visible_bindings(root, root, source.len())
                    .into_iter()
                    .find(|node| &source[node.byte_range()] == name)?;
                (last == binding).then_some(inferred)
            })
        }
        _ => None,
    }
}

fn expression_type(
    expr: Node<'_>,
    source: &str,
    root: Node<'_>,
    runtime: &VideoNodeCatalog,
    depth: usize,
) -> Option<Receiver> {
    if depth == 0 {
        return None;
    }
    let infer = |node| expression_type(node, source, root, runtime, depth - 1);
    match expr.kind() {
        "identifier" => receiver_type(
            &source[expr.byte_range()],
            source,
            root,
            expr,
            expr.start_byte(),
            runtime,
            depth - 1,
        ),
        "attribute" => {
            let name = &source[expr.child_by_field_name("attribute")?.byte_range()];
            let receiver = infer(expr.child_by_field_name("object")?)?;
            attribute_type(receiver, name, runtime)
        }
        "parenthesized_expression" => infer(expr.named_child(0)?),
        "subscript" => match infer(expr.child_by_field_name("value")?)? {
            node @ (Receiver::VideoNode | Receiver::AudioNode) => Some(node),
            _ => None,
        },
        "call" => {
            let function = expr.child_by_field_name("function")?;
            if let Some((receiver, method)) = function
                .child_by_field_name("object")
                .and_then(infer)
                .zip(function.child_by_field_name("attribute"))
                && let Some(result) = method_result(receiver, &source[method.byte_range()], runtime)
            {
                return Some(result);
            }
            let (namespace, filter, bound) =
                filter_expression(function, source, root, runtime, depth - 1)?;
            let key = format!("core.{namespace}.{filter}");
            let info = runtime.filter_info.get(&key);
            if match bound {
                Some(Receiver::VideoNode) => !info.is_some_and(|info| info.accepts_video_receiver),
                Some(Receiver::AudioNode) => !info.is_some_and(|info| info.accepts_audio_receiver),
                _ => false,
            } {
                return None;
            }
            if runtime.filters.contains(&key) {
                return Some(Receiver::VideoNode);
            }
            let returns = info?.returns.trim_end_matches(';');
            let (_, kind, _) = raw_parameters(returns).next()?;
            (!returns.contains(';') && kind == "anode").then_some(Receiver::AudioNode)
        }
        _ => None,
    }
}

fn object_type(name: &str, runtime: &VideoNodeCatalog) -> Option<Receiver> {
    runtime
        .objects
        .iter()
        .position(|object| object.name == name)
        .map(Receiver::Object)
}

// VapourSynth's Python extension doesn't annotate every descriptor or method.
// Follow documented type relationships only when the installed class and
// member both exist. Member names and call signatures still come from runtime.
fn attribute_type(receiver: Receiver, name: &str, runtime: &VideoNodeCatalog) -> Option<Receiver> {
    match receiver {
        Receiver::Module if name == "core" => Some(Receiver::Core),
        Receiver::Module => object_type(name, runtime),
        Receiver::VideoNode if name == "format" && runtime.members.contains_key(name) => {
            object_type("VideoFormat", runtime)
        }
        Receiver::Object(index) => {
            let object = runtime.objects.get(index)?;
            if !object.members.contains_key(name) {
                return None;
            }
            let kind = match (object.name.as_str(), name) {
                ("VideoFrame", "format") => "VideoFormat",
                ("VideoFrame" | "AudioFrame", "props") => "FrameProps",
                _ => return None,
            };
            object_type(kind, runtime)
        }
        _ => None,
    }
}

fn method_result(receiver: Receiver, name: &str, runtime: &VideoNodeCatalog) -> Option<Receiver> {
    let kind = match (receiver, name) {
        (Receiver::VideoNode, "get_frame") if runtime.members.get(name) == Some(&true) => {
            "VideoFrame"
        }
        (Receiver::AudioNode, "get_frame") if runtime.audio_members.get(name) == Some(&true) => {
            "AudioFrame"
        }
        (Receiver::Core, "query_video_format" | "get_video_format")
            if runtime.core_members.get(name) == Some(&true) =>
        {
            "VideoFormat"
        }
        (Receiver::Object(index), "copy" | "replace") => {
            let object = runtime.objects.get(index)?;
            match (object.name.as_str(), name) {
                ("VideoFrame" | "AudioFrame", "copy") | ("VideoFormat", "replace")
                    if object.members.get(name) == Some(&true) =>
                {
                    object.name.as_str()
                }
                _ => return None,
            }
        }
        _ => return None,
    };
    object_type(kind, runtime)
}

fn filter_expression<'a>(
    function: Node<'_>,
    source: &'a str,
    root: Node<'_>,
    runtime: &VideoNodeCatalog,
    depth: usize,
) -> Option<(&'a str, &'a str, Option<Receiver>)> {
    let filter = function.child_by_field_name("attribute")?;
    let plugin = function.child_by_field_name("object")?;
    let namespace = plugin.child_by_field_name("attribute")?;
    let receiver = plugin.child_by_field_name("object")?;
    let bound = match expression_type(receiver, source, root, runtime, depth)? {
        Receiver::Core => None,
        node @ (Receiver::VideoNode | Receiver::AudioNode) => Some(node),
        Receiver::Module | Receiver::Object(_) => return None,
    };
    Some((
        &source[namespace.byte_range()],
        &source[filter.byte_range()],
        bound,
    ))
}

pub(super) fn bound_filter<'a>(
    function: Node<'_>,
    source: &'a str,
    root: Node<'_>,
    runtime: &VideoNodeCatalog,
) -> Option<(&'a str, &'a str, Receiver)> {
    let (ns, filter, bound) = filter_expression(function, source, root, runtime, 32)?;
    Some((ns, filter, bound?))
}

pub(super) fn without_receiver(raw: &str, receiver: Receiver) -> Option<&str> {
    let (first, rest) = raw.split_once(';').unwrap_or((raw, ""));
    let kind = first.split(':').nth(1)?;
    match receiver {
        Receiver::VideoNode if matches!(kind, "vnode" | "vnode[]") => Some(rest),
        Receiver::AudioNode if matches!(kind, "anode" | "anode[]") => Some(rest),
        _ => None,
    }
}

pub(super) fn filter_path<'a>(
    member: &'a str,
    source: &str,
    root: Node<'_>,
    at: Node<'_>,
) -> Option<(&'a str, &'a str)> {
    let (receiver, filter) = member.rsplit_once('.')?;
    let (receiver, namespace) = receiver.rsplit_once('.')?;
    if [namespace, filter]
        .iter()
        .any(|part| part.is_empty() || !part.bytes().all(identifier_byte))
    {
        return None;
    }
    let nodes = VideoNodeCatalog::default();
    let resolve = |name| receiver_type(name, source, root, at, at.start_byte(), &nodes, 12);
    let is_core = if let Some(module) = receiver.strip_suffix(".core") {
        matches!(resolve(module), Some(Receiver::Module))
    } else {
        matches!(resolve(receiver), Some(Receiver::Core))
    };
    is_core.then_some((namespace, filter))
}

pub(super) fn method_path<'a>(
    member: &str,
    source: &str,
    root: Node<'_>,
    at: Node<'_>,
    runtime: &'a VideoNodeCatalog,
) -> Option<&'a [crate::services::vapoursynth::MethodParameter]> {
    let (_, method) = member.rsplit_once('.')?;
    let methods =
        match expression_type(at.child_by_field_name("object")?, source, root, runtime, 32)? {
            Receiver::VideoNode => &runtime.methods,
            Receiver::AudioNode => &runtime.audio_methods,
            Receiver::Module => &runtime.module_methods,
            Receiver::Core => &runtime.core_methods,
            Receiver::Object(index) => &runtime.objects.get(index)?.methods,
        };
    Some(methods.get(method)?.as_slice())
}

fn member_items(
    text: &Rope,
    offset: usize,
    nodes: &VideoNodeCatalog,
    catalog: &FilterCatalog,
) -> Vec<CompletionItem> {
    let items = || -> Option<Vec<CompletionItem>> {
        if offset > text.len() || !text.is_char_boundary(offset) || text.len() > 256 * 1024 {
            return None;
        }
        let member = text.slice(member_start(text, offset)..offset).to_string();
        let (_, prefix) = member.rsplit_once('.')?;
        if !prefix.bytes().all(identifier_byte) {
            return None;
        }
        let start = offset - prefix.len();
        let suffix = text
            .bytes_at(offset)
            .take_while(|&b| identifier_byte(b))
            .count();
        // Repair an unfinished dot access in a temporary parse only. This lets
        // the receiver be an expression rather than a bare variable name.
        const PROBE: &str = "__vside_member_probe";
        let mut source = text.to_string();
        source.replace_range(start..offset + suffix, PROBE);
        let tree = PythonAnalyzer::new().parse(&source)?;
        let root = tree.root_node();
        let caret = completion_node(&tree, &source, start + PROBE.len())?;
        let attribute = caret.parent()?;
        if attribute.child_by_field_name("attribute") != Some(caret) {
            return None;
        }
        let object = attribute.child_by_field_name("object")?;
        let receiver = &source[object.byte_range()];
        let namespaces;
        let (target, plugin) =
            if let Some(target) = expression_type(object, &source, root, nodes, 32) {
                (target, None)
            } else if object.kind() == "attribute" {
                let plugin = object.child_by_field_name("attribute")?;
                let target = expression_type(
                    object.child_by_field_name("object")?,
                    &source,
                    root,
                    nodes,
                    32,
                )?;
                if matches!(target, Receiver::Module | Receiver::Object(_)) {
                    return None;
                }
                (target, Some(&source[plugin.byte_range()]))
            } else {
                return None;
            };
        if let Some(plugin) = plugin {
            let range = replacement_range(text, offset - prefix.len(), offset);
            return Some(
                catalog
                    .get(plugin)?
                    .iter()
                    .filter(|(name, _)| name.starts_with(prefix))
                    .filter_map(|(name, signature)| {
                        let raw = if matches!(target, Receiver::VideoNode | Receiver::AudioNode) {
                            without_receiver(signature, target)?
                        } else {
                            signature
                        };
                        Some((name, raw))
                    })
                    .take(100)
                    .map(|(name, signature)| CompletionItem {
                        label: name.clone(),
                        kind: Some(CompletionItemKind::FUNCTION),
                        documentation: Some(Documentation::String(filter_summary(
                            &format!("{receiver}.{name}"),
                            signature,
                        ))),
                        text_edit: Some(CompletionTextEdit::Edit(TextEdit::new(
                            range,
                            name.clone(),
                        ))),
                        ..CompletionItem::default()
                    })
                    .collect(),
            );
        }
        let members = match target {
            Receiver::Module => &nodes.module_members,
            Receiver::Object(index) => &nodes.objects.get(index)?.members,
            Receiver::VideoNode | Receiver::AudioNode => {
                let members = if matches!(target, Receiver::VideoNode) {
                    &nodes.members
                } else {
                    &nodes.audio_members
                };
                namespaces = members
                    .iter()
                    .map(|(name, method)| (name.clone(), *method))
                    .chain(
                        catalog
                            .iter()
                            .filter(|(_, filters)| {
                                filters
                                    .values()
                                    .any(|sig| without_receiver(sig, target).is_some())
                            })
                            .map(|(name, _)| (name.clone(), false)),
                    )
                    .collect();
                &namespaces
            }
            Receiver::Core => {
                namespaces = catalog
                    .keys()
                    .map(|name| (name.clone(), false))
                    .chain(
                        nodes
                            .core_members
                            .iter()
                            .map(|(name, method)| (name.clone(), *method)),
                    )
                    .collect();
                &namespaces
            }
        };
        let range = replacement_range(text, offset - prefix.len(), offset);
        Some(
            members
                .iter()
                .filter(|(name, _)| name.starts_with(prefix))
                .map(|(name, method)| CompletionItem {
                    label: name.clone(),
                    kind: Some(if *method {
                        CompletionItemKind::METHOD
                    } else {
                        CompletionItemKind::PROPERTY
                    }),
                    text_edit: Some(CompletionTextEdit::Edit(TextEdit::new(range, name.clone()))),
                    ..CompletionItem::default()
                })
                .collect(),
        )
    };
    items().unwrap_or_default()
}

fn collect_targets<'tree>(target: Node<'tree>, bindings: &mut Vec<Node<'tree>>) {
    let mut nodes = vec![target];
    while let Some(node) = nodes.pop() {
        match node.kind() {
            "identifier" => bindings.push(node),
            "pattern_list" | "tuple_pattern" | "list_pattern" | "list_splat_pattern" => {
                let mut cursor = node.walk();
                nodes.extend(node.named_children(&mut cursor));
            }
            _ => {}
        }
    }
}

const KEYWORD_PROBE: &str = "__vside_keyword_candidate";

fn keyword_items(
    text: &Rope,
    offset: usize,
    catalog: &FilterCatalog,
    runtime: Option<&VideoNodeCatalog>,
) -> Vec<CompletionItem> {
    let mut source = text.to_string();
    let start = source[..offset]
        .trim_end_matches(|c: char| c.is_ascii_alphanumeric() || c == '_')
        .len();
    let end = offset
        + source.as_bytes()[offset..]
            .iter()
            .take_while(|&&b| identifier_byte(b))
            .count();
    let prefix = source[start..offset].to_owned();
    if (catalog.is_empty() && runtime.is_none())
        || !source[..start].contains('(')
        || prefix.as_bytes().first().is_some_and(u8::is_ascii_digit)
        || source[..start].ends_with(|c: char| member_char(c) && c != '.')
    {
        return Vec::new();
    }
    // Only probe a bare argument name or the name of an existing keyword.
    // Guard against prefix recovery dropping operators or other suffix text.
    let after = source[end..].trim_start_matches([' ', '\t']);
    if !after.is_empty() && !after.starts_with([',', ')', '=', '\n', '\r', '#']) {
        return Vec::new();
    }
    let has_equals = after.starts_with('=');
    source.replace_range(start..end, KEYWORD_PROBE);
    let Some((existing_keyword, candidates)) = with_call(
        &mut PythonAnalyzer::new(),
        &source,
        start + KEYWORD_PROBE.len(),
        catalog,
        runtime,
        keyword_candidates,
    )
    .flatten() else {
        return Vec::new();
    };
    if has_equals && !existing_keyword {
        return Vec::new();
    }
    let range = Range::new(text.offset_to_position(start), text.offset_to_position(end));
    candidates
        .into_iter()
        .filter(|(name, _)| name.starts_with(&prefix))
        .take(100)
        .map(|(name, detail)| {
            let insertion = if existing_keyword {
                name.clone()
            } else {
                format!("{name}=")
            };
            CompletionItem {
                label: name,
                kind: Some(CompletionItemKind::FIELD),
                detail: Some(detail),
                text_edit: Some(CompletionTextEdit::Edit(TextEdit::new(range, insertion))),
                ..CompletionItem::default()
            }
        })
        .collect()
}

type KeywordCandidates = (bool, Vec<(String, String)>);

fn keyword_candidates(
    _: &str,
    spec: CallParameters<'_>,
    args: Node<'_>,
    source: &str,
    caret: usize,
) -> Option<KeywordCandidates> {
    let probe = |node: Node<'_>| {
        node.kind() == "identifier"
            && node.end_byte() == caret
            && source[node.byte_range()] == *KEYWORD_PROBE
    };
    let mut cursor = args.walk();
    let mut used = HashSet::new();
    let mut positional = 0;
    let mut editing_keyword = None;
    for arg in args.named_children(&mut cursor) {
        match arg.kind() {
            "comment" => {}
            "keyword_argument" => {
                let name = arg.child_by_field_name("name")?;
                if probe(name) {
                    editing_keyword = Some(true);
                } else {
                    used.insert(&source[name.byte_range()]);
                }
            }
            // Can't know which parameters unpacking will consume.
            "list_splat" | "dictionary_splat" | "ERROR" => return None,
            _ if probe(arg) => editing_keyword = Some(false),
            // Inserting a keyword here would leave a positional argument after it.
            _ if editing_keyword.is_some() => return None,
            _ => positional += 1,
        }
    }
    let editing_keyword = editing_keyword?;
    let candidates = spec
        .parameters()
        .into_iter()
        .filter(|arg| {
            if arg.positional && positional > 0 {
                positional -= 1;
                return false;
            }
            arg.keyword && !used.contains(arg.name)
        })
        .map(|arg| (arg.name.into(), arg.detail))
        .collect();
    Some((editing_keyword, candidates))
}

impl HoverProvider for VapourSynthCompletion {
    fn hover(
        &self,
        text: &Rope,
        offset: usize,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<anyhow::Result<Option<Hover>>> {
        if self
            .diagnostic_ranges
            .borrow()
            .iter()
            .any(|range| range.contains(&offset))
        {
            return Task::ready(Ok(None));
        }
        let (catalog, runtime) = self.context(cx, text, offset);
        Task::ready(Ok(signature_hover(
            text,
            offset,
            &catalog,
            runtime.as_deref(),
        )))
    }
}

pub(super) fn format_signature(signature: &str, separator: &str) -> String {
    signature_parameters(signature)
        .map(|(name, detail)| format!("{name}: {detail}"))
        .collect::<Vec<_>>()
        .join(separator)
}

pub(super) fn signature_parameters(signature: &str) -> impl Iterator<Item = (&str, String)> {
    raw_parameters(signature).map(|(name, kind, is_optional)| {
        let optional = if is_optional { " (optional)" } else { "" };
        (name, format!("{kind}{optional}"))
    })
}

fn raw_parameters(signature: &str) -> impl Iterator<Item = (&str, &str, bool)> {
    signature.split(';').filter_map(|argument| {
        let (name, rest) = argument.split_once(':')?;
        let mut fields = rest.split(':');
        let kind = fields.next()?;
        Some((name, kind, fields.any(|field| field == "opt")))
    })
}

fn signature_hover(
    text: &Rope,
    offset: usize,
    catalog: &FilterCatalog,
    runtime: Option<&VideoNodeCatalog>,
) -> Option<Hover> {
    if offset >= text.len() || !text.is_char_boundary(offset) || text.len() > 256 * 1024 {
        return None;
    }
    let start = member_start(text, offset);
    let end = offset
        + text
            .chars_at(offset)
            .take_while(|&c| member_char(c))
            .map(char::len_utf8)
            .sum::<usize>();
    let member = text.slice(start..end).to_string();
    let filter_start = start + member.rfind('.')? + 1;
    if offset < filter_start || offset >= end {
        return None;
    }
    let source = text.to_string();
    let tree = PythonAnalyzer::new().parse(&source)?;
    let caret = completion_node(&tree, &source, end)?;
    let function = caret.parent()?;
    if function.child_by_field_name("attribute") != Some(caret) {
        return None;
    }
    let member = &source[function.byte_range()];
    let root = tree.root_node();
    let (args, info) = if let Some((namespace, filter, bound)) =
        filter_path(member, &source, root, function)
            .map(|(ns, filter)| (ns, filter, None))
            .or_else(|| {
                bound_filter(function, &source, root, runtime?)
                    .map(|(ns, filter, receiver)| (ns, filter, Some(receiver)))
            }) {
        let signature = catalog.get(namespace)?.get(filter)?;
        let raw = if let Some(receiver) = bound {
            without_receiver(signature, receiver)?
        } else {
            signature
        };
        (
            format_signature(raw, ",\n    "),
            runtime.and_then(|runtime| {
                runtime
                    .filter_info
                    .get(&format!("core.{namespace}.{filter}"))
            }),
        )
    } else {
        let spec = CallParameters::Method(method_path(member, &source, root, function, runtime?)?);
        (
            spec.parameters()
                .into_iter()
                .map(|arg| arg.label)
                .collect::<Vec<_>>()
                .join(",\n    "),
            None,
        )
    };
    let mut displayed = if args.is_empty() {
        format!("{member}()")
    } else {
        format!("{member}(\n    {args}\n)")
    };
    if let Some(info) = info {
        append_runtime_details(&mut displayed, info);
    }
    Some(Hover {
        contents: HoverContents::Scalar(MarkedString::String(displayed)),
        range: Some(Range::new(
            text.offset_to_position(filter_start),
            text.offset_to_position(end),
        )),
    })
}

fn append_runtime_details(
    displayed: &mut String,
    info: &crate::services::vapoursynth::RuntimeFilterInfo,
) {
    let returns = format_signature(&info.returns, ", ");
    if !returns.is_empty() {
        displayed.push_str("\n\n**Returns:** ");
        displayed.push_str(&returns);
    }
    if let Some(doc) = &info.doc {
        displayed.push_str("\n\n");
        // Render Python docstrings as text, not executable Markdown or links.
        for ch in doc.chars() {
            if ch.is_ascii_punctuation() {
                displayed.push('\\');
            }
            displayed.push(ch);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Rope, signature_hover, suggest};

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
            AppContext, WindowOptions, component::input::EditorState, open_window,
            test::TestWindowExt,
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
            let items =
                super::member_items(&Rope::from_str(&source), source.len(), &nodes, &catalog);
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
}
