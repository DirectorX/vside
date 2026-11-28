use super::{
    PythonAnalyzer, Rope, completion_node, identifier_byte, member_start, replacement_range,
    visible_bindings,
};
use lsp_types::{CompletionItem, CompletionItemKind, CompletionTextEdit, Range, TextEdit};
use std::{collections::BTreeMap, sync::OnceLock};
use tree_sitter::Node;

type Members = BTreeMap<String, bool>;

fn types() -> &'static BTreeMap<String, Members> {
    // Public members of CPython 3.14 built-in classes, generated with dir().
    // This fallback does not require Python or VapourSynth to be installed.
    static TYPES: OnceLock<BTreeMap<String, Members>> = OnceLock::new();
    TYPES.get_or_init(|| {
        serde_json::from_str(include_str!("python_builtins.json")).expect("bundled Python catalog")
    })
}

fn item(name: &str, kind: CompletionItemKind, range: Range) -> CompletionItem {
    CompletionItem {
        label: name.into(),
        kind: Some(kind),
        text_edit: Some(CompletionTextEdit::Edit(TextEdit::new(range, name.into()))),
        ..Default::default()
    }
}

pub(super) fn type_items(
    text: &Rope,
    start: usize,
    offset: usize,
    existing: &[CompletionItem],
) -> Vec<CompletionItem> {
    let prefix = text.slice(start..offset).to_string();
    let candidates = types().keys().filter(|name| {
        name.starts_with(&prefix)
            && name.as_str() != "NoneType"
            && name.as_str() != "EllipsisType"
            && name.as_str() != "NotImplementedType"
    });
    let mut candidates = candidates.peekable();
    if candidates.peek().is_none()
        || !PythonAnalyzer::new().allows_completion(&text.to_string(), offset)
    {
        return Vec::new();
    }
    let range = replacement_range(text, start, offset);
    candidates
        .filter(|name| !existing.iter().any(|item| &item.label == *name))
        .map(|name| item(name, CompletionItemKind::CLASS, range))
        .collect()
}

pub(super) fn member_items(text: &Rope, offset: usize) -> Vec<CompletionItem> {
    let candidates = || -> Option<Vec<CompletionItem>> {
        if offset > text.len() || !text.is_char_boundary(offset) || text.len() > 256 * 1024 {
            return None;
        }
        let start = member_start(text, offset);
        let member = text.slice(start..offset).to_string();
        let (receiver, prefix) = member.split_once('.')?;
        if receiver.is_empty()
            || !receiver.bytes().all(identifier_byte)
            || !prefix.bytes().all(identifier_byte)
        {
            return None;
        }
        let source = text.to_string();
        let tree = PythonAnalyzer::new().parse(&source)?;
        let caret = completion_node(&tree, &source, offset)?;
        let name = infer(receiver, tree.root_node(), caret, start, &source, 12)?;
        let range = replacement_range(text, offset - prefix.len(), offset);
        Some(
            types()
                .get(name)?
                .iter()
                .filter(|(name, _)| name.starts_with(prefix))
                .map(|(name, method)| {
                    item(
                        name,
                        if *method {
                            CompletionItemKind::METHOD
                        } else {
                            CompletionItemKind::PROPERTY
                        },
                        range,
                    )
                })
                .collect(),
        )
    };
    candidates().unwrap_or_default()
}

fn infer<'a>(
    name: &'a str,
    root: Node<'_>,
    at: Node<'_>,
    before: usize,
    source: &'a str,
    budget: usize,
) -> Option<&'a str> {
    if budget == 0 {
        return None;
    }
    let binding = visible_bindings(root, at, before)
        .into_iter()
        .find(|node| &source[node.byte_range()] == name);
    let Some(binding) = binding else {
        return types().contains_key(name).then_some(name);
    };
    let assignment = binding.parent()?;
    if assignment.kind() != "assignment" || assignment.child_by_field_name("left") != Some(binding)
    {
        return None;
    }
    let rhs = assignment.child_by_field_name("right")?;
    match rhs.kind() {
        "identifier" => infer(
            &source[rhs.byte_range()],
            root,
            assignment,
            assignment.start_byte(),
            source,
            budget - 1,
        ),
        "list" | "list_comprehension" => Some("list"),
        "dictionary" | "dictionary_comprehension" => Some("dict"),
        "set" | "set_comprehension" => Some("set"),
        "tuple" | "expression_list" => Some("tuple"),
        "integer" | "float" if source[rhs.byte_range()].ends_with(['j', 'J']) => Some("complex"),
        "integer" => Some("int"),
        "float" => Some("float"),
        "true" | "false" => Some("bool"),
        "none" => Some("NoneType"),
        "string" => {
            let text = &source[rhs.byte_range()];
            let prefix = text.split(['\'', '"']).next()?;
            Some(if prefix.contains(['b', 'B']) {
                "bytes"
            } else {
                "str"
            })
        }
        "call" => {
            let function = rhs.child_by_field_name("function")?;
            let name = &source[function.byte_range()];
            (function.kind() == "identifier"
                && types().contains_key(name)
                && !visible_bindings(root, assignment, assignment.start_byte())
                    .iter()
                    .any(|node| &source[node.byte_range()] == name))
            .then_some(name)
        }
        _ => None,
    }
}

#[test]
fn completes_builtin_types_and_members_without_runtime() {
    for (source, expected) in [
        ("values = []\nvalues.ap", "append"),
        ("text = 'hello'\nalias = text\nalias.up", "upper"),
        ("items = dict()\nitems.ge", "get"),
        ("str.up", "upper"),
        ("blob = b'hi'\nblob.de", "decode"),
    ] {
        let items = member_items(&Rope::from_str(source), source.len());
        assert!(items.iter().any(|item| item.label == expected), "{source}");
    }
    let items = super::suggest(&Rope::from_str("froze"), 5, &Default::default());
    assert!(items.iter().any(|item| item.label == "frozenset"));
}
