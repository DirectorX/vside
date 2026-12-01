use gpui_kit::component::highlighter::LanguageRegistry;
use tree_sitter::{Node, Parser};

#[derive(Clone, Copy, Debug)]
pub struct SyntaxDiagnostic {
    pub line: usize,
    pub offset: usize,
    end: usize,
    pub message: &'static str,
}

impl SyntaxDiagnostic {
    /// Paint on a single line. Missing tokens often have an empty range;
    /// anchor those to the next character, or the previous one at end of line.
    pub(super) fn visible_range(self, source: &str) -> Option<std::ops::Range<usize>> {
        let tail = source.get(self.offset..)?;
        let line = tail.split(['\r', '\n']).next()?;
        let end = self.end.min(self.offset + line.len());
        if end > self.offset && source.is_char_boundary(end) {
            return Some(self.offset..end);
        }
        if let Some(ch) = line.chars().next() {
            return Some(self.offset..self.offset + ch.len_utf8());
        }
        let (start, ch) = source.get(..self.offset)?.char_indices().next_back()?;
        (!matches!(ch, '\r' | '\n')).then_some(start..self.offset)
    }
}

pub(super) struct Symbol {
    pub name: String,
    pub kind: &'static str,
    pub line: usize,
    pub offset: usize,
}

/// Tree-sitter analysis only; parsing never executes user code.
pub struct PythonAnalyzer {
    parser: Parser,
}

impl PythonAnalyzer {
    pub fn new() -> Self {
        let mut parser = Parser::new();
        let language = LanguageRegistry::singleton()
            .language("python")
            .and_then(|config| config.language)
            .expect("GPUI Kit tree-sitter-python feature must be enabled");
        parser
            .set_language(&language)
            .expect("GPUI Kit Python grammar must match Tree-sitter version");
        Self { parser }
    }

    pub(super) fn parse(&mut self, source: &str) -> Option<tree_sitter::Tree> {
        self.parser.parse(source, None)
    }

    pub(super) fn indent_width(&mut self, source: &str) -> Option<usize> {
        if source.len() > 512 * 1024 {
            return None;
        }
        let tree = self.parse(source)?;
        if tree.root_node().has_error() {
            return None;
        }
        let mut cursor = tree.walk();
        let mut detected = None;
        loop {
            let node = cursor.node();
            if node.kind() == "block"
                && let Some(parent) = node.parent()
            {
                let mut children = node.walk();
                if let Some(first) = node
                    .named_children(&mut children)
                    .find(|child| child.kind() != "comment")
                    && first.start_position().row > parent.start_position().row
                {
                    let inside = leading_spaces(source, first.start_byte())?;
                    let outside = leading_spaces(source, parent.start_byte())?;
                    let width = inside.checked_sub(outside)?;
                    if !matches!(width, 2 | 4) || detected.is_some_and(|previous| previous != width)
                    {
                        return None;
                    }
                    detected = Some(width);
                }
            }
            if cursor.goto_first_child() {
                continue;
            }
            while !cursor.goto_next_sibling() {
                if !cursor.goto_parent() {
                    return detected;
                }
            }
        }
    }

    pub(super) fn symbols(&mut self, source: &str) -> Vec<Symbol> {
        let Some(tree) = self.parse(source) else {
            return Vec::new();
        };
        let mut symbols = Vec::new();
        let mut scopes: Vec<(usize, &str)> = Vec::new();
        let mut cursor = tree.walk();
        loop {
            let node = cursor.node();
            let depth = cursor.depth() as usize;
            while scopes
                .last()
                .is_some_and(|(scope_depth, _)| *scope_depth >= depth)
            {
                scopes.pop();
            }
            let kind = match node.kind() {
                "function_definition" => Some("Function"),
                "class_definition" => Some("Class"),
                _ => None,
            };
            if let Some(kind) = kind
                && let Some(name) = node.child_by_field_name("name")
                && let Some(text) = source
                    .get(name.byte_range())
                    .filter(|text| !text.is_empty())
            {
                let qualified = scopes
                    .iter()
                    .map(|(_, name)| *name)
                    .chain(std::iter::once(text))
                    .collect::<Vec<_>>()
                    .join(".");
                symbols.push(Symbol {
                    name: qualified,
                    kind,
                    line: name.start_position().row + 1,
                    offset: name.start_byte(),
                });
                scopes.push((depth, text));
            }
            if cursor.goto_first_child() {
                continue;
            }
            while !cursor.goto_next_sibling() {
                if !cursor.goto_parent() {
                    return symbols;
                }
            }
        }
    }

    pub(super) fn allows_completion(&mut self, source: &str, offset: usize) -> bool {
        let Some(tree) = self.parser.parse(source, None) else {
            return false;
        };
        completion_node(&tree, source, offset).is_some()
    }
}

fn leading_spaces(source: &str, offset: usize) -> Option<usize> {
    let line_start = source[..offset].rfind('\n').map_or(0, |index| index + 1);
    let mut width = 0;
    for b in source[line_start..].bytes() {
        match b {
            b' ' => width += 1,
            b'\t' | 0x0c => return None,
            _ => break,
        }
    }
    Some(width)
}

