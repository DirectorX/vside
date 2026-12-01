//! Hover cards and filter signature formatting.

use super::*;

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

pub(in crate::editor) fn signature_parameters(
    signature: &str,
) -> impl Iterator<Item = (&str, String)> {
    raw_parameters(signature).map(|(name, kind, is_optional)| {
        let optional = if is_optional { " (optional)" } else { "" };
        (name, format!("{kind}{optional}"))
    })
}

pub(super) fn raw_parameters(signature: &str) -> impl Iterator<Item = (&str, &str, bool)> {
    signature.split(';').filter_map(|argument| {
        let (name, rest) = argument.split_once(':')?;
        let mut fields = rest.split(':');
        let kind = fields.next()?;
        Some((name, kind, fields.any(|field| field == "opt")))
    })
}

pub(super) fn signature_hover(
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
