pub(super) fn after_line(source: &str, selection_end: usize, snippet: &str) -> (usize, String) {
    let mut end = selection_end.min(source.len());
    while !source.is_char_boundary(end) {
        end -= 1;
    }
    let mut offset = source[end..].find('\n').map_or(source.len(), |n| end + n);
    if offset > 0 && source.as_bytes()[offset - 1] == b'\r' {
        offset -= 1;
    }
    let newline = if source.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    (offset, format!("{newline}{snippet}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn insertion_preserves_lines_unicode_and_crlf() {
        for (source, end, expected) in [
            ("α😀 = 1\nnext", 2, "α😀 = 1\nCROP\nnext"),
            ("one\r\ntwo\r\n", 0, "one\r\nCROP\r\ntwo\r\n"),
            ("one\ntwo", 4, "one\ntwo\nCROP"),
            ("", 0, "\nCROP"),
        ] {
            let (offset, text) = after_line(source, end, "CROP");
            let mut actual = source.to_owned();
            actual.insert_str(offset, &text);
            assert_eq!(actual, expected);
        }
    }
}
