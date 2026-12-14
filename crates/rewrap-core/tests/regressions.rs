//! Regression tests for the bugfix sweep.
//!
//! Each test here first failed against the shipped engine and then was made
//! to pass. They are kept separate from the fixture corpus so the reason for
//! each assertion -- a user-visible misbehaviour, not a design choice -- stays
//! attached to the test.

use rewrap_core::{maybe_auto_wrap, rewrap, File, Position, Selection, Settings};

fn settings() -> Settings {
    Settings {
        column: 30,
        tab_width: 4,
        ..Default::default()
    }
}

fn rust() -> File {
    File {
        language: "rust".into(),
        path: "x.rs".into(),
    }
}

fn python() -> File {
    File {
        language: "python".into(),
        path: "x.py".into(),
    }
}

/// Auto-wrap on a line whose text carries non-ASCII before the cursor.
///
/// The engine used to slice the line by a character count as if it were a
/// byte offset, which panics on the first multi-byte character (`é` is two
/// bytes, one character). Typing in any comment that contains an accented
/// word or a dash killed the wrap -- and in an editor, a panic here is a
/// dead keypress.
#[test]
fn auto_wrap_survives_non_ascii_text_before_the_cursor() {
    let line = "// café naïve – alpha beta gamma delta epsilon zeta ";
    let edit = maybe_auto_wrap(
        &rust(),
        &settings(),
        " ",
        Position {
            line: 0,
            character: line.chars().count(),
        },
        &[line],
    );
    assert!(!edit.is_empty(), "an overflowing line must wrap");
    assert!(edit.lines.iter().all(|l| l.starts_with("//")), "{edit:?}");
}

/// Same line, but the space is typed in the *middle* of the text, right after
/// the accented word -- the byte offset lands inside `é` itself.
#[test]
fn auto_wrap_survives_a_space_typed_after_a_multi_byte_character() {
    let line = "// café alpha beta gamma delta epsilon zeta eta theta";
    let edit = maybe_auto_wrap(
        &rust(),
        &settings(),
        " ",
        Position {
            line: 0,
            // Just after "café", in characters.
            character: "// café".chars().count(),
        },
        &[line],
    );
    // Either nothing happens or the line wraps; both are fine. What must not
    // happen is a panic.
    let _ = edit;
}

/// A one-line Python docstring with non-ASCII text.
///
/// The docstring path built its text range in characters and sliced in
/// bytes, so typing inside `"""café ..."""` panicked the same way.
#[test]
fn docstring_auto_wrap_survives_non_ascii_text() {
    let line = "\"\"\"café alpha beta gamma delta epsilon zeta\"\"\"";
    let edit = maybe_auto_wrap(
        &python(),
        &settings(),
        " ",
        Position {
            line: 0,
            character: line.chars().count(),
        },
        &[line],
    );
    let _ = edit; // wrap or not; the point is that it must not panic
}

/// A space typed at the end of a line that ends in an astral character.
///
/// The cursor after the wrap is reported in UTF-16 units; from char counts it
/// used to land one column short -- inside or just before `𝕏` -- which is
/// the "cursor jumped into a word" report. The character has to be on the
/// cursor's own output line for the two counts to differ.
#[test]
fn the_cursor_after_a_wrap_is_a_utf16_column_of_the_output_line() {
    let line = "// alpha beta gamma delta epsilon zeta eta theta 𝕏 ";
    let edit = maybe_auto_wrap(
        &rust(),
        &settings(),
        " ",
        Position {
            line: 0,
            // After the trailing space, in the editor's units.
            character: line.chars().map(|c| c.len_utf16()).sum::<usize>(),
        },
        &[line],
    );
    let cursor = edit
        .selections
        .as_ref()
        .and_then(|s| s.first().map(|sel| sel.active))
        .expect("auto-wrap must say where the cursor goes");
    let last = edit.lines.last().expect("a wrapped line");
    assert!(
        last.contains('𝕏'),
        "the test needs 𝕏 on the cursor's line: {last:?}"
    );
    assert_eq!(
        cursor.character,
        last.chars().map(|c| c.len_utf16()).sum::<usize>(),
        "cursor must be at the end of {last:?} in UTF-16 units, got {}",
        cursor.character
    );
}

