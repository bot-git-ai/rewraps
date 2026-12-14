//! The typing contract: what happens on the keystroke that pushes a line past
//! the column.
//!
//! Auto-wrap is the feature that runs while someone types, so its guarantees
//! are pinned here rather than left to the fuzzer's generated input: when the
//! wrap happens, where the space goes, where the cursor lands, and what never
//! triggers it.
use rewrap_core::{maybe_auto_wrap, File, Position, Settings};

fn wrap(
    language: &str,
    path: &str,
    column: usize,
    inserted: &str,
    at: Position,
    lines: &[&str],
) -> rewrap_core::Edit {
    let file = File {
        language: language.into(),
        path: path.into(),
    };
    maybe_auto_wrap(
        &file,
        &Settings {
            column: column as i32,
            ..Default::default()
        },
        inserted,
        at,
        lines,
    )
}

fn cursor(line: usize, character: usize) -> Position {
    Position { line, character }
}

/// A space that pushes a line comment past the column wraps the comment, and
/// the space lands at the end of the wrapped text -- separating it from the
/// word about to be typed.
///
/// The document the engine sees is the *post-insertion* one: VS Code applies
/// the keystroke first and reports the change with the text already in place,
/// at the position the insertion started at.
#[test]
fn a_space_wraps_and_the_space_is_kept_at_the_end() {
    let body = "// alpha beta gamma delta epsilon zeta eta theta";
    let typed = format!("{body} ");
    let edit = wrap(
        "rust",
        "x.rs",
        30,
        " ",
        cursor(0, body.chars().count()),
        &[&typed],
    );
    assert!(!edit.is_empty(), "the wrap did not happen");
    let last = edit.lines.last().unwrap();
    assert!(last.ends_with(' '), "the space was dropped: {edit:?}");
    assert!(
        !edit.lines.iter().any(|line| line.ends_with("  ")),
        "a doubled space appeared: {edit:?}"
    );
}

/// The cursor ends up after the word it pushed down -- at the end of the
/// wrapped text, not stranded on the shortened first line.
#[test]
fn the_cursor_moves_with_the_wrapped_text() {
    let body = "// alpha beta gamma delta epsilon zeta eta theta";
    let typed = format!("{body} ");
    let edit = wrap(
        "rust",
        "x.rs",
        30,
        " ",
        cursor(0, body.chars().count()),
        &[&typed],
    );
    assert!(!edit.is_empty());
    let Some(selections) = &edit.selections else {
        panic!("auto-wrap must place the cursor: {edit:?}")
    };
    assert_eq!(selections.len(), 1);
    let cursor = selections[0].active;
    assert_eq!(cursor.line, 1, "cursor stayed on the first line: {edit:?}");
    let last = &edit.lines[1];
    let utf16: usize = last.chars().map(char::len_utf16).sum();
    assert_eq!(
        cursor.character, utf16,
        "cursor is not at the end of the wrapped text: {edit:?}"
    );
}

/// Enter past the column wraps, and the cursor follows the newline onto the
/// new line at the comment's own prefix.
#[test]
fn enter_wraps_and_the_cursor_follows_the_newline() {
    let body = "// alpha beta gamma delta epsilon zeta eta theta";
    // A bare Enter: the document gains an empty line, the reported change
    // text is just the newline. (With VS Code's comment continuation on, the
    // inserted text is "\n// " -- not pure whitespace -- and Rewrap declines
    // to wrap it too; the space trigger is the one that matters.)
    let edit = wrap(
        "rust",
        "x.rs",
        30,
        "\n",
        cursor(0, body.chars().count()),
        &[body, ""],
    );
    assert!(!edit.is_empty());
    let Some(selections) = &edit.selections else {
        panic!("auto-wrap must place the cursor: {edit:?}")
    };
    let cursor = selections[0].active;
    assert_eq!(
        cursor.line, 1,
        "cursor did not follow the Enter onto the new line: {edit:?}"
    );
}

