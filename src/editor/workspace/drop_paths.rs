use gpui_kit::{
    App, Entity, EntityInputHandler, MouseButton, MouseDownEvent, MouseUpEvent, Pixels,
    PlatformInput, Point, Window, component::input::EditorState,
};
use std::{fmt::Write, path::PathBuf};

pub(super) fn quoted_paths(paths: &[PathBuf]) -> Result<String, &'static str> {
    let mut result = String::new();
    for (index, path) in paths.iter().enumerate() {
        let path = path
            .to_str()
            .ok_or("Dropped path is not valid UTF-8; nothing inserted.")?;
        if index > 0 {
            result.push_str(", ");
        }
        result.push('"');
        for character in path.chars() {
            match character {
                '\\' => result.push_str("\\\\"),
                '"' => result.push_str("\\\""),
                '\n' => result.push_str("\\n"),
                '\r' => result.push_str("\\r"),
                '\t' => result.push_str("\\t"),
                c if c.is_control() => {
                    write!(result, "\\u{:04x}", u32::from(c)).expect("writing to String");
                }
                c => result.push(c),
            }
        }
        result.push('"');
    }
    Ok(result)
}

pub(super) fn insert_at_drop(
    editor: Entity<EditorState>,
    text: String,
    position: Point<Pixels>,
    window: &mut Window,
    cx: &mut App,
) {
    // Finish native drop dispatch before reusing the editor's click hit-testing.
    // This keeps scrolling, wrapping, Unicode and blank-space clamping identical
    // to a real click, without approximating font metrics or reaching into GPUI.
    window.defer(cx, move |window, cx: &mut App| {
        window.activate_window();
        window.dispatch_event(
            PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Left,
                position,
                modifiers: Default::default(),
                click_count: 1,
                first_mouse: false,
            }),
            cx,
        );
        window.dispatch_event(
            PlatformInput::MouseUp(MouseUpEvent {
                button: MouseButton::Left,
                position,
                modifiers: Default::default(),
                click_count: 1,
            }),
            cx,
        );
        editor.update(cx, |editor, cx| {
            let selection = editor.selected_range();
            // A gutter click may select a whole line: insert at its start,
            // never replace that line or move the drop to the next one.
            let offset = selection.start;
            // Collapse any old/multiple selections. Cursor moves also fence undo
            // coalescing, so neither prior nor subsequent typing joins this drop.
            editor.set_selected_range(offset..offset, cx);
            let utf16 = editor.value()[..offset].encode_utf16().count();
            editor.replace_text_in_range(Some(utf16..utf16), &text, window, cx);
            let end = offset + text.len();
            editor.set_selected_range(end..end, cx);
            editor.focus(window, cx);
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quotes_paths_without_losing_unicode_or_interpreting_escapes() {
        assert_eq!(
            quoted_paths(&["/tmp/🎬 a\"b'c\\d\n\r\t\u{1b}.mkv".into()]).unwrap(),
            "\"/tmp/🎬 a\\\"b'c\\\\d\\n\\r\\t\\u001b.mkv\""
        );
        assert_eq!(
            quoted_paths(&[r"C:\video\clip.mkv".into()]).unwrap(),
            r#""C:\\video\\clip.mkv""#
        );
        assert_eq!(quoted_paths(&[]).unwrap(), "");
        assert_eq!(
            quoted_paths(&["a.vpy".into(), "b.mkv".into()]).unwrap(),
            "\"a.vpy\", \"b.mkv\""
        );
    }

    #[cfg(unix)]
    #[test]
    fn non_utf8_paths_reject_whole_drop_instead_of_corrupting_names() {
        use std::{ffi::OsString, os::unix::ffi::OsStringExt};
        let invalid = PathBuf::from(OsString::from_vec(vec![b'/', 0xff]));
        assert!(quoted_paths(&["valid.mkv".into(), invalid]).is_err());
    }
}