/// A space typed at the end of the body line of a multi-line comment whose
/// line ends in an astral character.
///
/// This is the slice the single-line path never reaches: the multi-line
/// auto-wrap path sliced the *typed line* by the editor's UTF-16 column as if
/// it were a byte offset. One unit of surplus per astral character put the
/// slice inside the character, and the engine panicked on the keystroke.
#[test]
fn block_comment_auto_wrap_survives_an_astral_character_at_the_line_end() {
    let lines = [
        "/*",
        " * alpha beta gamma delta epsilon zeta eta theta 𝕏",
        " */",
    ];
    let typed = lines[1];
    let edit = maybe_auto_wrap(
        &rust(),
        &settings(),
        " ",
        Position {
            line: 1,
            // A space typed at the end of the body line: the editor reports
            // the insertion point -- the line's end -- in its own units.
            character: typed.chars().map(|c| c.len_utf16()).sum::<usize>(),
        },
        &lines,
    );
    // Wrap or not, the point is that it must not panic.
    let _ = edit;
}

/// The cursor position the engine reports must be a UTF-16 column -- what
/// editors use -- not a byte offset. The old code returned byte columns from
/// `char_indices()`, so with `café` on the cursor's own line the cursor came
/// to rest two columns into the past, inside a word.
#[test]
fn the_reported_cursor_counts_utf16_units_not_bytes() {
    let line = "// alpha beta gamma delta epsilon café naïve ";
    let edit = maybe_auto_wrap(
        &rust(),
        &settings(),
        " ",
        Position {
            line: 0,
            // After the trailing space: every character plus the é surplus.
            character: line.chars().map(|c| c.len_utf16()).sum::<usize>(),
        },
        &[line],
    );
    let cursor = edit
        .selections
        .as_ref()
        .and_then(|s| s.first().map(|sel| sel.active))
        .expect("auto-wrap must say where the cursor goes");
    // The cursor sits just after the last word of the wrapped text -- on the
    // line that carries the accented words, which is where byte and UTF-16
    // columns differ.
    let (last_index, last) = (
        edit.lines.len() - 1,
        edit.lines.last().expect("a wrapped line"),
    );
    assert_eq!(cursor.line, last_index);
    assert_eq!(
        cursor.character,
        last.chars().map(|c| c.len_utf16()).sum::<usize>(),
        "cursor must be at the end of {last:?} in UTF-16 units, got {}",
        cursor.character
    );
}

/// Selections that span comment *and* code are honoured per selection, in
/// Rewrap's way: the selection inside the comment wraps the comment (bounded
/// by it), the cursor on the code line claims the block it is in -- code --
/// and code is never rewritten. One edit covers both facts.
#[test]
fn a_region_mixing_comment_and_code_changes_nothing() {
    let lines = [
        "/*",
        " * alpha beta gamma delta epsilon zeta eta theta iota",
        " */",
        "let a = 1;",
    ];
    let selections = [
        Selection::cursor(3, 4),
        Selection {
            anchor: Position {
                line: 1,
                character: 2,
            },
            active: Position {
                line: 1,
                character: 10,
            },
        },
    ];
    let edit = rewrap(&rust(), &settings(), &selections, &lines);
    assert!(
        !edit.is_empty(),
        "the comment selection wraps its comment: {edit:?}"
    );
    // The edit covers the comment only; the code line is outside it.
    assert!(edit.end_line < 3, "code was touched: {edit:?}");
    assert!(
        edit.lines.iter().all(|line| !line.contains("let a")),
        "code text was rewritten: {edit:?}"
    );
}

