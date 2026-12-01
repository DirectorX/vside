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
mod hover;
mod keywords;
mod receiver;

use hover::raw_parameters;
pub(super) use hover::signature_parameters;
use keywords::keyword_items;
use receiver::{Receiver, expression_type, receiver_type, visible_bindings};
pub(super) use receiver::{bound_filter, filter_path, method_path, without_receiver};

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

#[cfg(test)]
mod tests;