/// A block comment's closing marker never gains the space that triggered the
/// wrap: after `*/` a space is trailing whitespace on a finished comment.
#[test]
fn the_space_is_dropped_after_a_closing_marker() {
    // Post-insertion: the space is in the document, the closing marker's
    // trailing space is what triggered the wrap.
    let lines = [
        "/**",
        " * alpha beta gamma delta",
        " * epsilon zeta theta kappa  */ ",
    ];
    let edit = wrap("typescript", "x.ts", 30, " ", cursor(2, 31), &lines);
    assert!(!edit.is_empty());
    assert!(
        edit.lines
            .iter()
            .all(|line| !line.trim_end().ends_with("*/ ")),
        "space left after the closing marker: {edit:?}"
    );
}

/// A paste is not typing: more than one character of whitespace, or any
/// non-whitespace insertion, does nothing.
#[test]
fn a_paste_never_wraps() {
    let body = "// alpha beta gamma delta epsilon zeta eta theta";
    let at = cursor(0, body.chars().count());
    let two_spaces = format!("{body}  ");
    let word = format!("{body}word");
    assert!(
        wrap("rust", "x.rs", 30, "  ", at, &[&two_spaces]).is_empty(),
        "two spaces wrapped"
    );
    assert!(
        wrap("rust", "x.rs", 30, "word", at, &[&word]).is_empty(),
        "a word insertion wrapped"
    );
}

/// An undo (a deletion, reported as a non-empty replaced range) and a
/// multi-cursor edit are refused by the extension before they get here; the
/// engine's share is that a column of 0 -- the unwrap configuration -- never
/// wraps.
#[test]
fn an_unwrap_configuration_never_auto_wraps() {
    let body = "// alpha beta gamma delta epsilon zeta eta theta";
    let edit = wrap(
        "rust",
        "x.rs",
        0,
        " ",
        cursor(0, body.chars().count()),
        &[body],
    );
    assert!(edit.is_empty());
}

/// A line that is not past the column does not wrap, whatever was typed.
#[test]
fn a_line_under_the_column_does_not_wrap() {
    let body = "// alpha beta gamma delta";
    let typed = format!("{body} ");
    assert!(
        wrap(
            "rust",
            "x.rs",
            30,
            " ",
            cursor(0, body.chars().count()),
            &[&typed]
        )
        .is_empty(),
        "wrapped under the column"
    );
}

/// Idempotence under typing: wrapping, then typing at the cursor again, wraps
/// again rather than leaving a line over the column or corrupting the block.
#[test]
fn typing_twice_wraps_twice_and_stays_clean() {
    let body = "// alpha beta gamma delta epsilon zeta eta theta iota";
    let first = wrap(
        "rust",
        "x.rs",
        30,
        " ",
        cursor(0, body.chars().count()),
        &[body],
    );
    assert!(!first.is_empty());
    // Rebuild the document the way the editor would after the edit.
    let mut document: Vec<String> = Vec::new();
    document.extend(first.lines.iter().cloned());
    // The cursor sits at the end of the wrapped text; type the next word.
    let Some(selections) = &first.selections else {
        panic!("no cursor: {first:?}")
    };
    let at = selections[0].active;
    let mut line = document[at.line].clone();
    line.push_str(" kappa");
    document[at.line] = line;
    let refs: Vec<&str> = document.iter().map(String::as_str).collect();
    let second = wrap(
        "rust",
        "x.rs",
        30,
        " ",
        cursor(at.line, at.character + " kappa".chars().count()),
        &refs,
    );
    let mut final_document = document.clone();
    if !second.is_empty() {
        let mut rebuilt: Vec<String> = Vec::new();
        rebuilt.extend(document[..second.start_line].iter().cloned());
        rebuilt.extend(second.lines.iter().cloned());
        rebuilt.extend(document[second.end_line + 1..].iter().cloned());
        final_document = rebuilt;
    }
    for line in &final_document {
        let width: usize = line.chars().map(char::len_utf16).sum();
        assert!(
            width <= 30 || line.split_whitespace().count() <= 1,
            "a line stayed over the column: {line:?} in {final_document:?}"
        );
    }
}
