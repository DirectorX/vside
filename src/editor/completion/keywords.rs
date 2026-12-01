//! Keyword-argument completion inside filter calls.

use super::*;

const KEYWORD_PROBE: &str = "__vside_keyword_candidate";

pub(super) fn keyword_items(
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