pub(super) fn completion_node<'tree>(
    tree: &'tree tree_sitter::Tree,
    source: &str,
    offset: usize,
) -> Option<Node<'tree>> {
    let previous = offset.checked_sub(1)?;
    let at_caret = tree
        .root_node()
        .descendant_for_byte_range(previous, offset)?;
    let mut node = at_caret;
    loop {
        if matches!(node.kind(), "comment" | "string" | "string_content") {
            return None;
        }
        // An unfinished quote can appear in a preceding ERROR sibling,
        // with the would-be string contents parsed as an expression.
        let has_open_quote = |error: Node<'_>| {
            let mut cursor = error.walk();
            error.children(&mut cursor).any(|child| {
                if child.kind() != "string_start" || child.start_byte() >= offset {
                    return false;
                }
                // Caret inside a prefixed opener (`f|"`, `r|b"`): part of the string.
                if child.end_byte() > offset {
                    return true;
                }
                let quote = &source[child.byte_range()];
                quote.ends_with("\"\"\"")
                    || quote.ends_with("'''")
                    || !source[child.end_byte()..offset].contains('\n')
            })
        };
        if (node.is_error() && has_open_quote(node))
            || node
                .prev_named_sibling()
                .is_some_and(|sibling| sibling.is_error() && has_open_quote(sibling))
        {
            return None;
        }
        let Some(parent) = node.parent() else {
            return Some(at_caret);
        };
        node = parent;
    }
}

impl PythonAnalyzer {
    pub fn diagnostics(&mut self, source: &str) -> Vec<SyntaxDiagnostic> {
        let Some(tree) = self.parser.parse(source, None) else {
            return vec![SyntaxDiagnostic {
                line: 1,
                offset: 0,
                end: 0,
                message: "Python parsing cancelled",
            }];
        };
        let mut diagnostics = Vec::new();
        collect_errors(tree.root_node(), &mut diagnostics);
        diagnostics
    }
}

fn collect_errors(node: Node<'_>, diagnostics: &mut Vec<SyntaxDiagnostic>) {
    if node.is_error() || node.is_missing() {
        diagnostics.push(SyntaxDiagnostic {
            line: node.start_position().row + 1,
            offset: node.start_byte(),
            end: node.end_byte(),
            message: if node.is_missing() {
                "Missing Python syntax"
            } else {
                "Invalid Python syntax"
            },
        });
        return;
    }
    if node.has_error() {
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            collect_errors(child, diagnostics);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn caret_inside_a_prefixed_string_opener_offers_no_completion() {
        // Typing `f` before an existing quote put the caret between the prefix
        // and the quote, and the open-quote check sliced backwards and panicked.
        let mut parser = PythonAnalyzer::new();
        for (source, offset) in [
            ("x = f\"abc", 5),
            ("print(f\"abc", 7),
            ("x = rb\"abc", 5),
            ("x = rb\"abc", 6),
            ("y = 1\nx = f\"", 11),
        ] {
            assert!(
                !parser.allows_completion(source, offset),
                "{source:?} at {offset}"
            );
        }
        assert!(parser.allows_completion("x = f", 5));
    }

    #[test]
    fn detects_block_indent_without_counting_alignment_or_multiline_strings() {
        let mut parser = PythonAnalyzer::new();
        assert_eq!(
            parser.indent_width(
                "def f():\n  # comment\n  x = (\n        1\n  )\n  if x:\n    return x\n"
            ),
            Some(2)
        );
        assert_eq!(
            parser.indent_width("if x:\n    x = '''a\n  b\n'''\nelse:\n    pass\n"),
            Some(4)
        );
        assert_eq!(
            parser.indent_width("if x:\n  pass\nelse:\n    pass\n"),
            None
        );
        assert_eq!(parser.indent_width("if x:\n\tpass\n"), None);
        assert_eq!(parser.indent_width("if x: pass\n"), None);
    }

    #[test]
    fn symbols_include_qualified_methods_and_decorated_functions_in_source_order() {
        let source = "# café\nclass Clip:\n    @staticmethod\n    async def build():\n        pass\n\ndef other():\n    pass\n";
        let symbols = PythonAnalyzer::new().symbols(source);
        assert_eq!(
            symbols
                .iter()
                .map(|symbol| (symbol.name.as_str(), symbol.line))
                .collect::<Vec<_>>(),
            [("Clip", 2), ("Clip.build", 4), ("other", 7)]
        );
        assert!(source[symbols[1].offset..].starts_with("build"));
    }

    #[test]
    fn accepts_vapoursynth_script() {
        assert!(PythonAnalyzer::new().diagnostics(
            "import vapoursynth as vs\ncore = vs.core\nclip = core.std.BlankClip()\nclip.set_output()\n"
        ).is_empty());
    }

    #[test]
    fn missing_tokens_get_visible_unicode_safe_ranges_at_end_of_line() {
        let source = "call('😀'\r\n";
        let offset = source.find('\r').unwrap();
        let issue = SyntaxDiagnostic {
            line: 1,
            offset,
            end: offset,
            message: "Missing Python syntax",
        };
        assert_eq!(
            issue.visible_range(source).map(|range| &source[range]),
            Some("'")
        );
        let emoji_end = source.find('\'').unwrap() + 1 + '😀'.len_utf8();
        let issue = SyntaxDiagnostic {
            offset: emoji_end,
            end: emoji_end,
            ..issue
        };
        let source = &source[..emoji_end];
        assert_eq!(
            issue.visible_range(source).map(|range| &source[range]),
            Some("😀")
        );
        assert!(!PythonAnalyzer::new().diagnostics("call(1\n").is_empty());
    }

    #[test]
    fn reports_invalid_python_with_location() {
        let diagnostics = PythonAnalyzer::new().diagnostics("def broken(:\n    pass\n");
        assert!(!diagnostics.is_empty());
        assert_eq!(diagnostics[0].line, 1);
        assert_eq!(diagnostics[0].message, "Missing Python syntax");
    }

    #[test]
    fn accepts_semicolons_inside_strings_and_comments() {
        assert!(
            PythonAnalyzer::new()
                .diagnostics("name = 'a;b' # ;\n")
                .is_empty()
        );
    }
}