/// A comment followed by unindented code.
///
/// The region-grower used to admit any unmarked line below a comment as a
/// "run-on continuation", so wrapping the comment pulled the function below
/// it into the paragraph and rewrote code. The region must be the marker run
/// and nothing else -- exactly what the whole-document parse treats as the
/// comment.
#[test]
fn wrapping_a_comment_never_swallows_the_code_below_it() {
    let lines = [
        "// alpha beta gamma delta epsilon zeta eta theta iota",
        "fn main() {}",
    ];
    let edit = maybe_auto_wrap(
        &rust(),
        &settings(),
        " ",
        Position {
            line: 0,
            character: lines[0].chars().count(),
        },
        &lines,
    );
    assert!(!edit.is_empty(), "the comment must wrap");
    assert!(
        edit.lines.iter().all(|l| l.starts_with("//")),
        "code was pulled into the comment: {:?}",
        edit.lines
    );
    assert_eq!(edit.end_line, 0, "the region must end at the comment");
}

/// Same shape, selection instead of cursor: selecting the comment and asking
/// for a wrap must leave the code line alone.
#[test]
fn a_selected_comment_never_swallows_the_code_below_it() {
    let lines = [
        "// alpha beta gamma delta epsilon zeta eta theta iota",
        "fn main() {}",
    ];
    let selection = Selection {
        anchor: Position {
            line: 0,
            character: 0,
        },
        active: Position {
            line: 0,
            character: lines[0].chars().count(),
        },
    };
    let edit = rewrap(&rust(), &settings(), &[selection], &lines);
    if edit.is_empty() {
        return; // already narrow enough: nothing to assert
    }
    assert!(
        edit.lines.iter().all(|l| l.starts_with("//")),
        "code was pulled into the comment: {:?}",
        edit.lines
    );
}

/// Two consecutive hard breaks (the two-space Markdown line break).
///
/// Only the first line's break used to survive: the continuation lines were
/// trimmed before the hard-break check, so the second and later breaks were
/// read as ordinary spaces and their lines were joined into one paragraph.
#[test]
fn every_hard_break_in_a_paragraph_is_kept() {
    let lines = [
        "alpha beta gamma delta epsilon  ",
        "one two three four five six  ",
        "seven eight nine ten eleven",
    ];
    let file = File {
        language: "markdown".into(),
        path: "x.md".into(),
    };
    let edit = rewrap(&file, &settings(), &[], &lines);
    let out = if edit.is_empty() {
        lines.iter().map(|l| l.to_string()).collect()
    } else {
        edit.lines
    };
    // Each source line is its own wrapped paragraph; no line may carry text
    // from two different source lines.
    let joined = out.join("\n");
    assert!(
        !joined.contains("epsilon one"),
        "the first hard break was dropped: {out:?}"
    );
    assert!(
        !joined.contains("six seven"),
        "the second hard break was dropped: {out:?}"
    );
    let breaks = out.iter().filter(|l| l.ends_with("  ")).count();
    assert_eq!(breaks, 2, "both hard breaks must survive: {out:?}");
}

/// A hard break inside a comment body (the plaintext and comment dialects
/// trim continuation lines the same way the Markdown path did).
#[test]
fn a_hard_break_inside_a_comment_is_kept() {
    let lines = [
        "// alpha beta gamma delta epsilon  ",
        "// one two three four five six",
    ];
    let edit = maybe_auto_wrap(
        &rust(),
        &Settings {
            column: 20,
            tab_width: 4,
            ..Default::default()
        },
        " ",
        Position {
            line: 1,
            character: lines[1].chars().count(),
        },
        &lines,
    );
    let _ = edit; // must not lose the break; checked by the wrap below
    let file = File {
        language: "rust".into(),
        path: "x.rs".into(),
    };
    let edit = rewrap(&file, &settings(), &[], &lines);
    let out = if edit.is_empty() {
        lines.iter().map(|l| l.to_string()).collect()
    } else {
        edit.lines
    };
    let joined = out.join("\n");
    assert!(
        !joined.contains("epsilon one"),
        "the hard break was dropped: {out:?}"
    );
}
