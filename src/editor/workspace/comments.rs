use std::ops::Range;

pub(super) struct CommentEdit {
    pub range: Range<usize>,
    pub replacement: String,
    pub selection: Range<usize>,
}

struct Edit {
    range: Range<usize>,
    text: &'static str,
}

/// Toggle whole Python lines touched by the UTF-8 selection. An end at the
/// next line's start excludes that line, matching ordinary editor selection.
pub(super) fn toggle(source: &str, selection: Range<usize>) -> CommentEdit {
    let start = source[..selection.start]
        .rfind('\n')
        .map_or(0, |position| position + 1);
    let last = if !selection.is_empty() && source.as_bytes()[selection.end - 1] == b'\n' {
        selection.end - 1
    } else {
        selection.end
    };
    let end = source[last..]
        .find('\n')
        .map_or(source.len(), |position| last + position + 1);
    let range = start..end;
    let mut lines = Vec::new();
    let mut position = start;
    for line in source[range.clone()].split_inclusive('\n') {
        let body = line.strip_suffix('\n').unwrap_or(line);
        let body = body.strip_suffix('\r').unwrap_or(body);
        let indent = body
            .bytes()
            .take_while(|byte| matches!(byte, b' ' | b'\t'))
            .count();
        lines.push((position, body, indent));
        position += line.len();
    }
    if lines.is_empty() {
        lines.push((start, "", 0));
    }
    let nonblank: Vec<_> = lines
        .iter()
        .filter(|(_, body, indent)| *indent < body.len())
        .collect();
    let uncomment = !nonblank.is_empty()
        && nonblank
            .iter()
            .all(|(_, body, indent)| body.as_bytes()[*indent] == b'#');
    let common_indent = if nonblank.is_empty() {
        lines
            .iter()
            .map(|(_, _, indent)| *indent)
            .min()
            .unwrap_or(0)
    } else {
        nonblank
            .iter()
            .map(|(_, _, indent)| *indent)
            .min()
            .unwrap_or(0)
    };
    let edits: Vec<_> = lines
        .iter()
        .filter_map(|(position, body, indent)| {
            let blank = *indent == body.len();
            if uncomment {
                if blank {
                    return None;
                }
                let offset = position + indent;
                let length = 1 + usize::from(body.as_bytes().get(indent + 1) == Some(&b' '));
                Some(Edit {
                    range: offset..offset + length,
                    text: "",
                })
            } else {
                if blank && !nonblank.is_empty() {
                    return None;
                }
                let offset = position + common_indent;
                Some(Edit {
                    range: offset..offset,
                    text: "# ",
                })
            }
        })
        .collect();
    let mut replacement = source[range.clone()].to_string();
    for edit in edits.iter().rev() {
        replacement.replace_range(edit.range.start - start..edit.range.end - start, edit.text);
    }
    CommentEdit {
        range,
        replacement,
        selection: map_position(selection.start, &edits)..map_position(selection.end, &edits),
    }
}

fn map_position(position: usize, edits: &[Edit]) -> usize {
    let mut delta = 0_isize;
    for edit in edits {
        if position < edit.range.start {
            break;
        }
        if position < edit.range.end {
            return (edit.range.start as isize
                + delta
                + edit.text.len().min(position - edit.range.start) as isize)
                as usize;
        }
        delta += edit.text.len() as isize - edit.range.len() as isize;
    }
    (position as isize + delta) as usize
}

#[cfg(test)]
mod tests {
    use super::*;

    fn apply(source: &str, selection: Range<usize>) -> (String, Range<usize>) {
        let edit = toggle(source, selection);
        let mut result = source.to_string();
        result.replace_range(edit.range, &edit.replacement);
        (result, edit.selection)
    }

    #[test]
    fn cursor_comments_current_line_and_round_trips() {
        let source = "    clip = core\nnext";
        let (commented, caret) = apply(source, 8..8);
        assert_eq!(commented, "    # clip = core\nnext");
        assert_eq!(caret, 10..10);
        assert_eq!(apply(&commented, caret), (source.into(), 8..8));
    }

    #[test]
    fn selection_aligns_comments_and_skips_blank_lines() {
        let source = "    first\n        second\n\nthird";
        let end = source.find("third").unwrap();
        let (commented, selection) = apply(source, 0..end);
        assert_eq!(commented, "    # first\n    #     second\n\nthird");
        assert_eq!(apply(&commented, selection).0, source);
    }

    #[test]
    fn ending_at_next_line_start_excludes_it() {
        assert_eq!(apply("one\ntwo\nthree", 0..4).0, "# one\ntwo\nthree");
    }

    #[test]
    fn mixed_comments_are_not_destructively_uncommented() {
        let source = "# existing\nnew";
        let (commented, selection) = apply(source, 0..source.len());
        assert_eq!(commented, "# # existing\n# new");
        assert_eq!(apply(&commented, selection).0, source);
    }

    #[test]
    fn unicode_and_crlf_survive_round_trip() {
        let source = "\tname = 'café 😀'\r\n\tmore\r\n";
        let (commented, selection) = apply(source, 0..source.len());
        assert_eq!(commented, "\t# name = 'café 😀'\r\n\t# more\r\n");
        assert_eq!(apply(&commented, selection).0, source);
    }

    #[test]
    fn empty_buffer_and_eof_line_can_be_commented() {
        assert_eq!(apply("", 0..0), ("# ".into(), 2..2));
        assert_eq!(apply("one\n", 4..4), ("one\n# ".into(), 6..6));
        assert_eq!(apply("    ", 4..4), ("    # ".into(), 6..6));
    }
}
