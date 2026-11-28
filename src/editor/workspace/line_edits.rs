use super::*;
use gpui_kit::base::input::Rope;
use std::ops::Range;

#[derive(Clone, Copy)]
pub(super) enum LineCommand {
    Duplicate,
    Up,
    Down,
    Delete,
}

struct Edit {
    range: Range<usize>,
    replacement: String,
    selection: Range<usize>,
}

struct Lines {
    start: usize,
    content_end: usize,
    after: usize,
}

impl Lines {
    fn new(text: &Rope, first: usize, last: usize) -> Self {
        let start = text.line_start_offset(first);
        let after = text.line_start_offset(last + 1);
        let mut content_end = after;
        if content_end > start && text.byte(content_end - 1) == b'\n' {
            content_end -= 1;
            if content_end > start && text.byte(content_end - 1) == b'\r' {
                content_end -= 1;
            }
        }
        Self {
            start,
            content_end,
            after,
        }
    }
}

fn plan(text: &Rope, selection: Range<usize>, command: LineCommand) -> Option<Edit> {
    let first = text.offset_to_point(selection.start).row;
    let end = text.offset_to_point(selection.end);
    // Selecting through the start of another line doesn't include that line.
    let last = if !selection.is_empty() && end.column == 0 {
        end.row.saturating_sub(1)
    } else {
        end.row
    };
    let lines = Lines::new(text, first, last);
    let previous = first
        .checked_sub(1)
        .map(|line| Lines::new(text, line, line));
    let closing_separator = lines.after - lines.content_end;
    let selection_at = |start: usize, separator: usize| {
        let map = |offset: usize| {
            if offset > lines.content_end {
                start + lines.content_end - lines.start + separator
            } else {
                start + offset - lines.start
            }
        };
        map(selection.start)..map(selection.end)
    };
    let slice = |range| text.slice(range);
    let edit = match command {
        LineCommand::Duplicate => {
            let separator = if closing_separator > 0 {
                slice(lines.content_end..lines.after).to_string()
            } else if let Some(previous) = &previous {
                slice(previous.content_end..previous.after).to_string()
            } else {
                "\n".into()
            };
            let replacement = format!("{separator}{}", slice(lines.start..lines.content_end));
            Edit {
                range: lines.content_end..lines.content_end,
                replacement,
                selection: selection_at(lines.content_end + separator.len(), closing_separator),
            }
        }
        LineCommand::Up => {
            let previous = previous?;
            let separator = slice(previous.content_end..previous.after);
            Edit {
                range: previous.start..lines.content_end,
                replacement: format!(
                    "{}{separator}{}",
                    slice(lines.start..lines.content_end),
                    slice(previous.start..previous.content_end)
                ),
                selection: selection_at(previous.start, separator.len()),
            }
        }
        LineCommand::Down => {
            // A terminal empty display line belongs to the final newline, not a line to swap.
            if lines.after >= text.len() {
                return None;
            }
            let next = Lines::new(text, last + 1, last + 1);
            let separator = slice(lines.content_end..lines.after);
            Edit {
                range: lines.start..next.content_end,
                replacement: format!(
                    "{}{separator}{}",
                    slice(next.start..next.content_end),
                    slice(lines.start..lines.content_end)
                ),
                selection: selection_at(
                    lines.start + next.content_end - next.start + separator.len(),
                    next.after - next.content_end,
                ),
            }
        }
        LineCommand::Delete => {
            let start = if closing_separator == 0 && lines.after == text.len() {
                previous.map_or(lines.start, |line| line.content_end)
            } else {
                lines.start
            };
            if start == lines.after {
                return None;
            }
            Edit {
                range: start..lines.after,
                replacement: String::new(),
                selection: start..start,
            }
        }
    };
    Some(edit)
}

impl Workspace {
    pub(super) fn edit_lines(
        &mut self,
        command: LineCommand,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let editor = &self.buffers[self.active].editor;
        if !editor.read(cx).focus_handle(cx).is_focused(window) {
            return;
        }
        editor.update(cx, |editor, cx| {
            let selection = editor.selected_range();
            let reversed = editor.is_selection_reversed();
            let text = editor.text();
            let Some(edit) = plan(text, selection.clone(), command) else {
                return;
            };
            let range =
                text.byte_to_utf16_idx(edit.range.start)..text.byte_to_utf16_idx(edit.range.end);
            editor.set_selected_range_with_direction(selection, reversed, cx);
            editor.replace_text_in_range(Some(range), &edit.replacement, window, cx);
            editor.set_selected_range_with_direction(edit.selection, reversed, cx);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::{LineCommand::*, Rope, plan};
    use std::ops::Range;

    fn apply(
        source: &str,
        selection: Range<usize>,
        command: super::LineCommand,
    ) -> (String, Range<usize>) {
        let mut result = source.to_owned();
        let edit = plan(&Rope::from(source), selection, command).unwrap();
        result.replace_range(edit.range, &edit.replacement);
        (result, edit.selection)
    }

    #[test]
    fn duplicates_complete_lines_and_places_the_caret_in_the_copy() {
        assert_eq!(
            apply("café\r\nlast", 5..5, Duplicate),
            ("café\r\ncafé\r\nlast".into(), 12..12)
        );
        assert_eq!(
            apply("head\n😀", 9..9, Duplicate),
            ("head\n😀\n😀".into(), 14..14)
        );
        assert_eq!(
            apply("a\nb\nc", 0..4, Duplicate),
            ("a\nb\na\nb\nc".into(), 4..8)
        );
    }

    #[test]
    fn moves_lines_with_selection_and_preserves_endings() {
        assert_eq!(apply("a\r\nb\nc", 3..5, Up), ("b\r\na\nc".into(), 0..3));
        assert_eq!(apply("a\r\nb\nc", 3..5, Down), ("a\r\nc\nb".into(), 5..6));
        assert!(plan(&Rope::from("last\n"), 0..0, Down).is_none());
        assert!(plan(&Rope::from("first\nlast"), 0..0, Up).is_none());
    }

    #[test]
    fn deletes_selected_lines_and_handles_eof() {
        assert_eq!(apply("a\nb\nc", 0..4, Delete), ("c".into(), 0..0));
        assert_eq!(apply("a\r\nb", 3..3, Delete), ("a".into(), 1..1));
        assert_eq!(apply("a\r\nb\r\n", 3..3, Delete), ("a\r\n".into(), 3..3));
    }
}
